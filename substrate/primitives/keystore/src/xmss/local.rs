// SPDX-License-Identifier: Apache-2.0

use super::{History, Keys, Signer, Signers, Usage};
use crate::Error;
use aes_gcm::{
	aead::{AeadInPlace, KeyInit},
	Aes256Gcm, Nonce,
};
use codec::{Decode, DecodeAll, Encode};
use lean_xmss::{LeanXmssExpandedSecretKey, Message, SecretKey, PUB_KEY_SIZE};
use sp_core::crypto::{ExposeSecret, SecretString};
use std::{
	fs::{self, File},
	io::{self, Write},
	ops::RangeInclusive,
	path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const PREFIX: &str = "beefy-xmss-v1-";

pub(super) struct Directory {
	path: PathBuf,
	password: Option<SecretString>,
}

pub(super) struct KeyFile {
	path: PathBuf,
	encryption_key: Zeroizing<[u8; 32]>,
}

#[derive(Encode, Decode)]
struct Record {
	set_id: u64,
	first: u32,
	end: u32,
	usage: Usage,
}

pub(super) fn storage_error(e: io::Error) -> Error {
	Error::Other(e.to_string())
}

fn invalid_record() -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, "Invalid XMSS record or password")
}

impl Keys {
	/// Index public keys by filename. Password and record checks run on the first signing
	/// request for each key. Without a password only file permissions protect the seed.
	pub fn open(path: PathBuf, password: Option<SecretString>) -> io::Result<Self> {
		let directory = Directory { path, password };
		let mut signers = Signers::new();
		for entry in fs::read_dir(&directory.path)? {
			let entry = entry?;
			let name = entry.file_name();
			let Some(hex) = name.to_str().and_then(|n| n.strip_prefix(PREFIX)) else { continue };
			let public = array_bytes::hex2array(hex).map_err(|_| invalid_record())?;
			if array_bytes::bytes2hex("", public) != hex || !entry.file_type()?.is_file() {
				return Err(invalid_record());
			}
			signers.insert(public, None);
		}
		Ok(Self { signers: signers.into(), directory: Some(directory) })
	}
}

impl Directory {
	fn key_file(&self, public: [u8; PUB_KEY_SIZE]) -> KeyFile {
		let mut encryption_key = Zeroizing::new([0u8; 32]);
		let password =
			self.password.as_ref().map(|p| p.expose_secret().as_bytes()).unwrap_or_default();
		// Each fresh XMSS public key supplies a unique salt for its record.
		pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password, &public, 600_000, &mut *encryption_key);
		KeyFile { path: self.path.join(array_bytes::bytes2hex(PREFIX, &public)), encryption_key }
	}

	pub(super) fn load(&self, public: [u8; PUB_KEY_SIZE]) -> io::Result<Signer> {
		let file = self.key_file(public);
		let (seed, record, last_set) = file.read()?;
		let key = LeanXmssExpandedSecretKey::pruned(&seed, record.first..=record.end)
			.ok_or_else(invalid_record)?;
		if key.public_key().to_bytes() != public {
			return Err(invalid_record());
		}
		Ok(Signer { key, sets: record.set_id..=last_set, history: History::Local(file) })
	}

	pub(super) fn create(
		&self,
		public: [u8; PUB_KEY_SIZE],
		seed: &SecretKey,
		sets: &RangeInclusive<u64>,
		leaves: &RangeInclusive<u32>,
	) -> io::Result<KeyFile> {
		let file = self.key_file(public);
		let record = Record {
			set_id: *sets.start(),
			first: *leaves.start(),
			end: *leaves.end(),
			usage: Usage::default(),
		};
		file.write(seed, &record, *sets.end(), true)?;
		Ok(file)
	}
}

impl KeyFile {
	fn cipher(&self) -> Aes256Gcm {
		Aes256Gcm::new((&*self.encryption_key).into())
	}

	fn read(&self) -> io::Result<(Zeroizing<SecretKey>, Record, u64)> {
		let bytes = fs::read(&self.path)?;
		let (nonce, encrypted) = bytes.split_first_chunk::<12>().ok_or_else(invalid_record)?;
		let mut plain = Zeroizing::new(encrypted.to_vec());
		self.cipher()
			.decrypt_in_place(Nonce::from_slice(nonce), PREFIX.as_bytes(), &mut *plain)
			.map_err(|_| invalid_record())?;
		let (seed, mut encoded) = plain
			.split_first_chunk::<{ lean_xmss::SECRET_KEY_LEN }>()
			.ok_or_else(invalid_record)?;
		let record = Record::decode(&mut encoded).map_err(|_| invalid_record())?;
		// Single-set records end after the usage and stay restricted to that set.
		let last_set = if encoded.is_empty() {
			record.set_id
		} else {
			u64::decode_all(&mut encoded).map_err(|_| invalid_record())?
		};
		Ok((Zeroizing::new(*seed), record, last_set))
	}

	fn directory(&self) -> &Path {
		self.path.parent().expect("key files always have a parent directory; qed")
	}

	fn write(
		&self,
		seed: &SecretKey,
		record: &Record,
		last_set: u64,
		create: bool,
	) -> io::Result<()> {
		let nonce: [u8; 12] = rand::random();
		let mut bytes = Zeroizing::new(Vec::with_capacity(
			seed.len() + record.encoded_size() + last_set.encoded_size() + 16,
		));
		bytes.extend_from_slice(seed);
		record.encode_to(&mut *bytes);
		if last_set != record.set_id {
			last_set.encode_to(&mut *bytes);
		}
		self.cipher()
			.encrypt_in_place(Nonce::from_slice(&nonce), PREFIX.as_bytes(), &mut *bytes)
			.map_err(|_| io::Error::other("Cannot encrypt XMSS record"))?;
		let mut temp = NamedTempFile::new_in(self.directory())?;
		temp.write_all(&nonce)?;
		temp.write_all(&bytes)?;
		temp.as_file().sync_all()?;
		if create {
			temp.persist_noclobber(&self.path)?;
		} else {
			temp.persist(&self.path)?;
		}
		File::open(self.directory())?.sync_all()
	}

	pub(super) fn reserve(&self, height: Option<u32>, message: &Message) -> Result<(), Error> {
		// Lock the stable directory inode, since every successful update replaces the key file.
		let directory = File::open(self.directory()).map_err(storage_error)?;
		directory.lock().map_err(storage_error)?;
		let (seed, mut record, last_set) = self.read().map_err(storage_error)?;
		record.usage.reserve(height, message)?;
		self.write(&seed, &record, last_set, false).map_err(storage_error)
	}
}

#[cfg(all(test, unix))]
mod tests {
	use super::*;

	#[test]
	fn only_requested_keys_are_expanded() {
		let dir = tempfile::tempdir().unwrap();
		let keys = Keys::open(dir.path().into(), None).unwrap();
		let current = keys.generate(8, 102..=103).unwrap();
		drop(keys);

		// A retired session's unreadable record must not block current votes.
		let old = [0; PUB_KEY_SIZE];
		fs::write(dir.path().join(array_bytes::bytes2hex(PREFIX, old)), []).unwrap();
		let keys = Keys::open(dir.path().into(), None).unwrap();
		assert_eq!(keys.public_keys().len(), 2);
		assert!(keys.contains(&current));
		assert!(keys.signers.lock().values().all(Option::is_none));
		assert!(keys.sign(&current, 8, 102, &[1; 40]).unwrap().is_some());
		assert!(keys.signers.lock()[&current].is_some());
		assert!(keys.signers.lock()[&old].is_none());
	}

	#[test]
	fn session_change_keeps_one_signing_history_after_restart() {
		let dir = tempfile::tempdir().unwrap();
		let open = || Keys::open(dir.path().into(), None).unwrap();
		let keys = open();
		assert!(keys.generate_for_sessions(RangeInclusive::new(8, 7), 100..=102).is_err());
		let key = keys.generate_for_sessions(7..=8, 100..=102).unwrap();
		let ownership = keys.prove_ownership(&key, &[1; 40]).unwrap();
		assert!(keys.sign(&key, 7, 100, &[2; 40]).unwrap().is_some());
		drop(keys);

		let keys = open();
		assert_eq!(keys.prove_ownership(&key, &[1; 40]), Some(ownership));
		assert!(keys.prove_ownership(&key, &[2; 40]).is_none());
		assert!(keys.sign(&key, 8, 100, &[3; 40]).is_err());
		assert!(keys.sign(&key, 6, 101, &[3; 40]).is_err());
		assert!(keys.sign(&key, 9, 101, &[3; 40]).is_err());
		assert!(keys.sign(&key, 8, 103, &[3; 40]).is_err());
		let vote = keys.sign(&key, 8, 102, &[3; 40]).unwrap().unwrap();
		drop(keys);

		let keys = open();
		assert_eq!(keys.sign(&key, 8, 102, &[3; 40]).unwrap(), Some(vote));
		assert!(keys.sign(&key, 7, 101, &[2; 40]).is_err());
	}

	#[test]
	fn interrupted_reservation_only_allows_the_original_message() {
		let dir = tempfile::tempdir().unwrap();
		let open = || Keys::open(dir.path().into(), None).unwrap();
		let keys = open();
		let public = keys.generate(7, 100..=101).unwrap();
		// Simulate process exit after syncing the reservations but before producing signatures.
		{
			let mut signers = keys.signers.lock();
			let signer = keys.signer(&mut signers, &public).unwrap().unwrap();
			signer.history.reserve(Some(100), &[1; 40]).unwrap();
			signer.history.reserve(None, &[2; 40]).unwrap();
		}
		drop(keys);
		let keys = open();
		assert!(keys.sign(&public, 7, 100, &[2; 40]).is_err());
		assert!(keys.prove_ownership(&public, &[1; 40]).is_none());
		assert!(keys.sign(&public, 7, 100, &[1; 40]).unwrap().is_some());
		assert!(keys.prove_ownership(&public, &[2; 40]).is_some());
	}
}
