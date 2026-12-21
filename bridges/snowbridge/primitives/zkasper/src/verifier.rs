// SPDX-License-Identifier: Apache-2.0

use super::{Checkpoint, Finalization};
use alloc::vec::Vec;
use codec::Decode;

// Pin the setup from zkasper's recursion verifier independently of the proof trailer.
const SETUP: [u64; 4] =
	[11800534191493876478, 6047701255643179780, 11700752144183100736, 12226993988674551281];

// This experimental pin comes from the archive and still needs an independent guest rebuild.
const PROGRAM: [u64; 4] =
	[6198364613264928737, 8383002290141570264, 18138692238470068428, 10591747890106094094];

#[derive(Decode)]
struct Journal {
	accumulator: [u8; 32],
	next_accumulator: [u8; 32],
	finalized_epoch: u64,
	finalized_root: [u8; 32],
	boundary_state_root: [u8; 32],
	justified_epoch: u64,
	justified_root: [u8; 32],
	program: [u64; 4],
}

pub(crate) const PROOF_BYTES: u32 = 369_224;

/// Check one uncompressed Poseidon1 stream-final proof against the expected checkpoint.
pub fn verify(expected: &Checkpoint, proof: &[u8]) -> Option<Finalization> {
	if proof.len() != PROOF_BYTES as usize {
		return None;
	}
	let words: Vec<u64> = proof.as_chunks::<8>().0.iter().map(|w| u64::from_le_bytes(*w)).collect();
	let (body, setup) = words.split_last_chunk::<4>()?;
	if setup != &SETUP || body[..3] != [0, 69, 1] || body[3..7] != PROGRAM {
		return None;
	}

	let mut outputs = [0u8; 4 * zisk_verifier::ZISK_PUBLICS];
	for (out, &word) in outputs.chunks_exact_mut(4).zip(&body[7..]) {
		out.copy_from_slice(&u32::try_from(word).ok()?.to_le_bytes());
	}
	let mut remaining = &outputs[..];
	let claim = Journal::decode(&mut remaining).ok()?;
	// The recursive stream binds its predecessor through the program key in the journal.
	if remaining.iter().any(|&v| v != 0) ||
		claim.program != PROGRAM ||
		claim.accumulator != expected.accumulator ||
		claim.finalized_epoch != expected.epoch ||
		claim.finalized_root != expected.root ||
		claim.justified_epoch != expected.epoch.checked_add(1)?
	{
		return None;
	}
	if !zisk_verifier::verify_vadcop_final_proof(body, &SETUP, "Poseidon1") {
		return None;
	}

	Some(Finalization {
		boundary_state_root: claim.boundary_state_root,
		justified: Checkpoint {
			epoch: claim.justified_epoch,
			root: claim.justified_root,
			accumulator: claim.next_accumulator,
		},
	})
}
