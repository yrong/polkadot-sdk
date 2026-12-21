// SPDX-License-Identifier: Apache-2.0

//! Isolated benchmark runtime for header import and historical Gateway receipt verification.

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
	verify_merkle_branch, BeaconHeader, Fork, ForkVersions,
};
use snowbridge_inbound_queue_primitives::v2::Message;
use snowbridge_pallet_ethereum_client::{
	self as ethereum_client,
	config::{electra::BLOCK_ROOTS_INDEX, SLOTS_PER_EPOCH},
};
use snowbridge_verification_primitives::{EventProof, Verifier};
use sp_core::H256;
use sp_runtime::{generic, traits::BlakeTwo256};

type Branch = [H256; generalized_index_length(BLOCK_ROOTS_INDEX)];

type Proof = BoundedVec<u8, ConstU32<PROOF_BYTES>>;

#[frame_support::pallet]
mod pallet {
	use super::*;

	#[pallet::config]
	pub trait Config: frame_system::Config + ethereum_client::Config {}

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
			let boundary = expected
				.epoch
				.checked_mul(SLOTS_PER_EPOCH as u64)
				.ok_or(Error::<T>::InvalidHeader)?;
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
			ethereum_client::Pallet::<T>::store_finalized_header(header, block_roots_root)?;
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
		ArchiveClient: ethereum_client::{Pallet, Storage, Event<T>},
	}
);

#[derive_impl(frame_system::config_preludes::TestDefaultConfig)]
impl frame_system::Config for Runtime {
	type Block = Block;
}

impl Config for Runtime {}

frame_support::parameter_types! {
	// The benchmark covers Fulu mainnet receipts, which commit to execution payload headers.
	pub const MainnetForks: ForkVersions = ForkVersions {
		genesis: Fork { version: hex!("00000000"), epoch: 0 },
		altair: Fork { version: hex!("01000000"), epoch: 74_240 },
		bellatrix: Fork { version: hex!("02000000"), epoch: 144_896 },
		capella: Fork { version: hex!("03000000"), epoch: 194_048 },
		deneb: Fork { version: hex!("04000000"), epoch: 269_568 },
		electra: Fork { version: hex!("05000000"), epoch: 364_032 },
		fulu: Fork { version: hex!("06000000"), epoch: 411_392 },
		gloas: Fork { version: hex!("07000000"), epoch: u64::MAX },
	};
}

impl ethereum_client::Config for Runtime {
	type RuntimeEvent = RuntimeEvent;
	type ForkVersions = MainnetForks;
	type FreeHeadersInterval = ();
	type WeightInfo = ();
}

#[benchmarks]
mod benchmarks {
	use super::*;

	#[benchmark]
	fn submit() {
		let caller = whitelisted_caller::<T::AccountId>();
		let checkpoint = Checkpoint {
			epoch: 470_062,
			root: hex!("ad88468403497c2d897d664fb43dabee6be6a6b9a4bf776ac43a488280c510d2"),
			accumulator: fixtures::ACCUMULATOR,
		};
		Expected::<T>::put(checkpoint);
		let proof: Proof = include_bytes!("../tests/470063.proof")
			.to_vec()
			.try_into()
			.expect("published proof fits the call bound; qed");

		let (header, block_roots_root, branch) = fixtures::header_and_history();

		#[extrinsic_call]
		_(RawOrigin::Signed(caller), proof, header, block_roots_root, branch);

		assert_eq!(ethereum_client::LatestFinalizedBlockRoot::<T>::get().0, checkpoint.root);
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

	fn gateway_nonce(event: EventProof) -> Option<u64> {
		ArchiveClient::verify(&event.event_log, &event.proof).ok()?;
		let message = Message::try_from(&event.event_log).ok()?;
		(message.gateway.0 == hex!("27ca963c279c93801941e1eb8799c23f407d68e7")).then_some(message.nonce)
	}

	fn benchmark_submission(verify_result: bool, repeats: u32) -> Vec<BenchmarkResult> {
		Stream::run_benchmark(b"submit", &[], &[], verify_result, repeats)
			.expect("submission benchmark should complete")
	}
}
