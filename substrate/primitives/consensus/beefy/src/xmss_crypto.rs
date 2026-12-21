// SPDX-License-Identifier: Apache-2.0

//! Experimental leanXMSS signing for BEEFY commitments with u32 block numbers.
//! Keys are provisioned explicitly on the node. Session key generation is unsupported.

use super::{AuthorityIdBound, BeefyAuthorityId, Commitment, RuntimeAppPublic, BEEFY_KEY_TYPE};
use alloc::vec::Vec;
use codec::{Decode, DecodeAll, DecodeWithMemTracking, Encode, MaxEncodedLen};
use core::fmt;
use lean_xmss::{LeanXmssPublicKey, LeanXmssSignature, Message, PUB_KEY_SIZE, SIG_SIZE};
use scale_info::TypeInfo;
use sp_application_crypto::KeyTypeId;
#[cfg(feature = "std")]
use sp_keystore::{Error, KeystorePtr};

/// Governance boundaries shared by session admission and proof verification.
#[derive(
	Clone,
	Copy,
	Debug,
	PartialEq,
	Eq,
	Encode,
	Decode,
	DecodeWithMemTracking,
	MaxEncodedLen,
	TypeInfo,
)]
pub struct Schedule {
	/// First signing set eligible for dual signing.
	pub earliest_activation: u64,
	/// First signing set that requires XMSS alone.
	pub sunset: u64,
}

/// The schedule and actual activation boundary from the same block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, TypeInfo)]
pub struct MigrationState {
	/// The schedule authorized by governance.
	pub schedule: Schedule,
	/// First signing set with complete pairs, if activation succeeded.
	pub first_xmss_set: Option<u64>,
}

sp_api::decl_runtime_apis! {
	/// Experimental BEEFY signing policy.
	pub trait XmssApi {
		/// Query at the vote's target block or a descendant. Earlier state may predate a
		/// schedule change. Returns None until governance installs a schedule.
		fn xmss_migration_state() -> Option<MigrationState>;
	}
}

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

fn ownership_message(owner: &[u8]) -> Message {
	let mut message = [0; lean_xmss::MESSAGE_LEN];
	message[..32].copy_from_slice(&sp_crypto_hashing::keccak_256(owner));
	message[32..].copy_from_slice(b"BEEFYPOP");
	message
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

impl Public {
	/// Verify a domain-separated message at its protocol-assigned leaf.
	pub fn verify_at(&self, leaf: u32, message: &Message, signature: &Signature) -> bool {
		let sig = LeanXmssSignature::from_bytes(&signature.0);
		sig.leaf_index() == leaf &&
			lean_xmss::verify(&LeanXmssPublicKey::from_bytes(&self.0), message, &sig)
	}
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
		self.verify_at(height, &message, signature)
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

	fn generate_pair(_: Option<Vec<u8>>) -> Self {
		panic!("provision an explicit XMSS signing range on the BEEFY node")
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

	fn generate_proof_of_possession(&mut self, _owner: &[u8]) -> Option<Signature> {
		#[cfg(feature = "std")]
		{
			sp_keystore::xmss::current()?
				.beefy_xmss()?
				.prove_ownership(&self.0, &ownership_message(_owner))
				.map(Signature)
		}
		#[cfg(not(feature = "std"))]
		None
	}

	fn verify_proof_of_possession(&self, owner: &[u8], proof: &Signature) -> bool {
		lean_xmss::verify(
			&LeanXmssPublicKey::from_bytes(&self.0),
			&ownership_message(owner),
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
	fn queued_set_and_ownership_cannot_reuse_a_voting_leaf() {
		let store: KeystorePtr = MemoryKeystore::new().into();
		let keys = store.beefy_xmss().expect("memory store supports XMSS; qed");
		let mut current = Public(keys.generate(3, 100..=102).expect("valid range; qed"));
		let next = Public(keys.generate(4, 102..=104).expect("valid range; qed"));
		assert_ne!(current, next);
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
			let pop = current.generate_proof_of_possession(b"alice").expect("first proof; qed");
			assert!(current.verify_proof_of_possession(b"alice", &pop));
			assert!(!current.verify_proof_of_possession(b"bob", &pop));
			assert!(current.generate_proof_of_possession(b"bob").is_none());
			assert!(current.sign(&vote(99, 3)).is_none());
			assert!(current.sign(&vote(100, 3)).is_some());
			assert_eq!(current.generate_proof_of_possession(b"alice"), Some(pop));
			assert!(next.sign(&vote(102, 3)).is_none());
			assert!(current.sign(&vote(102, 4)).is_none());
			assert!(next.sign(&vote(102, 4)).is_some());
			// A delayed vote still uses the old set's key.
			assert!(current.sign(&vote(101, 3)).is_some());
		});
	}
}
