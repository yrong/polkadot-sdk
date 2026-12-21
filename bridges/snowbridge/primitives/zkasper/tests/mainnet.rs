// SPDX-License-Identifier: Apache-2.0

mod fixtures;

use codec::{DecodeAll, Encode};
use hex_literal::hex;
use sc_executor::WasmExecutor;
use snowbridge_beacon_primitives::{
	merkle_proof::{generalized_index_length, subtree_index},
	verify_merkle_branch,
};
use snowbridge_pallet_ethereum_client::{
	config::{electra::BLOCK_ROOTS_INDEX, SLOTS_PER_EPOCH},
	mock::{new_tester, EthereumBeaconClient},
};
use snowbridge_zkasper_verifier::{Checkpoint, Finalization, WASM_BINARY};
use sp_core::{
	traits::{CallContext, CodeExecutor, Externalities, RuntimeCode, WrappedRuntimeCode},
	H256,
};

const PROOF: &[u8] = include_bytes!("470063.proof");

#[cfg(feature = "runtime-benchmarks")]
type Hosts = (sp_io::SubstrateHostFunctions, frame_benchmarking::benchmarking::HostFunctions);
#[cfg(not(feature = "runtime-benchmarks"))]
type Hosts = sp_io::SubstrateHostFunctions;

fn call<R: DecodeAll>(
	executor: &WasmExecutor<Hosts>,
	ext: &mut dyn Externalities,
	method: &str,
	input: impl Encode,
) -> R {
	let wasm = WASM_BINARY.expect("build the Wasm verifier to run this test");
	let runtime = RuntimeCode {
		code_fetcher: &WrappedRuntimeCode(wasm.into()),
		heap_pages: None,
		hash: sp_io::hashing::blake2_256(wasm).to_vec(),
	};
	let (result, _) = executor.call(
		ext,
		&runtime,
		method,
		&input.encode(),
		CallContext::Onchain { import: true },
	);
	let output = result.expect("Wasm call should not trap");
	R::decode_all(&mut &output[..]).expect("SCALE result; qed")
}

#[test]
fn verify_against_stored_checkpoint() {
	let mut ext = new_tester();
	let (header, block_roots_root, block_roots_branch) = fixtures::header_and_history();
	// Fulu retains the Electra layout. Use its validators and block roots indices for this fixture.
	const VALIDATORS_INDEX: usize = 75;
	let validators_root =
		H256(hex!("892712ec98596cbd6bf84d2304414ee306290eb848734791517092adab20297e"));
	let validators_branch = [
		hex!("c6341f0000000000000000000000000000000000000000000000000000000000").into(),
		hex!("13547644b2429519bbf0bbfdf57f72b1810fc98c1e9f3da0289ea72ea342ea54").into(),
		hex!("c9b12010077423d267e764012a21f9376cd6e3a8b4561480acfd3612a03131bf").into(),
		hex!("608ee94ae362a4731b8f76373f549e33b3fa9b00dc6dd88ba0318ec6b7b9d4eb").into(),
		hex!("2e9692a242ed26e7af5d32846724cdac01f95246c84ae29696932e45b0b385bd").into(),
		hex!("32356b691ea7847d8c86534bc28032255d66a26147d082999528399f03a20118").into(),
	];
	for (index, leaf, branch) in [
		(VALIDATORS_INDEX, validators_root, validators_branch),
		(BLOCK_ROOTS_INDEX, block_roots_root, block_roots_branch),
	] {
		let verify_branch = |branch: &[H256]| {
			verify_merkle_branch(
				leaf,
				branch,
				subtree_index(index),
				generalized_index_length(index),
				header.state_root,
			)
		};
		assert!(verify_branch(&branch));
		let mut wrong = branch;
		wrong[0].0[0] ^= 1;
		assert!(!verify_branch(&wrong));
	}
	let root = header.hash_tree_root().expect("valid mainnet header; qed");
	let anchor = ext.execute_with(|| {
		EthereumBeaconClient::store_finalized_header(header, block_roots_root)
			.expect("verified fixture header and block roots; qed");
		let stored = EthereumBeaconClient::finalized_beacon_state(root)
			.expect("fixture checkpoint was stored; qed");
		assert_eq!(stored.block_roots_root, block_roots_root);
		Checkpoint {
			epoch: stored.slot / SLOTS_PER_EPOCH as u64,
			root: EthereumBeaconClient::latest_finalized_block_root().0,
			// The SSZ branch authenticates the registry. Its accumulator was rebuilt off-chain.
			accumulator: fixtures::ACCUMULATOR,
		}
	});

	let executor = WasmExecutor::<Hosts>::builder().build();
	let mut verify = |checkpoint: Checkpoint, proof: &[u8]| {
		call::<Option<Finalization>>(
			&executor,
			&mut ext.ext(),
			"verify_finalization",
			(checkpoint, proof),
		)
	};

	let finalized = verify(anchor, PROOF).expect("archived proof for this checkpoint; qed");
	assert_eq!(finalized.boundary_state_root, header.state_root.0);
	assert_eq!(
		finalized.justified,
		Checkpoint {
			epoch: 470_063,
			root: hex!("ca6da0b3ac1bf11765475bbac48ba68b5f9d3a8db9841026d6867df382fd6301"),
			accumulator: hex!("c3e7e84cfeeee3631cb4deed1409f8c12a98966e2ea05da9b934ebf2e65cbb1a"),
		}
	);

	assert!(verify(finalized.justified, PROOF).is_none());
	assert!(verify(Checkpoint { epoch: anchor.epoch + 1, ..anchor }, PROOF).is_none());
	assert!(verify(Checkpoint { root: [0; 32], ..anchor }, PROOF).is_none());
	assert!(verify(Checkpoint { accumulator: [0; 32], ..anchor }, PROOF).is_none());
	assert!(verify(anchor, &PROOF[..PROOF.len() - 1]).is_none());
	// The next accumulator, boundary state root and justified root rely on the STARK for binding.
	for offset in [24, 120, 200, 264, 344, 408, 472, PROOF.len() / 2, PROOF.len() - 1] {
		let mut bad = PROOF.to_vec();
		bad[offset] ^= 1;
		assert!(verify(anchor, &bad).is_none(), "accepted change at offset {offset}");
	}
	#[cfg(feature = "runtime-benchmarks")]
	{
		use frame_support::storage::{storage_prefix, unhashed};
		let expected_key = storage_prefix(b"Stream", b"Expected");
		let finalized_key = storage_prefix(b"Stream", b"Finalized");
		let submit =
			|ext: &mut dyn Externalities, proof: &[u8], header, history: H256, branch: &[H256]| {
				call::<bool>(&executor, ext, "submit_proof", (proof, header, history, branch))
			};
		let branch = &block_roots_branch;
		assert!(!submit(&mut ext.ext(), PROOF, header, block_roots_root, branch));
		ext.execute_with(|| unhashed::put(&expected_key, &anchor));

		let mut wrong_header = header;
		wrong_header.proposer_index += 1;
		assert!(!submit(&mut ext.ext(), PROOF, wrong_header, block_roots_root, branch));
		assert!(!submit(&mut ext.ext(), PROOF, header, H256::zero(), branch));
		assert!(!submit(&mut ext.ext(), PROOF, header, block_roots_root, &branch[1..]));
		let mut wrong_branch = block_roots_branch;
		wrong_branch[0].0[0] ^= 1;
		assert!(!submit(&mut ext.ext(), PROOF, header, block_roots_root, &wrong_branch));
		let mut corrupt = PROOF.to_vec();
		corrupt[PROOF.len() / 2] ^= 1;
		assert!(!submit(&mut ext.ext(), &corrupt, header, block_roots_root, branch));
		ext.execute_with(|| {
			assert_eq!(unhashed::get(&expected_key), Some(anchor));
			assert!(!unhashed::exists(&finalized_key));
		});
		assert!(submit(&mut ext.ext(), PROOF, header, block_roots_root, branch));
		assert!(!submit(&mut ext.ext(), PROOF, header, block_roots_root, branch));
		ext.execute_with(|| {
			assert_eq!(unhashed::get(&expected_key), Some(finalized.justified));
			assert_eq!(
				unhashed::get(&finalized_key),
				Some(snowbridge_zkasper_verifier::FinalizedHeader {
					epoch: anchor.epoch,
					header,
					block_roots_root,
					boundary_state_root: header.state_root.0,
				})
			);
		});
	}
	ext.execute_with(|| assert_eq!(EthereumBeaconClient::latest_finalized_block_root(), root));
}

#[cfg(feature = "runtime-benchmarks")]
#[test]
fn skipped_boundary_uses_history_from_the_checkpoint_block() {
	use frame_support::storage::{storage_prefix, unhashed};
	use snowbridge_zkasper_verifier::FinalizedHeader;

	let mut ext = new_tester();
	let executor = WasmExecutor::<Hosts>::builder().build();
	let proof = include_bytes!("470041.proof").as_slice();
	let (header, block_roots_root, branch) = fixtures::skipped_boundary();
	let expected = Checkpoint {
		epoch: 470_040,
		root: hex!("ecf75e1cbfb1062d5ac5806eadba19bb1ecb52cfe27b404fd015531b87bc683f"),
		accumulator: hex!("c707668f86709ae75396ecbbb5ba497659a21d1da5e5cc603038ae00a4ace3ee"),
	};
	let boundary_state_root =
		hex!("f241193f28395551e04bd9c4f7a48a024456addc4a14809e1c731c78d5c416d7");
	assert_ne!(header.state_root.0, boundary_state_root);
	let expected_key = storage_prefix(b"Stream", b"Expected");
	let finalized_key = storage_prefix(b"Stream", b"Finalized");
	ext.execute_with(|| unhashed::put(&expected_key, &expected));

	let (wrong_root, wrong_branch) = fixtures::boundary_history();
	assert!(verify_merkle_branch(
		wrong_root,
		&wrong_branch,
		subtree_index(BLOCK_ROOTS_INDEX),
		generalized_index_length(BLOCK_ROOTS_INDEX),
		boundary_state_root.into()
	));
	assert!(!call::<bool>(
		&executor,
		&mut ext.ext(),
		"submit_proof",
		(proof, header, wrong_root, wrong_branch.as_slice())
	));
	ext.execute_with(|| {
		assert_eq!(unhashed::get(&expected_key), Some(expected));
		assert!(!unhashed::exists(&finalized_key));
	});
	assert!(call::<bool>(
		&executor,
		&mut ext.ext(),
		"submit_proof",
		(proof, header, block_roots_root, branch.as_slice())
	));
	ext.execute_with(|| {
		assert_eq!(
			unhashed::get(&finalized_key),
			Some(FinalizedHeader {
				epoch: expected.epoch,
				header,
				block_roots_root,
				boundary_state_root,
			})
		);
		assert_eq!(
			unhashed::get(&expected_key),
			Some(Checkpoint {
				epoch: 470_041,
				root: hex!("d5ee9c0c2b83ee4ea8b49d699c6b948d1408206944254cb5b45ffcf960ec23f9"),
				accumulator: hex!(
					"7632dbc62be410fe6197461895fbd5bc6386666719576f691ca2be42d510b33e"
				),
			})
		);
	});
}

#[cfg(feature = "runtime-benchmarks")]
#[test]
fn gateway_receipt_requires_verified_ancestor() {
	use frame_support::storage::{storage_prefix, unhashed};
	use snowbridge_verification_primitives::EventProof;

	let mut ext = new_tester();
	let executor = WasmExecutor::<Hosts>::builder().build();
	let event = EventProof::decode_all(&mut &include_bytes!("gateway-event.proof")[..])
		.expect("archived Gateway event and proofs; qed");
	let nonce = |ext: &mut dyn Externalities, event: &EventProof| {
		call::<Option<u64>>(&executor, ext, "gateway_nonce", event)
	};
	assert_eq!(event.proof.execution_proof.header.slot, 15_041_177);
	assert_eq!(event.event_log.tx_index, 118);
	assert_eq!(nonce(&mut ext.ext(), &event), None);

	let (header, block_roots_root, branch) = fixtures::header_and_history();
	let expected = Checkpoint {
		epoch: header.slot / SLOTS_PER_EPOCH as u64,
		root: header.hash_tree_root().expect("mainnet header; qed").0,
		accumulator: fixtures::ACCUMULATOR,
	};
	ext.execute_with(|| unhashed::put(&storage_prefix(b"Stream", b"Expected"), &expected));
	assert_eq!(nonce(&mut ext.ext(), &event), None);
	let submit = |ext: &mut dyn Externalities, proof: &[u8]| {
		call::<bool>(
			&executor,
			ext,
			"submit_proof",
			(proof, header, block_roots_root, branch.as_slice()),
		)
	};
	let mut corrupt = PROOF.to_vec();
	corrupt[PROOF.len() / 2] ^= 1;
	assert!(!submit(&mut ext.ext(), &corrupt));
	assert_eq!(nonce(&mut ext.ext(), &event), None);
	assert!(submit(&mut ext.ext(), PROOF));
	assert_eq!(nonce(&mut ext.ext(), &event), Some(765));

	let reject = |ext: &mut dyn Externalities, change: fn(&mut EventProof)| {
		let mut bad = event.clone();
		change(&mut bad);
		assert_eq!(nonce(ext, &bad), None);
	};
	reject(&mut ext.ext(), |e| e.proof.execution_proof.header.proposer_index += 1);
	reject(&mut ext.ext(), |e| {
		let ancestry =
			e.proof.execution_proof.ancestry_proof.as_mut().expect("historical block; qed");
		ancestry.header_branch[0].0[0] ^= 1;
	});
	reject(&mut ext.ext(), |e| e.proof.execution_proof.execution_branch[0].0[0] ^= 1);
	reject(&mut ext.ext(), |e| e.proof.receipt_proof[0][0] ^= 1);
	reject(&mut ext.ext(), |e| e.event_log.tx_index += 1);
	reject(&mut ext.ext(), |e| e.event_log.address.0[0] ^= 1);
	reject(&mut ext.ext(), |e| e.event_log.topics[0].0[0] ^= 1);
	reject(&mut ext.ext(), |e| e.event_log.data[31] ^= 1);
}

#[cfg(feature = "runtime-benchmarks")]
#[test]
fn benchmark_submission() {
	use frame_benchmarking::{Analysis, BenchmarkResult, BenchmarkSelector};
	use sc_client_db::BenchmarkingState;
	use sp_runtime::traits::BlakeTwo256;

	let executor = WasmExecutor::<Hosts>::builder().build();
	let run = |track: bool, verify: bool, repeats: u32| {
		let state = BenchmarkingState::<BlakeTwo256>::new(Default::default(), None, true, track)
			.expect("in-memory benchmark state; qed");
		let mut overlay = Default::default();
		let mut ext = sp_state_machine::Ext::new(&mut overlay, &state, None, Default::default());
		let results: Vec<BenchmarkResult> =
			call(&executor, &mut ext, "benchmark_submission", (verify, repeats));
		assert_eq!(results.len(), repeats as usize);
		results
	};

	run(false, true, 1);
	let measured = run(true, false, 1);
	let db = &measured[0];
	assert!(db.proof_size > 0);
	assert_eq!((db.reads, db.writes), (7, 8));
	let results = run(false, false, 31);
	let analysis = Analysis::median_slopes(&results, BenchmarkSelector::ExtrinsicTime)
		.expect("fixed-size proof benchmark; qed");
	let mut times: Vec<_> = results.iter().map(|r| r.extrinsic_time).collect();
	times.sort_unstable();
	println!(
		"submit reads={} writes={} storage_proof_bytes={} median_ref_time_ps={} p95_ns={}",
		db.reads, db.writes, db.proof_size, analysis.base, times[29]
	);
}
