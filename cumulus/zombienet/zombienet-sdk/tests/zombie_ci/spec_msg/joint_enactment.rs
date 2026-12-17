// Copyright (C) Parity Technologies (UK) Ltd.
// SPDX-License-Identifier: Apache-2.0

//! A receiver with an availability quorum waits for the sender and enacts in the same relay block.

use super::*;
use cumulus_primitives_spec_messaging_protocol::MessagingInherentData;
use polkadot_primitives::{
	supermajority_threshold, CommittedCandidateReceiptV2, CoreState, StreamsRoot,
};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires native validators, malus and an enactment-capable relay"]
async fn spec_msg_v3_joint_enactment() -> anyhow::Result<()> {
	init_logger();
	let control = tempfile::tempdir()?;
	let gate = control.path().join("withhold");
	let network = spawn_network(NetworkMode::JointEnactment(gate.clone())).await?;
	let test = async {
		let (relay, sender, receiver) = clients(&network).await?;
		anyhow::ensure!(
			!hrmp_channel_open(&relay, SENDER, RECEIVER).await?,
			"unexpected HRMP channel"
		);
		open_spec_msg_channel(&sender, &receiver, SENDER, RECEIVER, 0).await?;
		// Optimistic consumption starts only after the sender has an included root.
		send_and_follow(&relay, &sender, &receiver).await?;
		let mut best = relay.blocks().subscribe_best().await?;
		let mut finalized = relay.blocks().subscribe_finalized().await?;
		let mut deliveries = receiver.blocks().subscribe_finalized().await?;
		let arm = relay.blocks().at(best_hash(&relay).await?).await?;
		let baseline = included_root(&relay, arm.hash()).await?;
		std::fs::write(&gate, baseline.0.as_bytes())?;

		let topic = [0x4a; 32];
		let (sent, ids) =
			submit_sudo(&sender, send_xcm_with_topic(RECEIVER, Some(topic)), false).await?;
		anyhow::ensure!(ids == [topic.to_vec()], "the probe lost its XCM topic");
		let packets = outbound(&sender, sent).await?;
		let [packet] = packets.as_slice() else {
			return Err(anyhow!("expected one outbound packet"));
		};
		log::info!("Withholding {SENDER} beyond {baseline:?} for XCM {:?}", H256::from(topic));

		let (checkpoint, provider, dependent) = loop {
			let block = best.next().await.ok_or_else(|| anyhow!("relay best stream ended"))??;
			if block.number() <= arm.number() {
				continue;
			}
			let at = block.hash();
			for event in block.events().await?.iter() {
				let event = event?;
				if event.pallet_name() == "ParaInclusion" &&
					event.variant_name() == "CandidateTimedOut"
				{
					let receipt = CandidateReceiptV2::<H256>::decode(&mut event.field_bytes())?;
					anyhow::ensure!(
						![SENDER.into(), RECEIVER.into()].contains(&receipt.descriptor.para_id()),
						"candidate {:?} timed out before release at relay #{}",
						receipt.hash(),
						block.number()
					);
				}
			}
			anyhow::ensure!(
				included_root(&relay, at).await? == baseline,
				"sender advanced before release"
			);
			if let Some((provider, dependent)) =
				waiting_pair(&relay, at, &sender, &receiver, packet).await?
			{
				log::info!(
					"Relay #{} {at:?}: provider {provider:?} unavailable, \
					 dependent {dependent:?} has quorum",
					block.number()
				);
				break (block, provider, dependent);
			}
		};
		std::fs::remove_file(&gate)?;

		loop {
			let block = finalized.next().await.ok_or_else(|| anyhow!("relay finality ended"))??;
			let mut included = BTreeSet::new();
			for event in block.events().await?.iter() {
				let event = event?;
				if event.pallet_name() != "ParaInclusion" ||
					!matches!(event.variant_name(), "CandidateIncluded" | "CandidateTimedOut")
				{
					continue;
				}
				let hash = CandidateReceiptV2::<H256>::decode(&mut event.field_bytes())?.hash();
				if hash == provider || hash == dependent {
					anyhow::ensure!(
						event.variant_name() == "CandidateIncluded",
						"{hash:?} timed out"
					);
					included.insert(hash);
				}
			}
			if included.is_empty() {
				continue;
			}
			anyhow::ensure!(
				included.len() == 2,
				"candidates enacted separately at relay #{}",
				block.number()
			);
			let mut ancestor = relay.blocks().at(block.header().parent_hash).await?;
			while ancestor.number() > checkpoint.number() {
				ancestor = relay.blocks().at(ancestor.header().parent_hash).await?;
			}
			anyhow::ensure!(
				ancestor.hash() == checkpoint.hash(),
				"quorum checkpoint was retracted"
			);
			log::info!(
				"Joint enactment: {provider:?} and {dependent:?} included in finalized \
				 relay #{} {:?}",
				block.number(),
				block.hash()
			);
			break;
		}

		while let Some(block) = deliveries.next().await {
			let block = block?;
			if delivered_ids(&block, &ids).await? == ids {
				log::info!(
					"XCM {:?} executed via SpecMsg in finalized {RECEIVER} block #{}",
					H256::from(topic),
					block.number()
				);
				return Ok(());
			}
		}
		Err(anyhow!("receiver finality ended"))
	};
	let result = tokio::time::timeout(Duration::from_secs(600), test).await;
	network.destroy().await?;
	result.map_err(|_| anyhow!("joint enactment exceeded ten minutes"))?
}

async fn included_root(
	relay: &OnlineClient<PolkadotConfig>,
	at: H256,
) -> anyhow::Result<StreamsRoot> {
	call_at::<Option<StreamsRoot>>(
		relay,
		Some(at),
		"ParachainHost_newest_included_provides",
		&ParaId::from(SENDER).encode(),
	)
	.await?
	.ok_or_else(|| anyhow!("no included root for {SENDER}"))
}

async fn outbound(sender: &OnlineClient<PolkadotConfig>, at: H256) -> anyhow::Result<Vec<Vec<u8>>> {
	let sends: Vec<(StreamId, Vec<Vec<u8>>)> =
		call_at(sender, Some(at), "SpecMsgApi_outbound_messages", &[]).await?;
	Ok(sends
		.into_iter()
		.find(|(stream, _)| *stream == out_channel().data_stream())
		.map(|(_, leaves)| leaves)
		.unwrap_or_default())
}

/// Read both pending queues and their votes at one relay hash. A match on para IDs alone
/// could pick a different message or a resubmission with a different receipt.
async fn waiting_pair(
	relay: &OnlineClient<PolkadotConfig>,
	at: H256,
	sender: &OnlineClient<PolkadotConfig>,
	receiver: &OnlineClient<PolkadotConfig>,
	packet: &[u8],
) -> anyhow::Result<Option<(CandidateHash, CandidateHash)>> {
	let pending = |para: u32| async move {
		call_at::<Vec<CommittedCandidateReceiptV2>>(
			relay,
			Some(at),
			"ParachainHost_candidates_pending_availability",
			&ParaId::from(para).encode(),
		)
		.await
	};
	let cores: Vec<CoreState> =
		call_at(relay, Some(at), "ParachainHost_availability_cores", &[]).await?;
	let quorum = |hash| {
		cores.iter().find_map(|core| match core {
			CoreState::Occupied(core) if core.candidate_hash == hash => Some(
				core.availability.count_ones() >= supermajority_threshold(core.availability.len()),
			),
			_ => None,
		})
	};
	let providers = pending(SENDER).await?;
	for dependent in pending(RECEIVER).await? {
		let signals = dependent.commitments.ump_signals().map_err(|e| anyhow!("{e:?}"))?;
		let Some(required) = signals.requires().and_then(|set| set.get(SENDER.into())) else {
			continue;
		};
		if quorum(dependent.hash()) != Some(true) {
			continue;
		}
		for provider in &providers {
			let signals = provider.commitments.ump_signals().map_err(|e| anyhow!("{e:?}"))?;
			if signals.provides() != Some(required) || quorum(provider.hash()) != Some(false) {
				continue;
			}
			if !contains_packet(sender, provider, packet).await? ||
				!contains_packet(receiver, &dependent, packet).await?
			{
				continue;
			}
			anyhow::ensure!(
				[provider, &dependent]
					.iter()
					.all(|c| c.descriptor.version() == CandidateDescriptorVersion::V3),
				"expected two V3 receipts"
			);
			let window: Vec<StreamsRoot> = call_at(
				relay,
				Some(at),
				"ParachainHost_recent_provides",
				&ParaId::from(SENDER).encode(),
			)
			.await?;
			anyhow::ensure!(!window.contains(required), "dependency already included");
			log::info!("Receiver Requires matches pending sender Provides {required:?}");
			return Ok(Some((provider.hash(), dependent.hash())));
		}
	}
	Ok(None)
}

/// A receipt names the last block of a bundle. The probe may be in an earlier block.
async fn contains_packet(
	client: &OnlineClient<PolkadotConfig>,
	candidate: &CommittedCandidateReceiptV2,
	packet: &[u8],
) -> anyhow::Result<bool> {
	let mut block = client.blocks().at(candidate.descriptor.para_head()).await?;
	let index = delivery::bundle_index(&block).unwrap_or(0);
	for offset in 0..=index {
		if candidate.descriptor.para_id() == SENDER.into() {
			if outbound(client, block.hash()).await?.iter().any(|leaf| leaf == packet) {
				return Ok(true);
			}
		} else {
			for xt in block.extrinsics().await?.iter() {
				if xt.pallet_name()? == "SpecMessaging" && xt.variant_name()? == "enact_messages" {
					let data = MessagingInherentData::decode_all(&mut xt.field_bytes())?;
					if data
						.channels
						.get(&in_channel())
						.is_some_and(|leaves| leaves.iter().any(|leaf| leaf == packet))
					{
						return Ok(true);
					}
				}
			}
		}
		if offset != index {
			block = client.blocks().at(block.header().parent_hash).await?;
		}
	}
	Ok(false)
}
