// SPDX-License-Identifier: Apache-2.0

use codec::{DecodeAll, Encode};
use hex_literal::hex;
use sc_executor::WasmExecutor;
use snowbridge_beacon_primitives::BeaconHeader;
use snowbridge_pallet_ethereum_client::{
	config::SLOTS_PER_EPOCH,
	mock::{new_tester, EthereumBeaconClient, Test},
	LatestFinalizedBlockRoot,
};
use snowbridge_zkasper_verifier::{Checkpoint, Finalization, WASM_BINARY};
use sp_core::traits::{CallContext, CodeExecutor, Externalities, RuntimeCode, WrappedRuntimeCode};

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
	let root = header.hash_tree_root().expect("valid mainnet header; qed");
	let anchor = ext.execute_with(|| {
		LatestFinalizedBlockRoot::<Test>::set(root);
		Checkpoint {
			epoch: header.slot / SLOTS_PER_EPOCH as u64,
			root: EthereumBeaconClient::latest_finalized_block_root().0,
			// A deployment must derive the starting accumulator from authenticated beacon state.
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
