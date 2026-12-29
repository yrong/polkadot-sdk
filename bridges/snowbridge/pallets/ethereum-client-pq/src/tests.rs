// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2023 Snowfork <hello@snowfork.com>
//! Against real updates from the `small-core` devnet, made by the proof tool. The tool's own tests
//! cover every way to tamper with an update; these cover what the pallet adds.
use crate::{self as ethereum_client, pq, Error, Event, *};
use codec::{Decode, DecodeAll};
use frame_support::{assert_err, assert_noop, assert_ok, derive_impl, traits::ConstU32};
use snowbridge_beacon_primitives::{
	AncestryProof, BeaconHeader, ExecutionProof, VersionedExecutionPayloadHeader,
};
use snowbridge_verification_primitives::{Log, Proof, VerificationError, Verifier};
use sp_runtime::BuildStorage;

type Block = frame_system::mocking::MockBlock<Test>;
frame_support::construct_runtime!(
	pub enum Test { System: frame_system, Client: ethereum_client }
);
#[derive_impl(frame_system::config_preludes::TestDefaultConfig)]
impl frame_system::Config for Test {
	type Block = Block;
}
/// Two epochs of the minimal preset, so that some new headers are free and others are not.
const FREE: u32 = 16;
impl Config for Test {
	type FreeHeadersInterval = ConstU32<FREE>;
	type WeightInfo = ();
}

const DIR: &str = pq::FIXTURES;
fn read<X: DecodeAll>(name: &str) -> X {
	X::decode_all(&mut &std::fs::read(format!("{DIR}/{name}.scale")).unwrap()[..]).unwrap()
}
fn updates() -> Vec<pq::Update> {
	let mut names: Vec<_> = std::fs::read_dir(DIR)
		.unwrap()
		.filter_map(|e| Some(e.unwrap().file_name().to_str()?.strip_suffix(".scale")?.to_string()))
		.filter(|n| n.starts_with("update-"))
		.collect();
	names.sort();
	names.iter().map(|n| read(n)).collect()
}
fn ext() -> sp_io::TestExternalities {
	let mut ext: sp_io::TestExternalities =
		frame_system::GenesisConfig::<Test>::default().build_storage().unwrap().into();
	ext.execute_with(|| System::set_block_number(1));
	ext
}
fn bootstrapped(test: impl FnOnce()) {
	ext().execute_with(|| {
		assert_ok!(Client::force_checkpoint(
			RuntimeOrigin::root(),
			read("config"),
			Box::new(read("snapshot"))
		));
		test()
	})
}
fn submit(u: &pq::Update) -> DispatchResultWithPostInfo {
	Client::submit(RuntimeOrigin::signed(1), Box::new(u.clone()))
}
fn latest_slot() -> u64 {
	FinalizedBeaconState::<Test>::get(LatestFinalizedBlockRoot::<Test>::get())
		.unwrap()
		.slot
}
fn epoch() -> u64 {
	CurrentCore::<Test>::get().unwrap().epoch
}
fn finalized(u: &pq::Update) -> Option<u64> {
	u.finality.as_ref().map(|f| f.finalized_header.slot)
}
/// Applies updates until the next one would finalize a new header, and returns that one.
fn next_finalizing() -> pq::Update {
	for u in updates() {
		if finalized(&u).is_some_and(|s| s > latest_slot()) {
			return u;
		}
		assert_ok!(submit(&u));
	}
	panic!("fixture has no update with a new finalized header")
}

#[test]
fn follows_the_chain_for_free() {
	bootstrapped(|| {
		let (first_epoch, first_slot) = (epoch(), latest_slot());
		assert_eq!(InitialCheckpointRoot::<Test>::get(), LatestFinalizedBlockRoot::<Test>::get());
		let all = updates();
		for (i, u) in all.iter().enumerate() {
			let post = submit(u).unwrap();
			assert_eq!(post.pays_fee, Pays::No);
			assert_eq!(epoch(), first_epoch + i as u64 + 1);
			System::assert_has_event(Event::CoreUpdated { epoch: epoch() }.into());
			if let Some(slot) = finalized(u).filter(|s| *s > first_slot) {
				assert_eq!(latest_slot(), slot);
				let block_hash = LatestFinalizedBlockRoot::<Test>::get();
				System::assert_has_event(Event::BeaconHeaderImported { block_hash, slot }.into());
			}
		}
		assert!(latest_slot() >= first_slot + 2 * 8, "several headers were finalized");
	})
}

#[test]
fn finality_without_a_new_core_is_free_only_after_the_interval() {
	bootstrapped(|| {
		let mut u = next_finalizing();
		u.next_core = None;
		let (before, core) = (latest_slot(), CurrentCore::<Test>::get());
		let new = finalized(&u).unwrap();
		assert!(new < before + FREE as u64, "fixture finalizes one epoch at a time");
		assert_eq!(submit(&u).unwrap().pays_fee, Pays::Yes);
		assert_eq!((latest_slot(), CurrentCore::<Test>::get()), (new, core));

		// The same header again, or an older one, is of no use.
		assert_noop!(submit(&u), Error::<Test>::IrrelevantUpdate);
	});
	bootstrapped(|| {
		let mut u = next_finalizing();
		u.next_core = None;
		// Pretend the last finalized header is older, so that this one is far enough ahead.
		let new = finalized(&u).unwrap();
		FinalizedBeaconState::<Test>::mutate(LatestFinalizedBlockRoot::<Test>::get(), |s| {
			s.as_mut().unwrap().slot = new - FREE as u64
		});
		assert_eq!(submit(&u).unwrap().pays_fee, Pays::No);
	})
}

#[test]
fn a_new_core_is_enough() {
	bootstrapped(|| {
		let mut u = next_finalizing();
		let (slot, e) = (latest_slot(), epoch());
		u.finality = None;
		assert_eq!(submit(&u).unwrap().pays_fee, Pays::No);
		assert_eq!((latest_slot(), epoch()), (slot, e + 1));
	})
}

#[test]
fn stale_and_early_updates_change_nothing() {
	bootstrapped(|| {
		let all = updates();
		assert_noop!(submit(&all[1]), Error::<Test>::WrongVote);
		assert_ok!(submit(&all[0]));
		assert_noop!(submit(&all[0]), Error::<Test>::WrongVote);
		let mut empty = all[1].clone();
		(empty.finality, empty.next_core) = (None, None);
		assert_noop!(submit(&empty), Error::<Test>::IrrelevantUpdate);
	})
}

/// Someone sends the update first without its finality proof. The proof still gets in afterwards.
#[test]
fn stripped_finality_can_follow() {
	bootstrapped(|| {
		let full = next_finalizing();
		assert_ok!(submit(&pq::Update { finality: None, ..full.clone() }));
		let core = CurrentCore::<Test>::get();
		assert_noop!(submit(&full), Error::<Test>::WrongVote);

		let mut late = pq::Update { next_core: None, ..full };
		late.confirmation.votes.clear();
		assert_ok!(submit(&late));
		assert_eq!((Some(latest_slot()), CurrentCore::<Test>::get()), (finalized(&late), core));
		assert_noop!(submit(&late), Error::<Test>::IrrelevantUpdate);
	})
}

/// One case for each kind of proof, to check that `pq-light-client` is really consulted.
#[test]
fn tampered_updates_change_nothing() {
	bootstrapped(|| {
		let good = next_finalizing();
		let check = |change: &dyn Fn(&mut pq::Update), error: Error<Test>| {
			let mut u = good.clone();
			change(&mut u);
			// Failing updates pay.
			assert_eq!(submit(&u).unwrap_err().post_info.pays_fee, Pays::Yes);
			assert_noop!(submit(&u), error);
		};
		check(&|u| u.confirmation.votes[0].signatures[0].0[99] ^= 1, Error::InvalidSignature);
		check(
			&|u| u.finality.as_mut().unwrap().finality_branch[0].0[0] ^= 1,
			Error::InvalidFinalityProof,
		);
		check(&|u| u.next_core.as_mut().unwrap().proof[0].0[0] ^= 1, Error::InvalidCoreProof);
		assert_ok!(submit(&good));
	})
}

#[test]
fn a_gap_that_leaves_blocks_unprovable_is_refused() {
	bootstrapped(|| {
		let u = next_finalizing();
		ChainConfig::<Test>::mutate(|c| c.as_mut().unwrap().slots_per_historical_root = 4);
		assert_noop!(submit(&u), Error::<Test>::InvalidFinalizedHeaderGap);
	})
}

#[test]
fn checkpoint_rules() {
	ext().execute_with(|| {
		let (config, snapshot): (pq::Config, pq::CoreSnapshot) = (read("config"), read("snapshot"));
		let force = |origin, c: &pq::Config, s: &pq::CoreSnapshot| {
			Client::force_checkpoint(origin, c.clone(), Box::new(s.clone()))
		};
		assert_noop!(submit(&updates()[0]), Error::<Test>::NotBootstrapped);
		assert_noop!(force(RuntimeOrigin::signed(1), &config, &snapshot), DispatchError::BadOrigin);
		for change in [
			(|c| c.slots_per_epoch = 0) as fn(&mut pq::Config),
			|c| c.max_committees_per_slot = 0,
			|c| c.target_committee_size = 0,
			|c| c.epochs_per_historical_vector = 63,
			|c| c.slots_per_historical_root = 0,
			|c| c.threshold = (0, 3),
			|c| c.threshold = (4, 3),
		] {
			let mut c = config.clone();
			change(&mut c);
			assert_noop!(
				force(RuntimeOrigin::root(), &c, &snapshot),
				Error::<Test>::InvalidChainConfig
			);
		}
		let mut s = snapshot.clone();
		s.set.members[0].effective_balance += 1;
		assert_noop!(force(RuntimeOrigin::root(), &config, &s), Error::<Test>::InvalidCoreProof);

		// A reset takes the client back to the checkpoint.
		assert_ok!(force(RuntimeOrigin::root(), &config, &snapshot));
		let e = epoch();
		assert_ok!(submit(&updates()[0]));
		assert_ok!(force(RuntimeOrigin::root(), &config, &snapshot));
		assert_eq!((epoch(), latest_slot()), (e, snapshot.header.slot));
	})
}

#[test]
fn halting_stops_updates_and_messages() {
	bootstrapped(|| {
		let halt = |origin| Client::set_operating_mode(origin, BasicOperatingMode::Halted);
		assert_noop!(halt(RuntimeOrigin::signed(1)), DispatchError::BadOrigin);
		assert_ok!(halt(RuntimeOrigin::root()));
		assert_noop!(submit(&updates()[0]), Error::<Test>::Halted);
		let proof = Proof { receipt_proof: vec![], execution_proof: messages().remove(0) };
		let log = Log { address: Default::default(), topics: vec![], data: vec![], tx_index: 0 };
		assert_eq!(Client::verify(&log, &proof), Err(VerificationError::Halted));
		assert_ok!(Client::set_operating_mode(RuntimeOrigin::root(), BasicOperatingMode::Normal));
		assert_ok!(submit(&updates()[0]));
	})
}

/// Execution headers from the devnet's geth, with proofs into finalized blocks and their parents.
fn messages() -> Vec<ExecutionProof> {
	#[derive(Decode)]
	struct MessageProof {
		header: pq::Header,
		ancestry: Option<(Vec<pq::H>, pq::H)>,
		rlp: Vec<u8>,
		branch: Vec<pq::H>,
	}
	let list = |b: Vec<pq::H>| b.into_iter().map(|h| H256(h.0)).collect::<Vec<_>>();
	read::<Vec<MessageProof>>("message-proofs")
		.into_iter()
		.map(|m| ExecutionProof {
			header: BeaconHeader {
				slot: m.header.slot,
				proposer_index: m.header.proposer_index,
				parent_root: H256(m.header.parent_root.0),
				state_root: H256(m.header.state_root.0),
				body_root: H256(m.header.body_root.0),
			},
			ancestry_proof: m.ancestry.map(|(b, root)| AncestryProof {
				header_branch: list(b),
				finalized_block_root: H256(root.0),
			}),
			execution_header: VersionedExecutionPayloadHeader::Gloas(m.rlp.try_into().unwrap()),
			execution_branch: list(m.branch),
		})
		.collect()
}

#[test]
fn message_proofs() {
	bootstrapped(|| {
		let all = messages();
		assert!(all.iter().any(|p| p.ancestry_proof.is_some()));
		assert!(all.iter().any(|p| p.ancestry_proof.is_none()));
		assert_err!(
			Client::verify_execution_proof(&all[0]),
			Error::<Test>::ExpectedFinalizedHeaderNotStored
		);
		updates().iter().for_each(|u| assert!(submit(u).is_ok()));
		let mut receipts_roots = vec![];
		for p in &all {
			receipts_roots.push(Client::verify_execution_proof(p).unwrap());

			let mut bad = p.clone();
			bad.execution_branch[0].0[0] ^= 1;
			assert_err!(
				Client::verify_execution_proof(&bad),
				Error::<Test>::InvalidExecutionHeaderProof
			);

			let mut bad = p.clone();
			bad.header.body_root.0[0] ^= 1;
			assert!(Client::verify_execution_proof(&bad).is_err());

			if let Some(a) = &p.ancestry_proof {
				let mut bad = p.clone();
				bad.ancestry_proof.as_mut().unwrap().header_branch[0].0[0] ^= 1;
				assert_err!(
					Client::verify_execution_proof(&bad),
					Error::<Test>::InvalidAncestryMerkleProof
				);

				// A block that isn't older than the finalized one it claims to be an ancestor of.
				let mut bad = p.clone();
				bad.header.slot =
					FinalizedBeaconState::<Test>::get(a.finalized_block_root).unwrap().slot;
				assert_err!(
					Client::verify_execution_proof(&bad),
					Error::<Test>::HeaderNotFinalized
				);
			}
		}
		let expected: Vec<H256> = serde_json::from_slice::<Vec<String>>(
			&std::fs::read(format!("{DIR}/receipts-roots.json")).unwrap(),
		)
		.unwrap()
		.iter()
		.map(|r| H256::from_slice(&hex::decode(&r[2..]).unwrap()))
		.collect();
		assert_eq!(receipts_roots, expected, "as geth reports them");
	})
}
