// SPDX-License-Identifier: Apache-2.0

//! Experimental BEEFY signing keys. Local storage protects restarts on a single filesystem.
//! Restoring old files or running copies of a key on independent hosts can reuse a leaf.

#[cfg(feature = "xmss-local")]
mod local;

use crate::Error;
use lean_xmss::{LeanXmssExpandedSecretKey, Message, PUB_KEY_SIZE};
use parking_lot::Mutex;
use std::{collections::BTreeMap, ops::RangeInclusive};

// A vacant signer is a public key discovered on disk and not yet used.
type Signers = BTreeMap<[u8; PUB_KEY_SIZE], Option<Box<Signer>>>;

/// A BEEFY-only key store. Every generated key has a fresh seed.
#[derive(Default)]
pub struct Keys {
	signers: Mutex<Signers>,
	#[cfg(feature = "xmss-local")]
	directory: Option<local::Directory>,
}

struct Signer {
	key: LeanXmssExpandedSecretKey,
	sets: RangeInclusive<u64>,
	history: History,
}

enum History {
	Memory(Usage),
	#[cfg(feature = "xmss-local")]
	Local(local::KeyFile),
}

#[derive(Default)]
#[cfg_attr(feature = "xmss-local", derive(codec::Encode, codec::Decode))]
struct Usage {
	ownership: Option<Message>,
	last: Option<(u32, Message)>,
}

impl Usage {
	fn reserve(&mut self, height: Option<u32>, message: &Message) -> Result<(), Error> {
		if let Some(height) = height {
			if let Some((last, digest)) = self.last {
				if height < last || (height == last && digest != *message) {
					return Err(Error::ValidationError("XMSS leaf already used".into()));
				}
			}
			self.last = Some((height, *message));
		} else if self.ownership.get_or_insert(*message) != message {
			return Err(Error::ValidationError("XMSS ownership leaf already used".into()));
		}
		Ok(())
	}
}

impl History {
	// None selects the reserved ownership leaf. Votes use their absolute height.
	fn reserve(&mut self, height: Option<u32>, message: &Message) -> Result<(), Error> {
		match self {
			Self::Memory(usage) => usage.reserve(height, message),
			#[cfg(feature = "xmss-local")]
			Self::Local(file) => file.reserve(height, message),
		}
	}
}

impl Keys {
	/// Provision a fresh key for one validator set. The voting window can include
	/// earlier heights because the next set is queued before activation.
	pub fn generate(
		&self,
		set_id: u64,
		heights: RangeInclusive<u32>,
	) -> Result<[u8; PUB_KEY_SIZE], Error> {
		self.generate_for_sessions(set_id..=set_id, heights)
	}

	/// Provision one key for consecutive BEEFY sets. The worker selects members of
	/// the active set. Both bounds apply even if the key remains registered.
	pub fn generate_for_sessions(
		&self,
		sets: RangeInclusive<u64>,
		heights: RangeInclusive<u32>,
	) -> Result<[u8; PUB_KEY_SIZE], Error> {
		if sets.is_empty() {
			return Err(Error::ValidationError("Invalid XMSS validator set range".into()));
		}
		// Reserve the preceding leaf for session key ownership, outside the voting window.
		let reserved = heights
			.start()
			.checked_sub(1)
			.filter(|_| !heights.is_empty())
			.ok_or_else(|| Error::ValidationError("Invalid XMSS voting range".into()))?;
		let mut seed = rand::random();
		let result = self.insert(&seed, sets, reserved..=*heights.end());
		lean_xmss::internals::wipe(&mut seed);
		result
	}

	fn insert(
		&self,
		seed: &lean_xmss::SecretKey,
		sets: RangeInclusive<u64>,
		leaves: RangeInclusive<u32>,
	) -> Result<[u8; PUB_KEY_SIZE], Error> {
		let key = LeanXmssExpandedSecretKey::pruned(seed, leaves)
			.ok_or_else(|| Error::ValidationError("Empty XMSS range".into()))?;
		let public = key.public_key().to_bytes();
		let history = History::Memory(Usage::default());
		#[cfg(feature = "xmss-local")]
		let history = match &self.directory {
			Some(dir) => History::Local(
				dir.create(public, seed, &sets, &key.leaf_indices())
					.map_err(local::storage_error)?,
			),
			None => history,
		};
		let signer = Signer { key, sets, history };
		self.signers.lock().insert(public, Some(Box::new(signer)));
		Ok(public)
	}

	fn signer<'a>(
		&self,
		signers: &'a mut Signers,
		public: &[u8; PUB_KEY_SIZE],
	) -> Result<Option<&'a mut Signer>, Error> {
		let Some(entry) = signers.get_mut(public) else { return Ok(None) };
		#[cfg(feature = "xmss-local")]
		if entry.is_none() {
			let directory = self.directory.as_ref().ok_or(Error::Unavailable)?;
			let signer = directory.load(*public).map_err(local::storage_error)?;
			*entry = Some(Box::new(signer));
		}
		Ok(entry.as_deref_mut())
	}

	/// Registered public keys. Disk records are authenticated on first use.
	pub fn public_keys(&self) -> Vec<[u8; PUB_KEY_SIZE]> {
		self.signers.lock().keys().copied().collect()
	}

	/// Does the store hold this BEEFY key?
	pub fn contains(&self, public: &[u8]) -> bool {
		self.signers.lock().contains_key(public)
	}

	/// The SDK may request the same ownership proof again when registering session keys.
	pub fn prove_ownership(
		&self,
		public: &[u8; PUB_KEY_SIZE],
		message: &Message,
	) -> Option<[u8; lean_xmss::SIG_SIZE]> {
		let mut keys = self.signers.lock();
		let signer = self.signer(&mut keys, public).ok()??;
		signer.history.reserve(None, message).ok()?;
		let leaf = *signer.key.leaf_indices().start();
		Some(lean_xmss::sign(&signer.key, message, leaf).to_bytes())
	}

	/// A retry at the last height must be for the same commitment.
	pub fn sign(
		&self,
		public: &[u8; PUB_KEY_SIZE],
		set_id: u64,
		height: u32,
		message: &Message,
	) -> Result<Option<Vec<u8>>, Error> {
		let mut keys = self.signers.lock();
		let Some(signer) = self.signer(&mut keys, public)? else { return Ok(None) };
		if !signer.sets.contains(&set_id) {
			return Err(Error::ValidationError("Wrong XMSS validator set".into()));
		}
		let leaves = signer.key.leaf_indices();
		if height <= *leaves.start() || height > *leaves.end() {
			return Err(Error::ValidationError("Height outside XMSS key range".into()));
		}
		signer.history.reserve(Some(height), message)?;
		Ok(Some(lean_xmss::sign(&signer.key, message, height).to_bytes().to_vec()))
	}
}

/// Resolve the native keystore when running with externalities.
pub fn current() -> Option<crate::KeystorePtr> {
	use sp_externalities::ExternalitiesExt;
	sp_externalities::with_externalities(|mut ext| {
		ext.extension::<crate::KeystoreExt>().map(|store| store.0.clone())
	})
	.flatten()
}
