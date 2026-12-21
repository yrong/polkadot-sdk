// SPDX-License-Identifier: Apache-2.0

//! Experimental leanXMSS signing for BEEFY commitments with u32 block numbers.
//! Wrap session key generation in [`VotingWindow::using`] to provision a fresh node key.

use super::{AuthorityIdBound, BeefyAuthorityId, Commitment, RuntimeAppPublic, BEEFY_KEY_TYPE};
use alloc::vec::Vec;
use codec::{Decode, DecodeAll, DecodeWithMemTracking, Encode, MaxEncodedLen};
use core::fmt;
use lean_xmss::{LeanXmssPublicKey, LeanXmssSignature, Message, PUB_KEY_SIZE, SIG_SIZE};
use scale_info::TypeInfo;
use sp_application_crypto::KeyTypeId;
#[cfg(feature = "std")]
use sp_keystore::{Error, KeystorePtr};

/// The root and public parameter of a leanXMSS key.
#[derive(
	Clone,
	Copy,
	PartialEq,
	Eq,
	PartialOrd,
	Ord,
	Debug,
	Hash,
	Encode,
	Decode,
	DecodeWithMemTracking,
	MaxEncodedLen,
	TypeInfo,
)]
pub struct Public(pub [u8; PUB_KEY_SIZE]);

/// A leanXMSS signature including its one-time leaf index.
#[derive(
	Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeWithMemTracking, MaxEncodedLen, TypeInfo,
)]
pub struct Signature(pub [u8; SIG_SIZE]);

/// BEEFY authority using leanXMSS.
pub type AuthorityId = Public;
/// BEEFY vote signature.
pub type AuthoritySignature = Signature;

impl TryFrom<&[u8]> for Public {
	type Error = ();
	fn try_from(value: &[u8]) -> Result<Self, ()> {
		value.try_into().map(Self).map_err(|_| ())
	}
}

/// Use ConvertInto for the BEEFY MMR authority leaf.
impl From<Public> for Vec<u8> {
	fn from(key: Public) -> Self {
		key.0.to_vec()
	}
}

impl AsRef<[u8]> for Public {
	fn as_ref(&self) -> &[u8] {
		&self.0
	}
}

impl AsMut<[u8]> for Public {
	fn as_mut(&mut self) -> &mut [u8] {
		&mut self.0
	}
}

impl sp_core::ByteArray for Public {
	const LEN: usize = PUB_KEY_SIZE;
}

impl AsRef<[u8]> for Signature {
	fn as_ref(&self) -> &[u8] {
		&self.0
	}
}

#[cfg(feature = "serde")]
impl serde::Serialize for Public {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		sp_core::bytes::serialize(&self.0, serializer)
	}
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Public {
	fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		let mut key = [0; PUB_KEY_SIZE];
		sp_core::bytes::deserialize_check_len(
			deserializer,
			sp_core::bytes::ExpectedLen::Exact(&mut key),
		)?;
		Ok(Self(key))
	}
}

impl fmt::Display for Public {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", sp_core::hexdisplay::HexDisplay::from(&self.0.as_slice()))
	}
}

/// Maximum lifetime from provisioning, including the wait for session activation.
pub struct VotingWindow {
	/// Number of future BEEFY sets.
	pub sets: u64,
	/// Number of future voting heights.
	pub blocks: u32,
}

environmental::environmental!(WINDOW: (u64, u64, u32, u32));

impl VotingWindow {
	/// Seven days at four hours per set and six seconds per block, including queue time.
	pub const POLKADOT_WEEK: Self = Self { sets: 7 * 6, blocks: 7 * 24 * 60 * 60 / 6 };

	/// Supply the current BEEFY set and block to the session runtime API.
	pub fn using<R>(
		&self,
		set: u64,
		block: u32,
		owner: &[u8],
		generate: impl FnOnce(&[u8]) -> R,
	) -> R {
		assert!(!owner.is_empty(), "Use author_rotateKeysWithOwner for XMSS");
		let end_set = set.checked_add(self.sets).expect("XMSS set range overflow");
		let end_block = block.checked_add(self.blocks).expect("XMSS height range overflow");
		assert!(set < end_set && block < end_block, "Empty XMSS voting window");
		WINDOW::using(&mut (set + 1, end_set, block + 1, end_block), || generate(owner))
	}
}

fn signing_input(mut encoded: &[u8]) -> Option<(u64, u32, Message)> {
	let bytes = encoded;
	let commitment = Commitment::<u32>::decode_all(&mut encoded).ok()?;
	// Only the canonical MMR payload has one encoding per finalized root.
	let id = crate::known_payloads::MMR_ROOT_ID;
	let root = commitment.payload.get_raw(&id)?;
	if root.len() != 32 || commitment.payload != crate::Payload::from_single_entry(id, root.clone())
	{
		return None;
	}
	let mut message = [0; lean_xmss::MESSAGE_LEN];
	message[..32].copy_from_slice(&sp_crypto_hashing::keccak_256(bytes));
	Some((commitment.validator_set_id, commitment.block_number, message))
}

impl BeefyAuthorityId for Public {
	#[cfg(feature = "std")]
	fn get_all_public_keys_from_store(store: KeystorePtr) -> Vec<impl AsRef<[u8]>> {
		store.beefy_xmss().map(|keys| keys.public_keys()).unwrap_or_default()
	}

	#[cfg(feature = "std")]
	fn try_sign_with_store(
		&self,
		store: KeystorePtr,
		msg: &[u8],
	) -> Result<Option<impl AsRef<[u8]> + fmt::Debug>, Error> {
		let (set_id, height, message) = signing_input(msg)
			.ok_or_else(|| Error::ValidationError("Invalid BEEFY commitment".into()))?;
		store
			.beefy_xmss()
			.ok_or(Error::KeyNotSupported(BEEFY_KEY_TYPE))?
			.sign(&self.0, set_id, height, &message)
	}

	fn verify(&self, signature: &Signature, msg: &[u8]) -> bool {
		let Some((_, height, message)) = signing_input(msg) else { return false };
		let sig = LeanXmssSignature::from_bytes(&signature.0);
		sig.leaf_index() == height &&
			lean_xmss::verify(&LeanXmssPublicKey::from_bytes(&self.0), &message, &sig)
	}
}

impl AuthorityIdBound for Public {
	type BoundedSignature = Signature;
}

impl RuntimeAppPublic for Public {
	const ID: KeyTypeId = BEEFY_KEY_TYPE;
	type Signature = Signature;
	type ProofOfPossession = Signature;

	fn all() -> Vec<Self> {
		#[cfg(feature = "std")]
		if let Some(store) = sp_keystore::xmss::current() {
			return Self::get_all_public_keys_from_store(store)
				.into_iter()
				.filter_map(|pk| Self::try_from(pk.as_ref()).ok())
				.collect();
		}
		Vec::new()
	}

	fn generate_pair(seed: Option<Vec<u8>>) -> Self {
		// Recreating a key from a seed would lose its reservation history.
		assert!(seed.is_none(), "XMSS requires a fresh random key");
		let (first_set, last_set, first_block, last_block) =
			WINDOW::with(|bounds| *bounds).expect("Missing XMSS voting window");
		Self(
			sp_io::crypto::beefy_xmss_generate(first_set, last_set, first_block, last_block)
				.expect("XMSS key generation failed"),
		)
	}

	fn sign<M: AsRef<[u8]>>(&self, _msg: &M) -> Option<Signature> {
		#[cfg(feature = "std")]
		{
			let bytes =
				self.try_sign_with_store(sp_keystore::xmss::current()?, _msg.as_ref()).ok()??;
			Signature::decode_all(&mut bytes.as_ref()).ok()
		}
		#[cfg(not(feature = "std"))]
		None
	}

	fn verify<M: AsRef<[u8]>>(&self, msg: &M, signature: &Signature) -> bool {
		BeefyAuthorityId::verify(self, signature, msg.as_ref())
	}

	fn generate_proof_of_possession(&mut self, owner: &[u8]) -> Option<Signature> {
		sp_io::crypto::beefy_xmss_prove_ownership(&self.0, owner)?
			.try_into()
			.ok()
			.map(Signature)
	}

	fn verify_proof_of_possession(&self, owner: &[u8], proof: &Signature) -> bool {
		lean_xmss::verify(
			&LeanXmssPublicKey::from_bytes(&self.0),
			&sp_io::beefy_xmss_ownership_message(owner),
			&LeanXmssSignature::from_bytes(&proof.0),
		)
	}

	fn to_raw_vec(&self) -> Vec<u8> {
		self.0.to_vec()
	}
}

#[cfg(all(test, feature = "std"))]
mod tests {
	use super::*;
	use crate::{known_payloads::MMR_ROOT_ID, Payload};
	use sp_keystore::{testing::MemoryKeystore, KeystoreExt};
	use sp_runtime::traits::OpaqueKeys;

	sp_runtime::impl_opaque_keys! {
		pub struct SessionKeys {
			pub beefy: Public,
		}
	}

	#[test]
	fn a_second_payload_would_change_the_message_for_the_same_mmr_root() {
		let mut vote = Commitment {
			payload: Payload::from_single_entry(MMR_ROOT_ID, vec![7; 32]),
			block_number: 100u32,
			validator_set_id: 3,
		};
		assert!(signing_input(&vote.encode()).is_some());
		vote.payload = vote.payload.push_raw(*b"zz", vec![1]);
		assert!(signing_input(&vote.encode()).is_none());
	}

	#[test]
	fn invalid_rotation_cannot_create_a_key() {
		let store: KeystorePtr = MemoryKeystore::new().into();
		let mut ext = sp_io::TestExternalities::default();
		ext.register_extension(KeystoreExt::from(store.clone()));
		ext.execute_with(|| {
			let window = VotingWindow::POLKADOT_WEEK;
			for (set, block, owner, seed) in [
				(1, 1, &b""[..], None),
				(u64::MAX, 1, b"alice", None),
				(1, u32::MAX, b"alice", None),
				(1, 1, b"alice", Some(vec![1])),
			] {
				assert!(std::panic::catch_unwind(|| {
					window.using(set, block, owner, |owner| SessionKeys::generate(owner, seed))
				})
				.is_err());
			}
			assert!(Public::all().is_empty());
		});
	}

	#[test]
	fn queued_set_and_ownership_cannot_reuse_a_voting_leaf() {
		let store: KeystorePtr = MemoryKeystore::new().into();
		let keys = store.beefy_xmss().expect("memory store supports XMSS; qed");
		let next = Public(keys.generate(4, 102..=104).expect("valid range; qed"));
		let mut ext = sp_io::TestExternalities::default();
		ext.register_extension(KeystoreExt::from(store));
		ext.execute_with(|| {
			let vote = |height: u32, set: u64| {
				Commitment {
					payload: Payload::from_single_entry(MMR_ROOT_ID, vec![7; 32]),
					block_number: height,
					validator_set_id: set,
				}
				.encode()
			};
			let window = VotingWindow { sets: 2, blocks: 3 };
			let generated =
				window.using(1, 99, b"alice", |owner| SessionKeys::generate(owner, None));
			let mut session = generated.keys;
			let current = session.beefy;
			let pop = generated.proof;
			assert_ne!(current, next);
			assert!(session.ownership_proof_is_valid(b"alice", &pop.encode()));
			assert!(current.verify_proof_of_possession(b"alice", &pop));
			assert!(!current.verify_proof_of_possession(b"bob", &pop));
			assert!(session.create_ownership_proof(b"bob").is_err());
			assert!(current.sign(&vote(99, 3)).is_none());
			let sig = current.sign(&vote(100, 2)).expect("first set; qed");
			assert!(BeefyAuthorityId::verify(&current, &sig, &vote(100, 2)));
			assert!(!BeefyAuthorityId::verify(&current, &sig, &vote(100, 3)));
			assert!(current.sign(&vote(100, 3)).is_none());
			assert_eq!(session.create_ownership_proof(b"alice"), Ok(pop));
			assert!(next.sign(&vote(102, 3)).is_none());
			assert!(current.sign(&vote(102, 4)).is_none());
			assert!(next.sign(&vote(102, 4)).is_some());
			// A delayed vote still uses the old set's key.
			let sig = current.sign(&vote(101, 3)).expect("second set; qed");
			assert!(BeefyAuthorityId::verify(&current, &sig, &vote(101, 3)));
		});
	}
}
