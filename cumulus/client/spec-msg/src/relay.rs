// Copyright (C) Parity Technologies (UK) Ltd.
// This file is part of Cumulus.
// SPDX-License-Identifier: GPL-3.0-or-later WITH Classpath-exception-2.0

// Cumulus is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.

// Cumulus is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
// GNU General Public License for more details.

// You should have received a copy of the GNU General Public License
// along with Cumulus. If not, see <https://www.gnu.org/licenses/>.

//! Included and backed roots at a single relay parent.

use crate::LOG_TARGET;
use cumulus_primitives_core::ParaId;
use cumulus_primitives_spec_messaging::StreamsRoot;
use cumulus_relay_chain_interface::{call_runtime_api, PHash, RelayChainInterface};
use polkadot_primitives::{runtime_api::ParachainHost, CommittedCandidateReceiptV2};
use sp_api::RuntimeApiInfo;

/// The relay runtime API giving a source's newest included `StreamsRoot`.
pub const NEWEST_INCLUDED_PROVIDES: &str = "ParachainHost_newest_included_provides";

/// The `ParachainHost` version that added [`NEWEST_INCLUDED_PROVIDES`].
pub const NEWEST_INCLUDED_PROVIDES_VERSION: u32 = 17;

/// Only a source with an included root can supply pending roots. A missing included
/// root can also mean the source is offboarding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SourceRoots {
	pub included: StreamsRoot,
	/// Distinct pending providers in chain order, oldest first.
	pub pending: Vec<StreamsRoot>,
}

impl SourceRoots {
	pub fn included(root: StreamsRoot) -> Self {
		Self { included: root, pending: Vec::new() }
	}

	pub fn ordered(&self) -> impl DoubleEndedIterator<Item = &StreamsRoot> {
		std::iter::once(&self.included).chain(&self.pending)
	}

	pub fn newest(&self) -> StreamsRoot {
		self.pending.last().copied().unwrap_or(self.included)
	}

	fn extend(&mut self, candidates: &[CommittedCandidateReceiptV2]) {
		// Match the relay's decodable prefix, without waiting for availability.
		for candidate in candidates {
			let Ok(signals) = candidate.commitments.ump_signals() else { break };
			if let Some(&root) = signals.provides() {
				if root != self.included && !self.pending.contains(&root) {
					self.pending.push(root);
				}
			}
		}
	}
}

pub(crate) async fn source_roots(
	relay: &(impl RelayChainInterface + ?Sized),
	at: PHash,
	source: ParaId,
	optimistic: bool,
) -> Result<Option<SourceRoots>, ()> {
	if !relay_has_api(relay, at).await {
		return Err(());
	}
	let included =
		call_runtime_api::<Option<StreamsRoot>>(relay, NEWEST_INCLUDED_PROVIDES, at, source)
			.await
			.map_err(
				|e| log::debug!(target: LOG_TARGET, "{NEWEST_INCLUDED_PROVIDES} failed: {e}"),
			)?;
	let Some(included) = included else { return Ok(None) };
	let mut roots = SourceRoots::included(included);
	if optimistic {
		let pending = relay.candidates_pending_availability(at, source).await.map_err(
			|e| log::debug!(target: LOG_TARGET, "candidates_pending_availability failed: {e}"),
		)?;
		roots.extend(&pending);
	}
	Ok(Some(roots))
}

/// Whether relay block `at` has [`NEWEST_INCLUDED_PROVIDES`].
pub async fn relay_has_api(relay: &(impl RelayChainInterface + ?Sized), at: PHash) -> bool {
	let id = <dyn ParachainHost<polkadot_primitives::Block>>::ID;
	match relay.version(at).await {
		Ok(version) => version
			.api_version(&id)
			.is_some_and(|version| version >= NEWEST_INCLUDED_PROVIDES_VERSION),
		Err(e) => {
			log::debug!(target: LOG_TARGET, "Relay runtime version at {at:?} unavailable: {e}");
			false
		},
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use codec::Encode;
	use polkadot_primitives::{
		CandidateCommitments, CandidateDescriptorV2, ClaimQueueOffset, CoreSelector, Hash,
		HeadData, UMPSignal, ValidationCodeHash, UMP_SEPARATOR,
	};

	fn root(tag: u8) -> StreamsRoot {
		StreamsRoot(Hash::repeat_byte(tag))
	}

	fn receipt_with_ump(upward_messages: Vec<Vec<u8>>) -> CommittedCandidateReceiptV2 {
		CommittedCandidateReceiptV2 {
			descriptor: CandidateDescriptorV2::new_v1(
				ParaId::from(1000u32),
				Hash::zero(),
				Hash::zero(),
				Hash::zero(),
				Hash::zero(),
				Hash::zero(),
				ValidationCodeHash::from(Hash::zero()),
			),
			commitments: CandidateCommitments {
				upward_messages: upward_messages.try_into().expect("test messages fit; qed"),
				horizontal_messages: Default::default(),
				new_validation_code: None,
				head_data: HeadData(Vec::new()),
				processed_downward_messages: 0,
				hrmp_watermark: 0,
			},
		}
	}

	fn receipt_provides(provides: StreamsRoot) -> CommittedCandidateReceiptV2 {
		receipt_with_ump(vec![UMP_SEPARATOR, UMPSignal::Provides(provides).encode()])
	}

	fn receipt_select_core_only() -> CommittedCandidateReceiptV2 {
		receipt_with_ump(vec![
			UMP_SEPARATOR,
			UMPSignal::SelectCore(CoreSelector(0), ClaimQueueOffset(1)).encode(),
		])
	}

	fn receipt_no_signals() -> CommittedCandidateReceiptV2 {
		receipt_with_ump(vec![vec![1, 2, 3]])
	}

	fn receipt_malformed_signals() -> CommittedCandidateReceiptV2 {
		// Two `SelectCore` signals violate `ump_signals()` validation.
		receipt_with_ump(vec![
			UMP_SEPARATOR,
			UMPSignal::SelectCore(CoreSelector(0), ClaimQueueOffset(1)).encode(),
			UMPSignal::SelectCore(CoreSelector(1), ClaimQueueOffset(1)).encode(),
		])
	}

	#[test]
	fn only_distinct_providers_in_the_decodable_prefix_are_eligible() {
		let mut roots = SourceRoots::included(root(0));
		roots.extend(&[
			receipt_no_signals(),
			receipt_provides(root(0)),
			receipt_provides(root(2)),
			receipt_select_core_only(),
			receipt_provides(root(1)),
			receipt_provides(root(2)),
			receipt_malformed_signals(),
			receipt_provides(root(3)),
		]);
		assert_eq!(roots.pending, vec![root(2), root(1)]);
		assert_eq!(roots.newest(), root(1));
	}
}
