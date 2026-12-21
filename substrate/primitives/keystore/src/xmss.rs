// SPDX-License-Identifier: Apache-2.0

//! Experimental in-memory BEEFY signing keys. No seed import or recovery across restarts.

use crate::Error;
use lean_xmss::{LeanXmssExpandedSecretKey, Message, PUB_KEY_SIZE};
use parking_lot::Mutex;
use std::{collections::BTreeMap, ops::RangeInclusive};

/// A BEEFY-only key store. Every generated key has a fresh seed.
#[derive(Default)]
pub struct Keys(Mutex<BTreeMap<[u8; PUB_KEY_SIZE], Signer>>);

struct Signer {
	key: LeanXmssExpandedSecretKey,
	set_id: u64,
	ownership: Option<Message>,
	last: Option<(u32, Message)>,
}

impl Keys {
	/// Provision a fresh key for one validator set. The voting window can include
	/// earlier heights because the next set is queued before activation.
	pub fn generate(
		&self,
		set_id: u64,
		heights: RangeInclusive<u32>,
	) -> Result<[u8; PUB_KEY_SIZE], Error> {
		// Reserve the preceding leaf for session key ownership, outside the voting window.
		let reserved = heights
			.start()
			.checked_sub(1)
			.filter(|_| !heights.is_empty())
			.ok_or_else(|| Error::ValidationError("Invalid XMSS voting range".into()))?;
		let mut seed = rand::random();
		let key = LeanXmssExpandedSecretKey::pruned(&seed, reserved..=*heights.end());
		lean_xmss::internals::wipe(&mut seed);
		let key = key.ok_or_else(|| Error::ValidationError("Empty XMSS range".into()))?;
		let public = key.public_key().to_bytes();
		self.0
			.lock()
			.insert(public, Signer { key, set_id, ownership: None, last: None });
		Ok(public)
	}

	/// All registered BEEFY XMSS keys.
	pub fn public_keys(&self) -> Vec<[u8; PUB_KEY_SIZE]> {
		self.0.lock().keys().copied().collect()
	}

	/// Does the store hold this BEEFY key?
	pub fn contains(&self, public: &[u8]) -> bool {
		self.0.lock().contains_key(public)
	}

	/// The SDK may request the same ownership proof again when registering session keys.
	pub fn prove_ownership(
		&self,
		public: &[u8; PUB_KEY_SIZE],
		message: &Message,
	) -> Option<[u8; lean_xmss::SIG_SIZE]> {
		let mut keys = self.0.lock();
		let signer = keys.get_mut(public)?;
		if signer.ownership.get_or_insert(*message) != message {
			return None;
		}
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
		let mut keys = self.0.lock();
		let Some(signer) = keys.get_mut(public) else { return Ok(None) };
		if signer.set_id != set_id {
			return Err(Error::ValidationError("Wrong XMSS validator set".into()));
		}
		let leaves = signer.key.leaf_indices();
		if height <= *leaves.start() || height > *leaves.end() {
			return Err(Error::ValidationError("Height outside XMSS key range".into()));
		}
		if let Some((last, digest)) = signer.last {
			if height < last || (height == last && digest != *message) {
				return Err(Error::ValidationError("XMSS leaf already used".into()));
			}
		}
		signer.last = Some((height, *message));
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
