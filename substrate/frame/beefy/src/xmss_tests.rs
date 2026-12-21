// SPDX-License-Identifier: Apache-2.0

use crate as pallet_beefy;
use codec::Encode;
use frame_support::{
	assert_noop, assert_ok, construct_runtime, derive_impl,
	traits::{ConstU32, ConstU64},
};
use sp_consensus_beefy::{
	known_payloads::MMR_ROOT_ID,
	xmss_crypto::{Public, VotingWindow},
	Commitment, Payload,
};
use sp_keystore::{testing::MemoryKeystore, KeystoreExt};
use sp_runtime::{impl_opaque_keys, RuntimeAppPublic};

construct_runtime!(
	pub enum Test {
		System: frame_system,
		Balances: pallet_balances,
		Session: pallet_session,
		Beefy: pallet_beefy,
	}
);

impl_opaque_keys! {
	pub struct SessionKeys {
		pub beefy: Beefy,
	}
}

#[derive_impl(frame_system::config_preludes::TestDefaultConfig)]
impl frame_system::Config for Test {
	type Block = frame_system::mocking::MockBlock<Test>;
	type AccountData = pallet_balances::AccountData<u64>;
}

#[derive_impl(pallet_balances::config_preludes::TestDefaultConfig)]
impl pallet_balances::Config for Test {
	type AccountStore = System;
}

impl pallet_session::Config for Test {
	type RuntimeEvent = RuntimeEvent;
	type ValidatorId = u64;
	type ValidatorIdOf = sp_runtime::traits::ConvertInto;
	type ShouldEndSession = pallet_session::PeriodicSessions<ConstU64<1>, ConstU64<0>>;
	type NextSessionRotation = ();
	type SessionManager = ();
	type SessionHandler = (Beefy,);
	type Keys = SessionKeys;
	type DisablingStrategy = ();
	type WeightInfo = ();
	type Currency = Balances;
	type KeyDeposit = ();
}

impl pallet_beefy::Config for Test {
	type BeefyId = Public;
	type MaxAuthorities = ConstU32<2>;
	type MaxNominators = ();
	type MaxSetIdSessionEntries = ConstU64<2>;
	type OnNewValidatorSet = ();
	type AncestryHelper = crate::mock::MockAncestryHelper;
	type WeightInfo = ();
	type KeyOwnerProof = sp_session::MembershipProof;
	type EquivocationReportSystem = ();
}

#[test]
fn xmss_activation_follows_the_session_queue() {
	use frame_support::traits::BuildGenesisConfig;
	let mut ext = sp_io::TestExternalities::default();
	ext.register_extension(KeystoreExt::new(MemoryKeystore::new()));
	ext.execute_with(|| {
		let owner = 1u64;
		System::inc_providers(&owner);
		let window = VotingWindow { sets: 3, blocks: 4 };
		let generate = || {
			window.using(
				pallet_beefy::ValidatorSetId::<Test>::get(),
				System::block_number().try_into().expect("small test chain; qed"),
				&owner.encode(),
				|owner| SessionKeys::generate(owner, None),
			)
		};
		let old = generate().keys;
		pallet_session::GenesisConfig::<Test> {
			keys: vec![(owner, owner, old.clone())],
			..Default::default()
		}
		.build();
		let next = generate();
		let proof = next.proof.encode();
		assert_noop!(
			Session::set_keys(RuntimeOrigin::signed(2), next.keys.clone(), proof.clone()),
			pallet_session::Error::<Test>::InvalidProof
		);
		assert_ok!(Session::set_keys(RuntimeOrigin::signed(owner), next.keys.clone(), proof));
		let vote = |height: u32, set| {
			Commitment {
				payload: Payload::from_single_entry(MMR_ROOT_ID, vec![1; 32]),
				block_number: height,
				validator_set_id: set,
			}
			.encode()
		};
		for id in 1..=4 {
			System::set_block_number(id);
			Session::rotate_session();
			let active = Beefy::validator_set().expect("one validator; qed");
			assert_eq!(active.id(), id);
			let expected = if id == 1 { old.beefy } else { next.keys.beefy };
			assert_eq!(active.validators(), &[expected]);
			assert_eq!(Session::queued_keys(), vec![(owner, next.keys.clone())]);
			let msg = vote(id as u32, id);
			if id == 4 {
				assert!(expected.sign(&msg).is_none());
			} else {
				let signature = expected.sign(&msg).expect("active set within window; qed");
				assert!(expected.verify(&msg, &signature));
			}
		}
	});
}
