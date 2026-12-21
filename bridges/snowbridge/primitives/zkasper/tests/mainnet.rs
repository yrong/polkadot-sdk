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
use sp_core::traits::{CallContext, CodeExecutor, RuntimeCode, WrappedRuntimeCode};

const PROOF: &[u8] = include_bytes!("470063.proof");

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

	let wasm = WASM_BINARY.expect("build the Wasm verifier to run this test");
	let runtime = RuntimeCode {
		code_fetcher: &WrappedRuntimeCode(wasm.into()),
		heap_pages: None,
		hash: sp_io::hashing::blake2_256(wasm).to_vec(),
	};
	let executor = WasmExecutor::<sp_io::SubstrateHostFunctions>::builder().build();
	let mut verify = |checkpoint: Checkpoint, proof: &[u8]| {
		let input = (checkpoint, proof).encode();
		let (result, _) = executor.call(
			&mut ext.ext(),
			&runtime,
			"verify_finalization",
			&input,
			CallContext::Onchain { import: true },
		);
		let bytes = result.expect("Wasm call should not trap");
		Option::<Finalization>::decode_all(&mut &bytes[..]).expect("SCALE result; qed")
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
	ext.execute_with(|| assert_eq!(EthereumBeaconClient::latest_finalized_block_root(), root));
}
