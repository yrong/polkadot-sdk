// SPDX-License-Identifier: Apache-2.0

//! Experimental BEEFY authority with either an ECDSA or a leanXMSS key, so that one validator set
//! can hold both while validators move to leanXMSS.

use super::{ecdsa_crypto, xmss_crypto, AuthorityIdBound, BeefyAuthorityId, RuntimeAppPublic};
use alloc::vec::Vec;
use codec::{Decode, Encode};
use core::fmt;
use scale_info::TypeInfo;
use sp_application_crypto::KeyTypeId;
#[cfg(feature = "std")]
use sp_keystore::{Error, KeystorePtr};

/// The one voting key of an authority.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash, Encode, Decode, TypeInfo)]
pub enum Public {
	/// ECDSA key.
	Ecdsa(ecdsa_crypto::Public),
	/// leanXMSS key.
	Xmss(xmss_crypto::Public),
}

/// A signature by the key type of its authority.
#[derive(Clone, PartialEq, Eq, Debug, Encode, Decode, TypeInfo)]
pub enum Signature {
	/// ECDSA signature.
	Ecdsa(ecdsa_crypto::Signature),
	/// leanXMSS signature.
	Xmss(xmss_crypto::Signature),
}

/// BEEFY authority using ECDSA or leanXMSS.
pub type AuthorityId = Public;
/// BEEFY vote signature.
pub type AuthoritySignature = Signature;

/// The raw keys have different lengths.
impl TryFrom<&[u8]> for Public {
	type Error = ();
	fn try_from(raw: &[u8]) -> Result<Self, ()> {
		ecdsa_crypto::Public::try_from(raw)
			.map(Self::Ecdsa)
			.or_else(|_| xmss_crypto::Public::try_from(raw).map(Self::Xmss))
	}
}

impl fmt::Display for Public {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", sp_core::hexdisplay::HexDisplay::from(&self.to_raw_vec()))
	}
}

impl BeefyAuthorityId for Public {
	#[cfg(feature = "std")]
	fn get_all_public_keys_from_store(store: KeystorePtr) -> Vec<impl AsRef<[u8]>> {
		let ecdsa = ecdsa_crypto::Public::get_all_public_keys_from_store(store.clone());
		let xmss = xmss_crypto::Public::get_all_public_keys_from_store(store);
		let ecdsa = ecdsa.iter().map(|key| key.as_ref().to_vec());
		ecdsa.chain(xmss.iter().map(|key| key.as_ref().to_vec())).collect::<Vec<_>>()
	}

	#[cfg(feature = "std")]
	fn is_in_store(&self, store: &KeystorePtr) -> bool {
		match self {
			Self::Ecdsa(key) => key.is_in_store(store),
			Self::Xmss(key) => key.is_in_store(store),
		}
	}

	#[cfg(feature = "std")]
	fn try_sign_with_store(
		&self,
		store: KeystorePtr,
		msg: &[u8],
	) -> Result<Option<impl AsRef<[u8]> + fmt::Debug>, Error> {
		fn decode<S: Decode>(raw: Option<impl AsRef<[u8]>>) -> Result<Option<S>, Error> {
			raw.map(|raw| S::decode(&mut raw.as_ref()))
				.transpose()
				.map_err(|e| Error::Other(e.to_string()))
		}
		let signature = match self {
			Self::Ecdsa(key) => decode(key.try_sign_with_store(store, msg)?)?.map(Signature::Ecdsa),
			Self::Xmss(key) => decode(key.try_sign_with_store(store, msg)?)?.map(Signature::Xmss),
		};
		Ok(signature.map(|signature| signature.encode()))
	}

	fn verify(&self, signature: &Signature, msg: &[u8]) -> bool {
		match (self, signature) {
			(Self::Ecdsa(key), Signature::Ecdsa(sig)) => BeefyAuthorityId::verify(key, sig, msg),
			(Self::Xmss(key), Signature::Xmss(sig)) => BeefyAuthorityId::verify(key, sig, msg),
			_ => false,
		}
	}
}

impl AuthorityIdBound for Public {
	type BoundedSignature = Signature;
}

/// A validator registers its ECDSA and leanXMSS keys as separate session keys. The combined key
/// only names its seat in a set, so it cannot be generated or registered itself.
impl RuntimeAppPublic for Public {
	const ID: KeyTypeId = super::KEY_TYPE;
	type Signature = Signature;
	type ProofOfPossession = ();

	fn all() -> Vec<Self> {
		let ecdsa = ecdsa_crypto::Public::all().into_iter().map(Self::Ecdsa);
		ecdsa.chain(xmss_crypto::Public::all().into_iter().map(Self::Xmss)).collect()
	}

	fn generate_pair(_: Option<Vec<u8>>) -> Self {
		panic!("generate an ECDSA or XMSS key instead")
	}

	fn sign<M: AsRef<[u8]>>(&self, msg: &M) -> Option<Signature> {
		match self {
			Self::Ecdsa(key) => key.sign(msg).map(Signature::Ecdsa),
			Self::Xmss(key) => key.sign(msg).map(Signature::Xmss),
		}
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
		match self {
			Self::Ecdsa(key) => key.to_raw_vec(),
			Self::Xmss(key) => key.to_raw_vec(),
		}
	}
}
