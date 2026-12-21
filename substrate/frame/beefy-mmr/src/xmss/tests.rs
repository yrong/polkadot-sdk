// SPDX-License-Identifier: Apache-2.0

use super::*;
use crate::{
	mock::{
		new_test_ext_raw_authorities, Beefy, BeefyMmr, Mmr, RuntimeOrigin, Session, System, Test,
	},
	Error,
};
use frame_support::{
	assert_noop, assert_ok,
	traits::{OnInitialize, OneSessionHandler},
};
use sp_consensus_beefy::KEY_TYPE;
use sp_keystore::{testing::MemoryKeystore, KeystoreExt, KeystorePtr};
use sp_runtime::traits::Header;

fn schedule(earliest_activation: u64, sunset: u64) -> Schedule {
	Schedule { earliest_activation, sunset }
}

fn migration() -> Migration {
	Migration::new(H256::repeat_byte(7), BeefyMmr::xmss_migration_state().unwrap())
}

#[test]
fn governance_can_only_move_future_boundaries() {
	crate::mock::new_test_ext(vec![1, 2, 3, 4]).execute_with(|| {
		let set =
			|start, end| BeefyMmr::set_xmss_schedule(RuntimeOrigin::root(), schedule(start, end));
		assert!(BeefyMmr::xmss_migration_state().is_none());
		assert_noop!(
			BeefyMmr::set_xmss_schedule(RuntimeOrigin::signed(1), schedule(1, 3)),
			sp_runtime::DispatchError::BadOrigin
		);
		assert_noop!(set(0, 3), Error::<Test>::BoundaryReached);
		assert_noop!(set(2, 2), Error::<Test>::InvalidSchedule);
		assert_ok!(set(2, 4));
		assert_noop!(set(0, 4), Error::<Test>::BoundaryReached);
		assert_ok!(set(1, 3));
		System::initialize(&1, &H256::default(), &Digest::default());
		Session::on_initialize(1);
		assert_noop!(set(2, 4), Error::<Test>::BoundaryReached);
		assert_ok!(set(1, 2));
		assert_eq!(BeefyMmr::xmss_migration_state().unwrap().schedule, schedule(1, 2));
		System::initialize(&2, &H256::default(), &Digest::default());
		Session::on_initialize(2);
		assert_noop!(set(1, 3), Error::<Test>::BoundaryReached);
		assert_ok!(set(1, 2));
	});
}

fn register(
	policy: &Migration,
	store: &KeystorePtr,
	account: u64,
	mut id: AuthorityId,
	set: u64,
	end: u32,
) -> Authority {
	let keys = store.beefy_xmss().unwrap();
	let range = 1..=end;
	let public = Public(keys.generate(set, range.clone()).unwrap());
	let owner = account.encode();
	let proof = id.generate_proof_of_possession(&owner).unwrap();
	let pop =
		XmssSignature(keys.prove_ownership(&public.0, &policy.ownership_message(&owner)).unwrap());
	assert!(policy.register(&owner, id.clone(), public, 2..=4, &proof, &pop).is_none());
	policy.register(&owner, id, public, range, &proof, &pop).unwrap()
}

#[test]
fn bootstrap_then_rotate_with_xmss() {
	let store: KeystorePtr = MemoryKeystore::new().into();
	let validators: Vec<_> = (1..=4)
		.map(|i| (i, AuthorityId::from(store.ecdsa_generate_new(KEY_TYPE, None).unwrap())))
		.collect();
	let mut ext = new_test_ext_raw_authorities(validators.clone());
	ext.register_extension(KeystoreExt::from(store.clone()));
	let mut policy = ext.execute_with(|| {
		assert_ok!(BeefyMmr::set_xmss_schedule(RuntimeOrigin::root(), schedule(1, 2)));
		migration()
	});
	let (first, second, third) = ext.execute_with(|| {
		let members = |range: std::ops::Range<usize>, set| {
			validators[range]
				.iter()
				.map(|(account, key)| register(&policy, &store, *account, key.clone(), set, 4))
				.collect::<Vec<_>>()
		};
		(members(0..2, 1), members(2..4, 2), members(2..4, 3))
	});
	let mut trust =
		Trust::Ecdsa(ValidatorSet::new(first.iter().map(|m| m.ecdsa.clone()), 1).unwrap());
	let initial = trust.clone();
	let mut parent = H256::default();
	let queued_ids: Vec<_> = validators[2..].iter().map(|(_, key)| key.clone()).collect();
	for (set, current, queued) in [(1, &first, &second), (2, &second, &third)] {
		let height = set as u32;
		let proof = ext.execute_with(|| {
			System::initialize(&set, &parent, &Default::default());
			let prepare = |a, b| BeefyMmr::prepare_xmss_rotation(a, &queued_ids, b);
			if set == 1 {
				assert!(matches!(prepare(&current[..1], queued), Ok(None)));
				assert!(matches!(prepare(current, &queued[..1]), Ok(None)));
				let reversed = [queued[1].clone(), queued[0].clone()];
				assert!(matches!(
					BeefyMmr::prepare_xmss_rotation(current, &queued_ids, &reversed),
					Ok(None)
				));
			} else {
				assert!(matches!(prepare(current, &queued[..1]), Err(AdmissionError::Incomplete)));
				assert!(matches!(prepare(&third, queued), Err(AdmissionError::WrongKeys)));
				assert_eq!(Beefy::validator_set().unwrap().id(), 1);
			}
			let rotation = prepare(current, queued).unwrap().unwrap();
			Session::on_initialize(set);
			assert_eq!(Beefy::validator_set().unwrap().id(), set);
			assert!(BeefyMmr::record_xmss_root(rotation).is_some());
			assert_eq!(FirstXmssSet::<Test>::get(), Some(1));
			if set == 1 {
				policy = migration();
			}
			Mmr::on_initialize(set);
			let header = System::finalize();
			parent = header.hash();
			let digest = header.digest().clone();
			let vote = policy.commitment(height, set, &digest, &digest).unwrap();
			let mut wrong = vote.clone();
			wrong.payload = payload(Mmr::mmr_root(), Some(H256::zero()));
			assert!(policy.sign(store.clone(), &current[0], &wrong, &digest, &digest).is_none());
			assert!(policy.commitment(height, set, &digest, &Digest::default()).is_none());
			let mut duplicate = digest.clone();
			duplicate.logs.extend(digest.logs.clone());
			assert!(policy.commitment(height, set, &digest, &duplicate).is_none());
			assert!(policy
				.sign(
					store.clone(),
					&current[0],
					&Commitment { block_number: 5, ..vote.clone() },
					&digest,
					&digest
				)
				.is_none());
			let signatures = current
				.iter()
				.map(|m| {
					let sig = policy.sign(store.clone(), m, &vote, &digest, &digest).unwrap();
					assert!(policy.verify_vote(m, &vote, &sig));
					assert!(!policy.verify_vote(m, &wrong, &sig));
					Some(sig)
				})
				.collect();
			SignedCommitment { commitment: vote, signatures }
		});
		let bytes = FinalityProof::V2(proof).encode();
		let FinalityProof::V2(proof) = FinalityProof::decode_all(&mut &bytes[..]).unwrap() else {
			panic!()
		};
		ext.persist_offchain_overlay();
		let (leaves, branch) = ext.execute_with(|| Mmr::generate_proof(vec![set], None).unwrap());
		let leaf = leaves[0].clone();
		let keys: Vec<_> = current.iter().map(|m| m.xmss.as_ref().unwrap().0).collect();
		let mut corrupt = proof.clone();
		match corrupt.signatures[0].as_mut().unwrap() {
			Signature::Dual(_, x) | Signature::Xmss(x) => x.0[0] ^= 1,
			_ => panic!(),
		}
		assert!(!policy.verify_vote(
			&current[0],
			&proof.commitment,
			corrupt.signatures[0].as_ref().unwrap()
		));
		if set == 2 {
			assert!(trust
				.advance(&policy, false, &corrupt, &keys, leaf.clone(), branch.clone())
				.is_none());
		}
		let mut incomplete = proof.clone();
		incomplete.signatures[0] = None;
		let previous = trust.clone();
		assert!(trust
			.advance(&policy, false, &incomplete, &keys, leaf.clone(), branch.clone())
			.is_none());
		let mut bad = leaf.clone();
		bad.leaf_extra[0] ^= 1;
		assert!(trust.advance(&policy, false, &proof, &keys, bad, branch.clone()).is_none());
		if set == 2 {
			assert!(trust
				.advance(&policy, false, &proof, &[keys[1], keys[0]], leaf.clone(), branch.clone())
				.is_none());
		}
		assert_eq!(trust, previous);
		trust
			.advance(&policy, set == 2, &proof, &keys, leaf.clone(), branch.clone())
			.unwrap();
		assert_eq!(
			trust,
			Trust::Xmss(BeefyAuthoritySet {
				id: set + 1,
				len: 2,
				keyset_commitment: xmss_root(queued.iter().map(|m| m.xmss.as_ref().unwrap().0))
			})
		);
		if set == 1 {
			let Signature::Dual(e, x) = proof.signatures[0].clone().unwrap() else { panic!() };
			let (e, x) = (Signature::Ecdsa(e), Signature::Xmss(x));
			let vote = &proof.commitment;
			for half in [&e, &x] {
				assert!(!policy.verify_vote(&first[0], vote, half));
				assert!(policy.verify_evidence(&first[0], vote, half, false));
			}
			let other = Migration::new(H256::zero(), policy.state);
			assert!(!other.verify_evidence(&first[0], vote, &x, false));
			assert!(!policy.verify_evidence(&first[0], vote, &e, true));
			assert!(policy.verify_evidence(&first[0], vote, &x, true));
			assert!(initial.clone().advance(&policy, true, &proof, &keys, leaf, branch).is_none());
		}
	}
}

#[test]
fn delayed_root_report_uses_the_signing_set_and_one_offence_identity() {
	let store: KeystorePtr = MemoryKeystore::new().into();
	let id = AuthorityId::from(store.ecdsa_generate_new(KEY_TYPE, None).unwrap());
	let mut ext = sp_io::TestExternalities::default();
	ext.register_extension(KeystoreExt::from(store.clone()));
	ext.execute_with(|| {
		assert_ok!(BeefyMmr::set_xmss_schedule(RuntimeOrigin::root(), schedule(1, 2)));
		FirstXmssSet::<Test>::put(1);
		let policy = migration();
		let member = register(&policy, &store, 1, id.clone(), 1, 4);
		let members = ValidatorSet::new(vec![member.clone()], 1).unwrap();
		let mmr = H256::repeat_byte(3);
		let wrong = H256::repeat_byte(4);
		let digest = Digest {
			logs: vec![
				DigestItem::Consensus(
					BEEFY_ENGINE_ID,
					ConsensusLog::<AuthorityId>::MmrRoot(mmr).encode(),
				),
				DigestItem::Consensus(
					BEEFY_ENGINE_ID,
					ConsensusLog::<AuthorityId>::NextXmssRoot(1, wrong).encode(),
				),
			],
		};
		let old = policy.commitment(1, 0, &digest, &Digest::default()).unwrap();
		let legacy =
			policy.sign(store.clone(), &member, &old, &digest, &Digest::default()).unwrap();
		assert!(policy.verify_vote(&member, &old, &legacy));
		assert!(policy.verify_evidence(&member, &old, &legacy, false));
		let Signature::Ecdsa(sig) = legacy.clone() else { panic!() };
		let old_bytes = sp_consensus_beefy::VersionedFinalityProof::V1(SignedCommitment {
			commitment: old.clone(),
			signatures: vec![Some(sig)],
		})
		.encode();
		assert!(matches!(FinalityProof::decode_all(&mut &old_bytes[..]), Ok(FinalityProof::V1(_))));

		// The signer saw a different queued root. Only the runtime history is canonical.
		let vote = policy.commitment(2, 1, &digest, &digest).unwrap();
		let Signature::Dual(e, x) = policy.sign(store, &member, &vote, &digest, &digest).unwrap()
		else {
			panic!()
		};
		let (e, x) = (Signature::Ecdsa(e), Signature::Xmss(x));
		NextXmssRootBySet::<Test>::insert(1, H256::repeat_byte(5));
		NextXmssRootBySet::<Test>::insert(2, wrong);
		pallet_beefy::ValidatorSetId::<Test>::put(2);
		let report =
			|p: &Migration, s: &Signature| BeefyMmr::xmss_root_offence(p, &members, 0, &vote, s);
		let offence = report(&policy, &e).unwrap();
		assert_eq!(offence, (1, 2, id));
		assert_eq!(report(&policy, &x), Some(offence.clone()));
		assert!(report(&policy, &legacy).is_none());
		assert_noop!(
			BeefyMmr::disable_ecdsa_evidence(RuntimeOrigin::signed(1)),
			sp_runtime::DispatchError::BadOrigin
		);
		assert_ok!(BeefyMmr::disable_ecdsa_evidence(RuntimeOrigin::root()));
		assert!(!policy.verify_evidence(&member, &old, &legacy, true));
		assert!(report(&policy, &e).is_none());
		assert_eq!(report(&policy, &x), Some(offence));
		NextXmssRootBySet::<Test>::insert(1, wrong);
		assert!(report(&policy, &x).is_none());
		NextXmssRootBySet::<Test>::remove(1);
		assert!(report(&policy, &x).is_none());
	});
}

#[test]
fn incomplete_activation_defers_and_an_expired_member_costs_one_vote() {
	let store: KeystorePtr = MemoryKeystore::new().into();
	let validators: Vec<_> = (1..=4)
		.map(|i| (i, AuthorityId::from(store.ecdsa_generate_new(KEY_TYPE, None).unwrap())))
		.collect();
	let ids: Vec<_> = validators.iter().map(|(_, id)| id.clone()).collect();
	let mut ext = new_test_ext_raw_authorities(validators.clone());
	ext.register_extension(KeystoreExt::from(store.clone()));
	let proof = ext.execute_with(|| {
		assert_ok!(BeefyMmr::set_xmss_schedule(RuntimeOrigin::root(), schedule(1, 3)));
		let registered = |set| {
			validators
				.iter()
				.map(|(i, id)| {
					register(
						&migration(),
						&store,
						*i,
						id.clone(),
						set,
						if set == 2 && *i == 1 { 2 } else { 6 },
					)
				})
				.collect::<Vec<_>>()
		};
		let current = registered(2);
		let queued = registered(3);
		let members = || validators.iter().map(|(account, id)| (account, id.clone()));
		System::initialize(&1, &H256::default(), &Digest::default());
		let legacy = Authority::legacy(ids[0].clone());
		let incomplete = [legacy.clone(), current[1].clone()];
		assert!(matches!(BeefyMmr::prepare_xmss_rotation(&incomplete, &ids, &current), Ok(None)));
		Beefy::on_new_session(true, members().take(2), members().take(4));
		Mmr::on_initialize(1);
		let first = System::finalize();
		let before = migration();
		let old = before.commitment(1, 1, first.digest(), first.digest()).unwrap();
		let sig = before
			.sign(store.clone(), &legacy, &old, first.digest(), first.digest())
			.unwrap();
		assert!(matches!(sig, Signature::Ecdsa(_)));
		assert!(before.verify_vote(&legacy, &old, &sig));

		System::initialize(&2, &first.hash(), &Digest::default());
		let admission = BeefyMmr::prepare_xmss_rotation(&current, &ids, &queued).unwrap().unwrap();
		Beefy::on_new_session(true, members(), members());
		BeefyMmr::record_xmss_root(admission).unwrap();
		Mmr::on_initialize(2);
		let second = System::finalize();
		assert_ok!(BeefyMmr::set_xmss_schedule(RuntimeOrigin::root(), schedule(1, 4)));
		let active = migration();
		assert_eq!(active.state.first_xmss_set, Some(2));
		assert_eq!(active.state.schedule.sunset, 4);
		assert!(active.verify_vote(&legacy, &old, &sig));
		assert!(active.verify_evidence(&legacy, &old, &sig, false));
		assert!(active.commitment(2, 2, second.digest(), &Digest::default()).is_none());
		System::initialize(&3, &second.hash(), &Digest::default());
		Mmr::on_initialize(3);
		let third = System::finalize();
		let vote = active.commitment(3, 2, third.digest(), second.digest()).unwrap();
		let signatures: Vec<_> = current
			.iter()
			.map(|m| active.sign(store.clone(), m, &vote, third.digest(), second.digest()))
			.collect();
		assert!(signatures[0].is_none());
		for (member, sig) in current.iter().zip(&signatures).skip(1) {
			assert!(active.verify_vote(member, &vote, sig.as_ref().unwrap()));
		}
		SignedCommitment { commitment: vote, signatures }
	});
	ext.persist_offchain_overlay();
	ext.execute_with(|| {
		let (leaves, branch) = Mmr::generate_proof(vec![3], None).unwrap();
		let mut trust = Trust::Ecdsa(ValidatorSet::new(ids, 2).unwrap());
		let mut two = proof.clone();
		two.signatures[1] = None;
		assert!(trust
			.advance(&migration(), false, &two, &[], leaves[0].clone(), branch.clone())
			.is_none());
		assert!(trust
			.advance(&migration(), false, &proof, &[], leaves[0].clone(), branch)
			.is_some());
	});
}

#[test]
fn missed_activation_stops_new_votes_at_sunset_but_preserves_earlier_votes() {
	let store: KeystorePtr = MemoryKeystore::new().into();
	let id = AuthorityId::from(store.ecdsa_generate_new(KEY_TYPE, None).unwrap());
	let member = Authority::legacy(id);
	crate::mock::new_test_ext(vec![1, 2, 3, 4]).execute_with(|| {
		assert_ok!(BeefyMmr::set_xmss_schedule(RuntimeOrigin::root(), schedule(1, 4)));
		let extended = migration();
		assert_ok!(BeefyMmr::set_xmss_schedule(RuntimeOrigin::root(), schedule(1, 2)));
		let policy = migration();
		let prepare = || BeefyMmr::prepare_xmss_rotation(&[], &[], &[]);
		assert!(matches!(prepare(), Ok(None)));
		System::initialize(&1, &H256::default(), &Digest::default());
		Session::on_initialize(1);
		Mmr::on_initialize(1);
		let digest = System::digest();
		assert!(matches!(prepare(), Err(AdmissionError::ActivationMissed)));
		assert!(!FirstXmssSet::<Test>::exists());
		System::initialize(&2, &H256::default(), &Digest::default());
		Session::on_initialize(2);
		assert_noop!(
			BeefyMmr::set_xmss_schedule(RuntimeOrigin::root(), schedule(1, 4)),
			Error::<Test>::BoundaryReached
		);
		assert!(matches!(prepare(), Err(AdmissionError::ActivationMissed)));
		assert!(policy.commitment(2, 2, &digest, &digest).is_none());
		let old = policy.commitment(1, 1, &digest, &digest).unwrap();
		let sig = policy.sign(store.clone(), &member, &old, &digest, &digest).unwrap();
		assert!(policy.verify_vote(&member, &old, &sig));
		assert!(policy.verify_evidence(&member, &old, &sig, false));

		// Votes signed under a stale schedule must respect the new sunset.
		for set in [2, 3] {
			let vote = extended.commitment(set as u32, set, &digest, &digest).unwrap();
			let sig = extended.sign(store.clone(), &member, &vote, &digest, &digest).unwrap();
			assert!(policy.sign(store.clone(), &member, &vote, &digest, &digest).is_none());
			assert!(!policy.verify_vote(&member, &vote, &sig));
			assert!(!policy.verify_evidence(&member, &vote, &sig, false));
		}
	});
}
