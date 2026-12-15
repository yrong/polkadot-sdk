// SPDX-License-Identifier: MIT
// SPDX-FileCopyrightText: 2026 leanEthereum

//! Evaluate the fixed aggregation guest using the upstream verifier's block decomposition.

#[cfg(test)]
use super::layout::*;
use super::{hash::Digest, multilinear::eq_kernel, VerifierError, E, K};

const BLOCK_LOG: usize = 14;

pub struct Bytecode {
	pub fiat_shamir_iv: Digest,
	blocks: &'static [u8],
}

impl Bytecode {
	pub const LOG_LEN: usize = 23;

	pub fn guest() -> Self {
		let (iv, blocks) = include_bytes!("../../guest.dat")
			.split_first_chunk::<32>()
			.expect("the generated guest includes its IV; qed");
		Self { fiat_shamir_iv: Digest(*iv), blocks }
	}

	pub fn len(&self) -> usize {
		1 << Self::LOG_LEN
	}

	pub fn evaluate(&self, point: &[E]) -> Result<E, VerifierError> {
		if point.len() != Self::LOG_LEN {
			return Err(VerifierError::MultilinearSize);
		}
		let (low, high) = point.split_at(BLOCK_LOG);
		let weights = eq_kernel(low);
		let mut data = self.blocks;
		let mut value = E::ZERO;
		for scale in eq_kernel(high) {
			let mut block = E::ZERO;
			for _ in 0..u16::from_le_bytes(take(&mut data)) {
				let word = K(u64::from_le_bytes(take(&mut data)));
				let mut sum = E::ZERO;
				let mut position = 0;
				for _ in 0..u16::from_le_bytes(take(&mut data)) {
					position += usize::from(u16::from_le_bytes(take(&mut data)));
					sum += weights[position];
				}
				block += sum * word;
			}
			value += block * scale;
		}
		debug_assert!(data.is_empty());
		Ok(value)
	}
}

fn take<const N: usize>(data: &mut &'static [u8]) -> [u8; N] {
	let (word, rest) = data.split_first_chunk().expect("only generated guest data is read; qed");
	*data = rest;
	*word
}

/// A `KECCAK`'s flag operand, bit `k` its flag `k` (`g = x`): no bit from `KECCAK_FLAGS` on;
/// exactly one write mode, the state, its first two cells or a placed write; the odd output layout
/// only for the state; the value slots read on an even row.
#[cfg(test)]
pub fn keccak_flags_are_valid(word: u64) -> bool {
	let flag = |k: usize| word >> k & 1 == 1;
	let modes = (word >> KECCAK_FLAG_PLACE).count_ones() +
		u32::from(flag(KECCAK_FLAG_STATE)) +
		u32::from(flag(KECCAK_FLAG_TWO));
	word >> KECCAK_FLAGS == 0 &&
		modes == 1 &&
		!(flag(KECCAK_FLAG_OUT_ODD) && !flag(KECCAK_FLAG_STATE)) &&
		!(flag(KECCAK_FLAG_VAL) && flag(KECCAK_FLAG_IN_ODD))
}
