// SPDX-License-Identifier: Apache-2.0

//! Isolated benchmark runtime. These checkpoints cannot authorize Snowbridge messages.

#[path = "../tests/fixtures/mod.rs"]
mod fixtures;

use crate::{verifier::PROOF_BYTES, verify, Checkpoint, FinalizedHeader};
use alloc::vec::Vec;
use frame_benchmarking::{v2::*, BenchmarkResult, Benchmarking};
use frame_support::{derive_impl, pallet_prelude::*};
use frame_system::{ensure_signed, pallet_prelude::OriginFor, RawOrigin};
use hex_literal::hex;
use pallet::*;
use snowbridge_beacon_primitives::{
	merkle_proof::{generalized_index_length, subtree_index},
	verify_merkle_branch, BeaconHeader,
};
use sp_core::H256;
use sp_runtime::{generic, traits::BlakeTwo256};

// This benchmark uses only Fulu mainnet headers.
const BLOCK_ROOTS_INDEX: usize = 69;
const SLOTS_PER_EPOCH: u64 = 32;
type Branch = [H256; generalized_index_length(BLOCK_ROOTS_INDEX)];

type Proof = BoundedVec<u8, ConstU32<PROOF_BYTES>>;

#[frame_support::pallet]
mod pallet {
	use super::*;

	#[pallet::config]
	pub trait Config: frame_system::Config {}

	#[pallet::pallet]
	pub struct Pallet<T>(_);

	#[pallet::storage]
	pub type Expected<T> = StorageValue<_, Checkpoint>;

	#[pallet::storage]
	pub type Finalized<T> = StorageValue<_, FinalizedHeader>;

	#[pallet::error]
	pub enum Error<T> {
		MissingCheckpoint,
		InvalidHeader,
		InvalidHistory,
		InvalidProof,
	}

	#[pallet::call]
	impl<T: Config> Pallet<T> {
		#[pallet::call_index(0)]
		#[pallet::weight(Weight::MAX)]
		pub fn submit(
			origin: OriginFor<T>,
			proof: Proof,
			header: BeaconHeader,
			block_roots_root: H256,
			branch: Branch,
		) -> DispatchResult {
			ensure_signed(origin)?;
			let expected = Expected::<T>::get().ok_or(Error::<T>::MissingCheckpoint)?;
			let boundary =
				expected.epoch.checked_mul(SLOTS_PER_EPOCH).ok_or(Error::<T>::InvalidHeader)?;
			ensure!(header.slot <= boundary, Error::<T>::InvalidHeader);
			let root = header.hash_tree_root().map_err(|_| Error::<T>::InvalidHeader)?;
			ensure!(root.0 == expected.root, Error::<T>::InvalidHeader);
			ensure!(
				verify_merkle_branch(
					block_roots_root,
					&branch,
					subtree_index(BLOCK_ROOTS_INDEX),
					generalized_index_length(BLOCK_ROOTS_INDEX),
					header.state_root,
				),
				Error::<T>::InvalidHistory
			);
			let result = verify(&expected, &proof).ok_or(Error::<T>::InvalidProof)?;
			// A missed boundary slot advances the state without changing the checkpoint block.
			if header.slot == boundary {
				ensure!(
					header.state_root.0 == result.boundary_state_root,
					Error::<T>::InvalidHeader
				);
			}
			Finalized::<T>::put(FinalizedHeader {
				epoch: expected.epoch,
				header,
				block_roots_root,
				boundary_state_root: result.boundary_state_root,
			});
			Expected::<T>::put(result.justified);
			Ok(())
		}
	}
}

type Block = generic::Block<
	generic::Header<u32, BlakeTwo256>,
	generic::UncheckedExtrinsic<u64, RuntimeCall, (), ()>,
>;

frame_support::construct_runtime!(
	pub enum Runtime {
		System: frame_system,
		Stream: pallet,
	}
);

#[derive_impl(frame_system::config_preludes::TestDefaultConfig)]
impl frame_system::Config for Runtime {
	type Block = Block;
}

impl Config for Runtime {}

#[benchmarks]
mod benchmarks {
	use super::*;

	#[benchmark]
	fn submit() {
		let caller = whitelisted_caller::<T::AccountId>();
		let checkpoint = Checkpoint {
			epoch: 470_062,
			root: hex!("ad88468403497c2d897d664fb43dabee6be6a6b9a4bf776ac43a488280c510d2"),
			accumulator: hex!("2a2f530423298cf5057aac83b6508eaf9fccab85be9b4e9666f65931c640fae8"),
		};
		Expected::<T>::put(checkpoint);
		let proof: Proof = include_bytes!("../tests/470063.proof")
			.to_vec()
			.try_into()
			.expect("published proof fits the call bound; qed");

		let (header, block_roots_root, branch) = fixtures::header_and_history();

		#[extrinsic_call]
		_(RawOrigin::Signed(caller), proof, header, block_roots_root, branch);

		assert_eq!(
			Finalized::<T>::get(),
			Some(FinalizedHeader {
				epoch: checkpoint.epoch,
				header,
				block_roots_root,
				boundary_state_root: header.state_root.0,
			})
		);
		assert_eq!(
			Expected::<T>::get(),
			Some(Checkpoint {
				epoch: 470_063,
				root: hex!("ca6da0b3ac1bf11765475bbac48ba68b5f9d3a8db9841026d6867df382fd6301"),
				accumulator: hex!(
					"c3e7e84cfeeee3631cb4deed1409f8c12a98966e2ea05da9b934ebf2e65cbb1a"
				),
			})
		);
	}
}

sp_core::wasm_export_functions! {
	fn submit_proof(proof: Vec<u8>, header: BeaconHeader, block_roots_root: H256, branch: Vec<H256>) -> bool {
		let Ok(proof) = Proof::try_from(proof) else { return false };
		let Ok(branch) = Branch::try_from(branch) else { return false };
		Stream::submit(RuntimeOrigin::signed(1), proof, header, block_roots_root, branch).is_ok()
	}

	fn benchmark_submission(verify_result: bool, repeats: u32) -> Vec<BenchmarkResult> {
		Stream::run_benchmark(b"submit", &[], &[], verify_result, repeats)
			.expect("submission benchmark should complete")
	}
}
