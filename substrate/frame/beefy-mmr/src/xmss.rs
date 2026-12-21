// SPDX-License-Identifier: Apache-2.0

//! Reference implementation of the BEEFY dual-signing transition.
//! Read the signing policy at the vote's target block or one of its descendants.
//! The payload ID and domain strings are provisional.

use super::{Config, EcdsaEvidenceDisabled, FirstXmssSet, NextXmssRootBySet, XmssSchedule};
use alloc::{collections::BTreeSet, vec};
use codec::{Decode, DecodeAll, Encode};
use core::ops::RangeInclusive;
use frame_support::traits::Get;
use pallet_mmr::{primitives::DataOrHash, LeafProof};
use sp_consensus_beefy::{
	ecdsa_crypto::{AuthorityId, AuthoritySignature},
	known_payloads::MMR_ROOT_ID,
	mmr::{BeefyAuthoritySet, MmrLeaf},
	xmss_crypto::{Public, Signature as XmssSignature},
	BeefyAuthorityId, Commitment, ConsensusLog, Payload, SignedCommitment, ValidatorSet,
	BEEFY_ENGINE_ID,
};
use sp_core::H256;
use sp_runtime::{traits::Keccak256, Digest, DigestItem, RuntimeAppPublic};

const XMSS_ROOT_ID: [u8; 2] = *b"xm";

/// Authority keys registered for a voting window of absolute relay-chain heights.
#[derive(Clone)]
pub struct Authority {
	ecdsa: AuthorityId,
	xmss: Option<(Public, RangeInclusive<u32>)>,
}

impl Authority {
	/// An existing session member can still vote while activation is pending.
	pub fn legacy(ecdsa: AuthorityId) -> Self {
		Self { ecdsa, xmss: None }
	}

	fn key_at(&self, height: u32) -> Option<Public> {
		let (key, range) = self.xmss.as_ref()?;
		range.contains(&height).then_some(*key)
	}
}

/// Each variant represents the signatures supplied for a single authority index.
#[derive(Clone, Debug, Encode, Decode)]
pub enum Signature {
	/// Legacy vote or ECDSA evidence.
	Ecdsa(AuthoritySignature),
	/// Both signatures cover the same commitment.
	Dual(AuthoritySignature, XmssSignature),
	/// XMSS-only vote or evidence.
	Xmss(XmssSignature),
}

/// Reference wire format. Legacy justifications keep their existing SCALE encoding.
#[derive(Debug, Encode, Decode)]
pub enum FinalityProof {
	/// Historical ECDSA commitment.
	#[codec(index = 1)]
	V1(SignedCommitment<u32, AuthoritySignature>),
	/// The signature variant is explicit for each signing position.
	#[codec(index = 2)]
	V2(SignedCommitment<u32, Signature>),
}

pub use sp_consensus_beefy::xmss_crypto::{MigrationState, Schedule};

/// Signing policy for one relay chain.
pub struct Migration {
	genesis: H256,
	state: MigrationState,
}

fn xmss_root(keys: impl Iterator<Item = Public>) -> H256 {
	binary_merkle_tree::merkle_root::<Keccak256, _>(keys.map(|k| k.0))
}

fn payload(mmr: H256, next: Option<H256>) -> Payload {
	let p = Payload::from_single_entry(MMR_ROOT_ID, mmr.encode());
	match next {
		Some(root) => p.push_raw(XMSS_ROOT_ID, root.encode()),
		None => p,
	}
}

fn roots(vote: &Commitment<u32>) -> Option<(H256, H256)> {
	let mmr = vote.payload.get_decoded(&MMR_ROOT_ID)?;
	let next = vote.payload.get_decoded(&XMSS_ROOT_ID)?;
	(vote.payload == payload(mmr, Some(next))).then_some((mmr, next))
}

fn digest_root(
	digest: &Digest,
	select: impl Fn(ConsensusLog<AuthorityId>) -> Option<H256>,
) -> Option<H256> {
	let mut roots = digest.logs.iter().filter_map(|log| {
		let (engine, mut bytes) = log.as_consensus()?;
		if engine != BEEFY_ENGINE_ID {
			return None;
		}
		select(ConsensusLog::decode_all(&mut bytes).ok()?)
	});
	let root = roots.next()?;
	roots.next().is_none().then_some(root)
}

impl Migration {
	/// Bind the runtime's migration snapshot to the relay chain's genesis hash.
	pub fn new(genesis: H256, state: MigrationState) -> Self {
		Self { genesis, state }
	}

	fn active(&self, set: u64) -> bool {
		self.state.first_xmss_set.is_some_and(|first| set >= first)
	}

	fn message(&self, domain: &[u8], data: &[u8], tag: &[u8; 8]) -> [u8; 40] {
		let mut message = [0; 40];
		message[..32].copy_from_slice(&sp_io::hashing::keccak_256(
			&[domain, self.genesis.as_bytes(), data].concat(),
		));
		message[32..].copy_from_slice(tag);
		message
	}

	fn vote_message(&self, vote: &Commitment<u32>) -> [u8; 40] {
		self.message(b"BEEFY/vote/1", &vote.encode(), b"BEEFYVT1")
	}

	/// Keystore input for the reserved ownership leaf. The owner is SCALE encoded.
	pub fn ownership_message(&self, owner: &[u8]) -> [u8; 40] {
		self.message(b"BEEFY/pop/1", owner, b"BEEFYPOP")
	}

	/// The registrar authenticates the range end separately. Only the reserved leaf
	/// and the encoded owner are checked by the ownership proof.
	pub fn register(
		&self,
		owner: &[u8],
		ecdsa: AuthorityId,
		xmss: Public,
		heights: RangeInclusive<u32>,
		ecdsa_proof: &<AuthorityId as RuntimeAppPublic>::ProofOfPossession,
		xmss_proof: &XmssSignature,
	) -> Option<Authority> {
		let leaf = heights.start().checked_sub(1)?;
		(!owner.is_empty() &&
			!heights.is_empty() &&
			ecdsa.verify_proof_of_possession(owner, ecdsa_proof) &&
			xmss.verify_at(leaf, &self.ownership_message(owner), xmss_proof))
		.then_some(Authority { ecdsa, xmss: Some((xmss, heights)) })
	}

	/// Construct a vote from the target header and the first finalized header of its set.
	pub fn commitment(
		&self,
		height: u32,
		set: u64,
		target: &Digest,
		first: &Digest,
	) -> Option<Commitment<u32>> {
		let mmr = digest_root(target, |log| match log {
			ConsensusLog::MmrRoot(root) => Some(root),
			_ => None,
		})?;
		let next = if self.active(set) {
			Some(digest_root(first, |log| match log {
				ConsensusLog::NextXmssRoot(id, root) if id == set => Some(root),
				_ => None,
			})?)
		} else if set < self.state.schedule.sunset {
			None
		} else {
			return None;
		};
		Some(Commitment {
			payload: payload(mmr, next),
			block_number: height,
			validator_set_id: set,
		})
	}

	/// Sign only the commitment reconstructed from finalized data.
	#[cfg(feature = "std")]
	pub fn sign(
		&self,
		store: sp_keystore::KeystorePtr,
		authority: &Authority,
		vote: &Commitment<u32>,
		target: &Digest,
		first: &Digest,
	) -> Option<Signature> {
		let set = vote.validator_set_id;
		let height = vote.block_number;
		if self.commitment(height, set, target, first)? != *vote {
			return None;
		}
		let ecdsa = || {
			let encoded = vote.encode();
			let raw = authority.ecdsa.try_sign_with_store(store.clone(), &encoded).ok()??;
			AuthoritySignature::decode_all(&mut raw.as_ref()).ok()
		};
		if !self.active(set) {
			return Some(Signature::Ecdsa(ecdsa()?));
		}
		let key = authority.key_at(height)?;
		let raw =
			store.beefy_xmss()?.sign(&key.0, set, height, &self.vote_message(vote)).ok()??;
		let xmss = XmssSignature::decode_all(&mut &raw[..]).ok()?;
		Some(if set < self.state.schedule.sunset {
			Signature::Dual(ecdsa()?, xmss)
		} else {
			Signature::Xmss(xmss)
		})
	}

	/// Check the vote against the local canonical commitment and its registered member.
	pub fn verify_vote(
		&self,
		member: &Authority,
		expected: &Commitment<u32>,
		sig: &Signature,
	) -> bool {
		let set = expected.validator_set_id;
		let ecdsa = |s| BeefyAuthorityId::verify(&member.ecdsa, s, &expected.encode());
		let xmss = |s| {
			roots(expected).is_some() &&
				member.key_at(expected.block_number).is_some_and(|key| {
					key.verify_at(expected.block_number, &self.vote_message(expected), s)
				})
		};
		match sig {
			Signature::Ecdsa(s) => {
				let Some(mmr) = expected.payload.get_decoded(&MMR_ROOT_ID) else { return false };
				!self.active(set) &&
					set < self.state.schedule.sunset &&
					expected.payload == payload(mmr, None) &&
					ecdsa(s)
			},
			Signature::Dual(e, x) => {
				self.active(set) && set < self.state.schedule.sunset && ecdsa(e) && xmss(x)
			},
			Signature::Xmss(x) => self.active(set) && set >= self.state.schedule.sunset && xmss(x),
		}
	}

	/// Verify attribution after historical membership has been established by the caller.
	/// A report may carry either half of a transition vote.
	pub fn verify_evidence(
		&self,
		member: &Authority,
		vote: &Commitment<u32>,
		sig: &Signature,
		ecdsa_disabled: bool,
	) -> bool {
		let set = vote.validator_set_id;
		let ecdsa = |s| {
			!ecdsa_disabled &&
				set < self.state.schedule.sunset &&
				BeefyAuthorityId::verify(&member.ecdsa, s, &vote.encode())
		};
		let xmss = |s| {
			self.active(set) &&
				member.key_at(vote.block_number).is_some_and(|key| {
					key.verify_at(vote.block_number, &self.vote_message(vote), s)
				})
		};
		match sig {
			Signature::Ecdsa(s) => ecdsa(s),
			Signature::Xmss(s) => xmss(s),
			Signature::Dual(e, x) => ecdsa(e) || xmss(x),
		}
	}
}

fn registered_root(ids: &[AuthorityId], members: &[Authority]) -> Option<H256> {
	if ids.is_empty() || ids.len() != members.len() {
		return None;
	}
	let mut ecdsa = BTreeSet::new();
	let mut xmss = BTreeSet::new();
	let mut keys = alloc::vec::Vec::with_capacity(ids.len());
	for (id, member) in ids.iter().zip(members) {
		let (key, _) = member.xmss.as_ref()?;
		if id != &member.ecdsa || !ecdsa.insert(id) || !xmss.insert(*key) {
			return None;
		}
		keys.push(*key);
	}
	Some(xmss_root(keys.into_iter()))
}

/// Preflight failures must be handled before the session queue is committed.
#[derive(Debug, PartialEq, Eq)]
pub enum AdmissionError {
	/// Election and session queuing must exclude unpaired candidates or BEEFY stalls.
	Incomplete,
	/// The preceding set did not authenticate the incoming keys.
	WrongKeys,
	/// A reached sunset cannot be postponed. Recovery requires a runtime upgrade.
	ActivationMissed,
	/// No successor set ID can be represented.
	SetIdOverflow,
}

/// A checked pair of session snapshots, valid only for this rotation.
pub struct Rotation<'a> {
	set: u64,
	current: &'a [Authority],
	queued: &'a [Authority],
	root: H256,
}

impl<T: Config + pallet_beefy::Config<BeefyId = AuthorityId>> super::Pallet<T> {
	/// Runtime API implementation for a single state snapshot.
	pub fn xmss_migration_state() -> Option<MigrationState> {
		Some(MigrationState {
			schedule: XmssSchedule::<T>::get()?,
			first_xmss_set: FirstXmssSet::<T>::get(),
		})
	}

	/// Check both sets before admission. Only a pre-sunset rotation may defer to ECDSA.
	pub fn prepare_xmss_rotation<'a>(
		current: &'a [Authority],
		queued_ids: &[AuthorityId],
		queued: &'a [Authority],
	) -> Result<Option<Rotation<'a>>, AdmissionError> {
		let Some(state) = Self::xmss_migration_state() else { return Ok(None) };
		let prior = pallet_beefy::ValidatorSetId::<T>::get();
		let set = prior.checked_add(1).ok_or(AdmissionError::SetIdOverflow)?;
		let active = state.first_xmss_set.is_some();
		if !active {
			if set >= state.schedule.sunset {
				return Err(AdmissionError::ActivationMissed);
			}
			if set < state.schedule.earliest_activation {
				return Ok(None);
			}
		}
		let incoming = registered_root(&pallet_beefy::NextAuthorities::<T>::get(), current);
		let next = registered_root(queued_ids, queued);
		let (Some(incoming), Some(root)) = (incoming, next) else {
			return if active { Err(AdmissionError::Incomplete) } else { Ok(None) };
		};
		if active && NextXmssRootBySet::<T>::get(prior) != Some(incoming) {
			return Err(AdmissionError::WrongKeys);
		}
		Ok(Some(Rotation { set, current, queued, root }))
	}

	/// Publish the admitted root only for the exact rotation the session pallet installed.
	pub fn record_xmss_root(rotation: Rotation<'_>) -> Option<H256> {
		let Rotation { set, current, queued, root } = rotation;
		if set != pallet_beefy::ValidatorSetId::<T>::get() ||
			NextXmssRootBySet::<T>::contains_key(set) ||
			!pallet_beefy::Authorities::<T>::get()
				.iter()
				.eq(current.iter().map(|m| &m.ecdsa)) ||
			!pallet_beefy::NextAuthorities::<T>::get()
				.iter()
				.eq(queued.iter().map(|m| &m.ecdsa))
		{
			return None;
		}
		if !FirstXmssSet::<T>::exists() {
			FirstXmssSet::<T>::put(set);
		}
		NextXmssRootBySet::<T>::insert(set, root);
		if let Some(old) = set.checked_sub(T::MaxSetIdSessionEntries::get().max(1)) {
			NextXmssRootBySet::<T>::remove(old);
		}
		let log = ConsensusLog::<AuthorityId>::NextXmssRoot(set, root);
		frame_system::Pallet::<T>::deposit_log(DigestItem::Consensus(
			BEEFY_ENGINE_ID,
			log.encode(),
		));
		Some(root)
	}

	/// Return the same fork offence identity for either signature. The caller supplies
	/// the authenticated historical session, never a member list from the reporter.
	pub fn xmss_root_offence(
		policy: &Migration,
		historical: &ValidatorSet<Authority>,
		index: usize,
		vote: &Commitment<u32>,
		sig: &Signature,
	) -> Option<(u64, u32, AuthorityId)> {
		let set = vote.validator_set_id;
		if !policy.active(set) || historical.id() != set {
			return None;
		}
		let member = historical.validators().get(index)?;
		let (_, signed) = roots(vote)?;
		let expected = NextXmssRootBySet::<T>::get(set)?;
		let ecdsa_disabled = EcdsaEvidenceDisabled::<T>::get();
		(signed != expected && policy.verify_evidence(member, vote, sig, ecdsa_disabled))
			.then(|| (set, vote.block_number, member.ecdsa.clone()))
	}
}

/// The consumer starts from a trusted ECDSA set and retains only XMSS roots thereafter.
#[derive(Clone, Debug, PartialEq)]
pub enum Trust {
	/// Only for bootstrap while ECDSA is trusted.
	Ecdsa(ValidatorSet<AuthorityId>),
	/// The next handover must use the authenticated XMSS authority list.
	Xmss(BeefyAuthoritySet<H256>),
}

impl Trust {
	/// Verify a full quorum and the last MMR leaf before advancing the trusted set.
	/// The relayer supplies the current public keys after bootstrap. The consumer's own
	/// governance sets `ecdsa_disabled`, since it cannot read the relay chain's current state.
	pub fn advance<N, E>(
		&mut self,
		policy: &Migration,
		ecdsa_disabled: bool,
		proof: &SignedCommitment<u32, Signature>,
		keys: &[Public],
		leaf: MmrLeaf<N, H256, H256, E>,
		branch: LeafProof<H256>,
	) -> Option<()>
	where
		N: Into<u64> + Copy,
		MmrLeaf<N, H256, H256, E>: pallet_mmr::FullLeaf,
	{
		let vote = &proof.commitment;
		let set = vote.validator_set_id;
		let (mmr, root) = roots(vote)?;
		let n = proof.signatures.len();
		let next = &leaf.beefy_next_authority_set;
		if !policy.active(set) ||
			n == 0 || next.id != set.checked_add(1)? ||
			next.len == 0 ||
			leaf.parent_number_and_hash.0.into() != u64::from(vote.block_number.checked_sub(1)?) ||
			branch.leaf_count > u64::from(vote.block_number) ||
			branch.leaf_indices != [branch.leaf_count.checked_sub(1)?]
		{
			return None;
		}
		let trusted = BeefyAuthoritySet { id: next.id, len: next.len, keyset_commitment: root };
		let signed = match self {
			Self::Ecdsa(ids) => {
				if ecdsa_disabled ||
					set >= policy.state.schedule.sunset ||
					ids.id() != set || ids.len() != n
				{
					return None;
				}
				let bytes = vote.encode();
				ids.validators()
					.iter()
					.zip(&proof.signatures)
					.filter(|(id, s)| match s {
						Some(Signature::Dual(sig, _) | Signature::Ecdsa(sig)) => {
							BeefyAuthorityId::verify(*id, sig, &bytes)
						},
						_ => false,
					})
					.count()
			},
			Self::Xmss(ids) => {
				if ids.id != set ||
					ids.len as usize != n ||
					keys.len() != n || xmss_root(keys.iter().copied()) != ids.keyset_commitment
				{
					return None;
				}
				let msg = policy.vote_message(vote);
				keys.iter()
					.zip(&proof.signatures)
					.filter(|(key, s)| match s {
						Some(Signature::Dual(_, sig) | Signature::Xmss(sig)) => {
							key.verify_at(vote.block_number, &msg, sig)
						},
						_ => false,
					})
					.count()
			},
		};
		if signed < n - (n - 1) / 3 {
			return None;
		}
		let hash = DataOrHash::<Keccak256, _>::Data(leaf).hash();
		pallet_mmr::verify_leaves_proof::<Keccak256, MmrLeaf<N, H256, H256, E>>(
			mmr,
			vec![DataOrHash::Hash(hash)],
			branch,
		)
		.ok()?;
		*self = Self::Xmss(trusted);
		Some(())
	}
}

#[cfg(test)]
mod tests;
