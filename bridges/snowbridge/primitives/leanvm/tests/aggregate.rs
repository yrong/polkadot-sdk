// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 Snowfork <contact@snowfork.com>

use snowbridge_leanvm_verifier::verify;

fn check(proof: &[u8], keys: &[u8], message: &[u8; 40]) {
	let (keys, tail) = keys.as_chunks::<40>();
	assert!(tail.is_empty());
	assert!(verify(proof, keys, message));

	let mut wrong_message = *message;
	wrong_message[0] ^= 1;
	assert!(!verify(proof, keys, &wrong_message));

	let mut wrong_keys = keys.to_vec();
	wrong_keys[0][0] ^= 1;
	assert!(!verify(proof, &wrong_keys, message));
	assert!(!verify(proof, &keys[1..], message));

	let mut duplicate = keys.to_vec();
	duplicate.push(keys[0]);
	assert!(!verify(proof, &duplicate, message));
	assert!(!verify(&proof[..proof.len() - 1], keys, message));
}

#[test]
fn consensus_vector() {
	check(
		include_bytes!("leaf.proof"),
		include_bytes!("leaf.pubkeys"),
		include_bytes!("leaf.message"),
	);
}

#[test]
fn recursive_aggregate() {
	check(
		include_bytes!("recursive.proof"),
		include_bytes!("recursive.pubkeys"),
		include_bytes!("recursive.message"),
	);
}
