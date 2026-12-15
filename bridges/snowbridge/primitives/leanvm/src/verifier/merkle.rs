// SPDX-License-Identifier: MIT
// SPDX-FileCopyrightText: 2026 leanEthereum

//! Merkle hashing, and a query's whole path.

use crate::verifier::{
	field::K,
	hash::{keccak_hash, Digest},
};
use alloc::vec::Vec;

pub fn hash_pair(left: &[u8], right: &[u8]) -> Digest {
	let mut pair = [0u8; 64];
	pair[..32].copy_from_slice(left);
	pair[32..].copy_from_slice(right);
	keccak_hash(&pair)
}

pub(crate) fn hash_leaf(image: &[K]) -> Digest {
	keccak_hash(&image.iter().flat_map(|word| word.to_bytes()).collect::<Vec<u8>>())
}

/// One query's whole path, as a walk of an opening rebuilds it ([`crate::verifier::Read`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MerklePath {
	pub leaf_index: u64,
	/// The whole leaf image, its zero prefix included.
	pub leaf: Vec<K>,
	/// Bottom level first.
	pub siblings: Vec<[u8; 32]>,
}
