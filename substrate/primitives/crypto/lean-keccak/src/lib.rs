// SPDX-License-Identifier: MIT
// SPDX-FileCopyrightText: 2026 leanEthereum

//! Scalar subset of leanVM's keccak256 for lean_xmss. The upstream SIMD dispatch
//! needs cfg_select!, which is unstable on the SDK toolchain.

#![no_std]

use tiny_keccak::{Hasher as _, Keccak, Shake};

pub const OUT_LEN: usize = 32;
pub type Hash = [u8; OUT_LEN];
pub const RATE: usize = 136;

pub const fn permutations(len: usize) -> usize {
	len / RATE + 1
}

#[derive(Clone)]
pub struct Hasher(Keccak);

impl Hasher {
	pub fn new() -> Self {
		Self(Keccak::v256())
	}
	pub fn update(&mut self, data: &[u8]) -> &mut Self {
		self.0.update(data);
		self
	}
	pub fn finalize(&self) -> Hash {
		let mut out = [0; OUT_LEN];
		self.0.clone().finalize(&mut out);
		out
	}
}

pub fn hash(data: &[u8]) -> Hash {
	Hasher::new().update(data).finalize()
}

pub fn hash_many(data: &[u8], len: usize, out: &mut [u8]) {
	let count = out.len() / OUT_LEN;
	assert_eq!((data.len(), out.len()), (count * len, count * OUT_LEN));
	for (input, digest) in data.chunks_exact(len).zip(out.chunks_exact_mut(OUT_LEN)) {
		digest.copy_from_slice(&hash(input));
	}
}

pub fn shake256(parts: &[&[u8]], out: &mut [u8]) {
	let mut shake = Shake::v256();
	for part in parts {
		shake.update(part);
	}
	shake.finalize(out);
}

pub fn shake256_many(data: &[u8], len: usize, out: &mut [u8], out_len: usize) {
	let count = out.len() / out_len;
	assert_eq!((data.len(), out.len()), (count * len, count * out_len));
	for (input, digest) in data.chunks_exact(len).zip(out.chunks_exact_mut(out_len)) {
		shake256(&[input], digest);
	}
}

pub fn wipe<T: Copy + Default>(items: &mut [T]) {
	items.fill(T::default());
	core::hint::black_box(&mut *items);
	core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// Bytes of FIPS 205's compressed address `ADRSc`, the tweak of [`th`].
pub const ADRS_LEN: usize = 22;
/// A compressed address.
pub type Adrs = [u8; ADRS_LEN];

// Address types both schemes use, FIPS 205's numbering.
pub const ADRS_CHAIN: u8 = 0;
pub const ADRS_WOTS_PK: u8 = 1;
pub const ADRS_TREE: u8 = 2;
/// A chain's secret start.
pub const ADRS_WOTS_PRF: u8 = 5;
/// The key derivation's, past FIPS 205's types and each scheme's own.
pub const ADRS_KEYS: u8 = 9;

/// `ADRSc = layer (1) | tree (8) | type (1) | keypair (4) | word2 (4) | word3 (4)`, big endian.
pub fn adrs(layer: usize, tree: u64, typ: u8, keypair: u32, word2: u32, word3: u32) -> Adrs {
	let mut out = [0; ADRS_LEN];
	out[0] = layer as u8;
	out[1..9].copy_from_slice(&tree.to_be_bytes());
	out[9] = typ;
	out[10..14].copy_from_slice(&keypair.to_be_bytes());
	out[14..18].copy_from_slice(&word2.to_be_bytes());
	out[18..22].copy_from_slice(&word3.to_be_bytes());
	out
}

/// The tweakable hash of leanXMSS and leanSPHINCS, `Th(P, A, x) = Truncate_N(Keccak-256(P | A |
/// x))`: `P` the key's `N`-byte public parameter (`PK.seed`), `A` a compressed address and `x` the
/// values concatenated, no padding.
pub fn th<const N: usize>(p: &[u8; N], a: &Adrs, x: &[u8]) -> [u8; N] {
	truncate(Hasher::new().update(p).update(a).update(x).finalize())
}

/// [`th`] over `K` values, concatenated.
pub fn th_digests<const N: usize, const K: usize>(
	p: &[u8; N],
	a: &Adrs,
	values: &[[u8; N]; K],
) -> [u8; N] {
	th(p, a, values.as_flattened())
}

/// FIPS 205's pure framing of `context`, `0 | len(context) | context`, in `F = len(context) + 2`
/// bytes.
pub const fn frame<const F: usize>(context: &[u8]) -> [u8; F] {
	assert!(F == context.len() + 2 && context.len() < 256);
	let mut out = [0; F];
	out[1] = context.len() as u8;
	let mut k = 0;
	while k < context.len() {
		out[2 + k] = context[k];
		k += 1;
	}
	out
}

/// `Truncate_N`: an `N`-byte hash value from a Keccak-256 output.
pub fn truncate<const N: usize>(output: [u8; OUT_LEN]) -> [u8; N] {
	output[..N].try_into().expect("fixed length slice; qed")
}

/// The root that `leaf`, at index `e`, and its authentication `path` reach, `node(z, j, children)`
/// hashing node `j` at height `z`.
pub fn path_fold<const N: usize>(
	leaf: [u8; N],
	e: usize,
	path: &[[u8; N]],
	node: impl Fn(usize, usize, &[[u8; N]; 2]) -> [u8; N],
) -> [u8; N] {
	path.iter().enumerate().fold(leaf, |current, (z, &sibling)| {
		// Bit `z` of `e` says whether the node is the right child.
		let children = if (e >> z) & 1 == 0 { [current, sibling] } else { [sibling, current] };
		// Two shifts: `z + 1` can be the width of `e`.
		node(z + 1, (e >> z) >> 1, &children)
	})
}
