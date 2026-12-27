// SPDX-License-Identifier: Apache-2.0

//! Experimental leanXMSS signing for BEEFY commitments with u32 block numbers.
//! Keys are provisioned explicitly on the node. Session key generation is unsupported.

use super::{AuthorityIdBound, BeefyAuthorityId, Commitment, RuntimeAppPublic};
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

impl Public {
	/// Does this session key only mark a validator without an XMSS key? Its root is zero, and the
	/// other bytes keep it unique, because session keys must not repeat.
	pub fn is_placeholder(&self) -> bool {
		self.0[..20] == [0; 20]
	}
}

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
	// The message covers every payload entry. A leaf signs one message, so all entries must be the
	// same each time a block is voted on.
	if commitment.payload.get_raw(&crate::known_payloads::MMR_ROOT_ID)?.len() != 32 {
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
			.ok_or(Error::KeyNotSupported(Self::ID))?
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
	const ID: KeyTypeId = sp_keystore::BEEFY_XMSS;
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
	fn other_payload_entries_are_signed_but_cannot_reuse_a_leaf() {
		let store: KeystorePtr = MemoryKeystore::new().into();
		let keys = store.beefy_xmss().expect("memory store supports XMSS; qed");
		let key = Public(keys.generate(3, 100..=100).expect("valid range; qed"));
		let vote =
			|payload| Commitment { payload, block_number: 100u32, validator_set_id: 3 }.encode();
		let sign = |msg: &[u8]| {
			let sig = key.try_sign_with_store(store.clone(), msg).ok()??;
			Signature::decode_all(&mut sig.as_ref()).ok()
		};
		let single = Payload::from_single_entry(MMR_ROOT_ID, vec![7; 32]);
		let two = vote(single.clone().push_raw(*b"aa", vec![1]));

		assert!(sign(&vote(Payload::from_single_entry(*b"aa", vec![7; 32]))).is_none());
		assert!(sign(&vote(Payload::from_single_entry(MMR_ROOT_ID, vec![7; 31]))).is_none());
		let sig = sign(&two).expect("the MMR root is present; qed");
		assert!(BeefyAuthorityId::verify(&key, &sig, &two));
		// The signature covers the other entry.
		for other in [single.clone(), single.clone().push_raw(*b"aa", vec![2])] {
			assert!(!BeefyAuthorityId::verify(&key, &sig, &vote(other)));
		}
		// The same MMR root with other entries is a different message.
		assert!(sign(&vote(single)).is_none());
		assert_eq!(sign(&two), Some(sig));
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
