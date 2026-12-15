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
	last: Option<(u32, Message)>,
}

impl Keys {
	/// Generate a fresh test key for a range of relay-chain heights.
	pub fn generate(&self, heights: RangeInclusive<u32>) -> Result<[u8; PUB_KEY_SIZE], Error> {
		let mut seed = rand::random();
		let key = LeanXmssExpandedSecretKey::pruned(&seed, heights);
		lean_xmss::internals::wipe(&mut seed);
		let key = key.ok_or_else(|| Error::ValidationError("Empty XMSS range".into()))?;
		let public = key.public_key().to_bytes();
		self.0.lock().insert(public, Signer { key, last: None });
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

	/// A retry at the last height must be for the same commitment, even across set changes.
	pub fn sign(
		&self,
		public: &[u8; PUB_KEY_SIZE],
		height: u32,
		message: &Message,
	) -> Result<Option<Vec<u8>>, Error> {
		let mut keys = self.0.lock();
		let Some(signer) = keys.get_mut(public) else { return Ok(None) };
		if !signer.key.leaf_indices().contains(&height) {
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
