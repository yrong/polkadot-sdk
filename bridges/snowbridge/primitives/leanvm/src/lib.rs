// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 Snowfork <contact@snowfork.com>

//! Verification of leanVM aggregate proofs for leanXMSS signers of one message.

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

#[macro_use]
extern crate alloc;

mod verifier;

use alloc::vec::Vec;
use verifier::{keccak_hash, Bytecode, E};

/// The caller must authenticate the signer set and enforce quorum independently.
/// Each key must occur once. The aggregate does not attest to specific leaf indices.
pub fn verify(proof: &[u8], signers: &[[u8; 40]], message: &[u8; 40]) -> bool {
	const DEFERRED_LEN: usize = (Bytecode::LOG_LEN + 1) * 24;
	let Some((deferred, execution)) = proof.split_first_chunk::<DEFERRED_LEN>() else {
		return false;
	};
	if signers.is_empty() {
		return false;
	}
	let mut keys = signers.to_vec();
	keys.sort_unstable();
	if keys.windows(2).any(|p| p[0] == p[1]) {
		return false;
	}
	let mut claims = Vec::new();
	for key in keys {
		claims.extend_from_slice(&key);
		claims.extend_from_slice(message);
	}

	let guest = Bytecode::guest();
	let mut statement = Vec::new();
	statement.extend_from_slice(&guest.fiat_shamir_iv.0);
	statement.extend_from_slice(&keccak_hash(&claims).0);
	// No leanSPHINCS claims or data availability commitment.
	statement.extend_from_slice(&keccak_hash(&[]).0);
	statement.extend_from_slice(&[0; 32]);
	statement.extend_from_slice(deferred);
	statement.resize(statement.len().next_multiple_of(16), 0);
	let public_input = keccak_hash(&statement);
	if verifier::verify_execution(&guest, &public_input.0, execution).is_err() {
		return false;
	}

	// Recursive proofs defer one more evaluation of the same guest to the receiver.
	let words = deferred.as_chunks::<24>().0;
	let point: Vec<_> = words[..Bytecode::LOG_LEN]
		.iter()
		.map(|bytes| {
			let limbs = bytes.as_chunks::<8>().0;
			E::new(
				u64::from_le_bytes(limbs[0]),
				u64::from_le_bytes(limbs[1]),
				u64::from_le_bytes(limbs[2]),
			)
		})
		.collect();
	guest
		.evaluate(&point)
		.is_ok_and(|value| value.to_bytes() == words[Bytecode::LOG_LEN])
}
