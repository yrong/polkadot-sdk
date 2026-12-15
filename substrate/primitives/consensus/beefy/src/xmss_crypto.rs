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

fn signing_input(mut encoded: &[u8]) -> Option<(u32, Message)> {
	let bytes = encoded;
	let commitment = Commitment::<u32>::decode_all(&mut encoded).ok()?;
	let mut message = [0; lean_xmss::MESSAGE_LEN];
	message[..32].copy_from_slice(&sp_crypto_hashing::keccak_256(bytes));
	Some((commitment.block_number, message))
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
		let (height, message) = signing_input(msg)
			.ok_or_else(|| Error::ValidationError("Invalid BEEFY commitment".into()))?;
		store
			.beefy_xmss()
			.ok_or(Error::KeyNotSupported(BEEFY_KEY_TYPE))?
			.sign(&self.0, height, &message)
	}

	fn verify(&self, signature: &Signature, msg: &[u8]) -> bool {
		let Some((height, message)) = signing_input(msg) else { return false };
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
	type ProofOfPossession = ();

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

	fn generate_proof_of_possession(&mut self, _: &[u8]) -> Option<()> {
		None
	}
	fn verify_proof_of_possession(&self, _: &[u8], _: &()) -> bool {
		false
	}
	fn to_raw_vec(&self) -> Vec<u8> {
		self.0.to_vec()
	}
}
