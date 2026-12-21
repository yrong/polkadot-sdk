// SPDX-License-Identifier: Apache-2.0

//! Experimental verifier for archived Ethereum mainnet zkasper stream-final proofs.
//! The starting accumulator and the program identity must be trusted independently.

#![cfg_attr(not(feature = "std"), no_std)]

#[cfg(target_arch = "wasm32")]
extern crate alloc;

use codec::{Decode, Encode};

#[cfg(feature = "std")]
include!(concat!(env!("OUT_DIR"), "/wasm_binary.rs"));

#[cfg(all(target_arch = "wasm32", feature = "wasm-api", feature = "runtime-benchmarks"))]
mod submission;
#[cfg(target_arch = "wasm32")]
mod verifier;
#[cfg(target_arch = "wasm32")]
pub use verifier::verify;

/// The checkpoint and validator accumulator the next proof must finalize against.
#[derive(Clone, Copy, Debug, Decode, Encode, PartialEq, Eq)]
#[cfg_attr(feature = "runtime-benchmarks", derive(codec::MaxEncodedLen, scale_info::TypeInfo))]
pub struct Checkpoint {
	pub epoch: u64,
	pub root: [u8; 32],
	pub accumulator: [u8; 32],
}

/// The checkpoint header and the authenticated root used for historical block proofs.
#[cfg(feature = "runtime-benchmarks")]
#[derive(Debug, Decode, Encode, PartialEq, codec::MaxEncodedLen, scale_info::TypeInfo)]
pub struct FinalizedHeader {
	pub epoch: u64,
	pub header: snowbridge_beacon_primitives::BeaconHeader,
	pub block_roots_root: sp_core::H256,
	pub boundary_state_root: [u8; 32],
}

/// Only the input checkpoint is finalized. Its successor still needs another proof.
#[derive(Debug, Decode, Encode, PartialEq, Eq)]
pub struct Finalization {
	/// The state at the epoch boundary, which can differ from the block state for a skipped slot.
	pub boundary_state_root: [u8; 32],
	pub justified: Checkpoint,
}

#[cfg(all(target_arch = "wasm32", feature = "wasm-api"))]
mod wasm {
	use super::*;
	use alloc::vec::Vec;
	use sp_io as _;

	sp_core::wasm_export_functions! {
		fn verify_finalization(expected: Checkpoint, proof: Vec<u8>) -> Option<Finalization> {
			verify(&expected, &proof)
		}
	}
}
