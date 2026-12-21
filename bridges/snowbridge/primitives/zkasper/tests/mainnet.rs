// SPDX-License-Identifier: Apache-2.0

use codec::{DecodeAll, Encode};
use hex_literal::hex;
use sc_executor::WasmExecutor;
use snowbridge_beacon_primitives::{
	merkle_proof::{generalized_index_length, subtree_index},
	verify_merkle_branch, BeaconHeader,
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
	let header = BeaconHeader {
		slot: 15_041_984,
		proposer_index: 1_435_396,
		parent_root: hex!("f9e01028995cf8af5a319d5117a42a0868774bef54cfe62acae8cd338c0236b6")
			.into(),
		state_root: hex!("450095b739aca79af13cad624b3bacf3ab8fedfb1f99c348c3ef9a2b16cdb51e").into(),
		body_root: hex!("e7378a109251f7b688efb12bfc90d69ebaafaf7059e817de615a2d5d969f1d2a").into(),
	};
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
	let block_roots_root =
		H256(hex!("6bee1a05a832869442156ad8d785afead8f258553d817c807c01dfb59f9880fe"));
	let block_roots_branch = [
		hex!("8cdf3806e7d5b282cb1e3e2a6c99d9994457032d109416a7c07bffaeba0c788b").into(),
		hex!("77dd462de5dd51044107f3cce17b1939930f82cd3d31af1cd9480e59a0b0db71").into(),
		hex!("7c7fd2d48389b917e7585074b911fe92eaffd3993776383af6cddb7e7c48d488").into(),
		hex!("fdbe7fc9ed520d77dc6f7a40718088d333f7a285cdba9527f3c8b4a6668e1d51").into(),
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
			accumulator: hex!("2a2f530423298cf5057aac83b6508eaf9fccab85be9b4e9666f65931c640fae8"),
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
	// Cover the guest identity, finalized root, recursive identity, padding, STARK and setup.
	for offset in [24, 200, 408, 472, PROOF.len() / 2, PROOF.len() - 1] {
		let mut bad = PROOF.to_vec();
		bad[offset] ^= 1;
		assert!(verify(anchor, &bad).is_none());
	}
	#[cfg(feature = "runtime-benchmarks")]
	{
		use frame_support::storage::{storage_prefix, unhashed};
		let expected_key = storage_prefix(b"Stream", b"Expected");
		let finalized_key = storage_prefix(b"Stream", b"Finalized");
		let submit = |ext: &mut dyn Externalities, proof: &[u8]| {
			call::<bool>(&executor, ext, "submit_proof", proof)
		};
		assert!(!submit(&mut ext.ext(), PROOF));
		ext.execute_with(|| unhashed::put(&expected_key, &anchor));
		let mut corrupt = PROOF.to_vec();
		corrupt[PROOF.len() / 2] ^= 1;
		assert!(!submit(&mut ext.ext(), &corrupt));
		ext.execute_with(|| {
			assert_eq!(unhashed::get(&expected_key), Some(anchor));
			assert!(!unhashed::exists(&finalized_key));
		});
		assert!(submit(&mut ext.ext(), PROOF));
		assert!(!submit(&mut ext.ext(), PROOF));
		ext.execute_with(|| {
			assert_eq!(unhashed::get(&expected_key), Some(finalized.justified));
			assert_eq!(
				unhashed::get(&finalized_key),
				Some((anchor.epoch, anchor.root, header.state_root.0))
			);
		});
	}
	ext.execute_with(|| assert_eq!(EthereumBeaconClient::latest_finalized_block_root(), root));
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
	assert_eq!((db.reads, db.writes), (1, 2));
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
