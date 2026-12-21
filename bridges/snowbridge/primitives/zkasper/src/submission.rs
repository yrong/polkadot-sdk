// SPDX-License-Identifier: Apache-2.0

//! Isolated benchmark runtime. These checkpoints cannot authorize Snowbridge messages.

use crate::{verifier::PROOF_BYTES, verify, Checkpoint};
use alloc::vec::Vec;
use frame_benchmarking::{v2::*, BenchmarkResult, Benchmarking};
use frame_support::{derive_impl, pallet_prelude::*};
use frame_system::{ensure_signed, pallet_prelude::OriginFor, RawOrigin};
use hex_literal::hex;
use pallet::*;
use sp_runtime::{generic, traits::BlakeTwo256};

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
	pub type Finalized<T> = StorageValue<_, (u64, [u8; 32], [u8; 32])>;

	#[pallet::error]
	pub enum Error<T> {
		MissingCheckpoint,
		InvalidProof,
	}

	#[pallet::call]
	impl<T: Config> Pallet<T> {
		#[pallet::call_index(0)]
		#[pallet::weight(Weight::MAX)]
		pub fn submit(origin: OriginFor<T>, proof: Proof) -> DispatchResult {
			ensure_signed(origin)?;
			let expected = Expected::<T>::get().ok_or(Error::<T>::MissingCheckpoint)?;
			let result = verify(&expected, &proof).ok_or(Error::<T>::InvalidProof)?;
			Finalized::<T>::put((expected.epoch, expected.root, result.boundary_state_root));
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

		#[extrinsic_call]
		_(RawOrigin::Signed(caller), proof);

		assert_eq!(
			Finalized::<T>::get(),
			Some((
				checkpoint.epoch,
				checkpoint.root,
				hex!("450095b739aca79af13cad624b3bacf3ab8fedfb1f99c348c3ef9a2b16cdb51e")
			))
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
	fn submit_proof(proof: Vec<u8>) -> bool {
		let Ok(proof) = Proof::try_from(proof) else { return false };
		Stream::submit(RuntimeOrigin::signed(1), proof).is_ok()
	}

	fn benchmark_submission(verify_result: bool, repeats: u32) -> Vec<BenchmarkResult> {
		Stream::run_benchmark(b"submit", &[], &[], verify_result, repeats)
			.expect("submission benchmark should complete")
	}
}
