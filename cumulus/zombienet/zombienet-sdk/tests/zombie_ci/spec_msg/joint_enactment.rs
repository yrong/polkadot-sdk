// Copyright (C) Parity Technologies (UK) Ltd.
// SPDX-License-Identifier: Apache-2.0

//! An optimistic receiver waits for an unavailable sender through release or timeout.

use super::*;
use cumulus_primitives_spec_messaging_protocol::MessagingInherentData;
use polkadot_primitives::{
	supermajority_threshold, CommittedCandidateReceiptV2, CoreState, StreamsRoot,
};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires native validators, malus and an enactment-capable relay"]
async fn spec_msg_v3_joint_enactment() -> anyhow::Result<()> {
	optimistic_delivery(false).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires native validators, malus and an enactment-capable relay"]
async fn spec_msg_v3_catch_up_recovery() -> anyhow::Result<()> {
	optimistic_delivery(true).await
}

struct PendingPair {
	provider: CandidateReceiptV2,
	dependent: CandidateReceiptV2,
}

async fn optimistic_delivery(catch_up: bool) -> anyhow::Result<()> {
	init_logger();
	let control = tempfile::tempdir()?;
	let gate = control.path().join("withhold");
	let network = spawn_network(NetworkMode::Optimistic { gate: gate.clone(), catch_up }).await?;
	let test = async {
		let (relay, sender, receiver) = clients(&network).await?;
		anyhow::ensure!(
			!hrmp_channel_open(&relay, SENDER, RECEIVER).await?,
			"unexpected HRMP channel"
		);
		open_spec_msg_channel(&sender, &receiver, SENDER, RECEIVER, 0).await?;
		if catch_up {
			network.get_node("eve")?.pause().await?;
		}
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

		// Catch-up can wait for a canonical checkpoint. Joint enactment must release before
		// timeout.
		let blocks = if catch_up { &mut finalized } else { &mut best };
		let (checkpoint, pair) = loop {
			let block =
				blocks.next().await.ok_or_else(|| anyhow!("relay block stream ended"))??;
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
			if let Some(pair) = waiting_pair(&relay, at, &sender, &receiver, packet).await? {
				log::info!(
					"Relay #{} {at:?}: provider {:?} unavailable, \
					 dependent {:?} has quorum",
					block.number(),
					pair.provider.hash(),
					pair.dependent.hash()
				);
				break (block, pair);
			}
		};
		if catch_up {
			return recover(&network, &relay, &gate, pair, finalized, ids).await;
		}
		let (provider, dependent) = (pair.provider.hash(), pair.dependent.hash());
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
	let minutes = if catch_up { 15 } else { 10 };
	let result = tokio::time::timeout(Duration::from_secs(minutes * 60), test).await;
	network.destroy().await?;
	result.map_err(|_| anyhow!("optimistic delivery exceeded {minutes} minutes"))?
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
) -> anyhow::Result<Option<PendingPair>> {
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
			return Ok(Some(PendingPair {
				provider: provider.to_plain(),
				dependent: dependent.to_plain(),
			}));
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

/// Both candidates must time out on the finalized branch before the replacement takes over.
async fn recover(
	network: &Network<LocalFileSystem>,
	relay: &OnlineClient<PolkadotConfig>,
	gate: &std::path::Path,
	pair: PendingPair,
	mut finalized: StreamOfResults<Block<PolkadotConfig, OnlineClient<PolkadotConfig>>>,
	mut ids: Vec<Vec<u8>>,
) -> anyhow::Result<()> {
	use self::subxt::ext::subxt_rpcs::rpc_params;

	let receiver_node = network.get_node(RECEIVER_COLLATOR)?;
	receiver_node.pause().await?;
	let mut pending = BTreeSet::from([pair.provider.hash(), pair.dependent.hash()]);
	while !pending.is_empty() {
		let block = finalized.next().await.ok_or_else(|| anyhow!("relay finality ended"))??;
		for event in block.events().await?.iter() {
			let event = event?;
			if event.pallet_name() != "ParaInclusion" ||
				!matches!(event.variant_name(), "CandidateIncluded" | "CandidateTimedOut")
			{
				continue;
			}
			let hash = CandidateReceiptV2::<H256>::decode(&mut event.field_bytes())?.hash();
			if pending.remove(&hash) {
				anyhow::ensure!(
					event.variant_name() == "CandidateTimedOut",
					"{hash:?} enacted before timeout"
				);
				log::info!("{hash:?} timed out at finalized relay #{}", block.number());
			}
		}
	}

	let replacement = network.get_node("eve")?;
	replacement.resume().await?;
	replacement.restart(None).await?;
	let sender = client(network, "eve").await?;
	let rpc = replacement.rpc().await?;
	let head = pair.provider.descriptor.para_head();
	wait_for("Eve to import the withheld sender bundle", || async {
		let block: Option<serde_json::Value> =
			rpc.request("chain_getBlock", rpc_params![head]).await?;
		Ok(block.is_some())
	})
	.await?;
	let public = format!("0x{}", hex::encode(dev::eve().public_key().0));
	let has_key: bool = rpc.request("author_hasKey", rpc_params![&public, "aura"]).await?;
	anyhow::ensure!(!has_key, "Eve could author before catching up");
	network.get_node(SENDER_COLLATOR)?.pause().await?;
	// Charlie may have retried during sync. No receipt from Charlie may enact on release, so also
	// outlast the candidates that are not backed yet.
	let paused = relay.blocks().at(best_hash(relay).await?).await?.number();
	let lookahead: u32 = call_at(relay, None, "ParachainHost_scheduling_lookahead", &[]).await?;
	wait_for("Charlie's last sender candidate to expire", || async {
		let best = relay.blocks().at(best_hash(relay).await?).await?;
		let queue: Vec<CommittedCandidateReceiptV2> = call_at(
			relay,
			Some(best.hash()),
			"ParachainHost_candidates_pending_availability",
			&ParaId::from(SENDER).encode(),
		)
		.await?;
		Ok(best.number() > paused + lookahead && queue.is_empty())
	})
	.await?;
	let stopped = relay.blocks().at(best_hash(relay).await?).await?.number();
	let tip = sender.blocks().at(best_hash(&sender).await?).await?;
	anyhow::ensure!(finalized_number(&sender).await? < tip.number(), "no unfinalized suffix");
	log::info!("Charlie stopped. Eve caught up to #{} {:?}", tip.number(), tip.hash());
	std::fs::remove_file(gate)?;
	let _: () = rpc.request("author_insertKey", rpc_params!["aura", "//Eve", public]).await?;

	'resubmitted: loop {
		let block = finalized.next().await.ok_or_else(|| anyhow!("relay finality ended"))??;
		for event in block.events().await?.iter() {
			let event = event?;
			if event.pallet_name() != "ParaInclusion" || event.variant_name() != "CandidateIncluded"
			{
				continue;
			}
			let receipt = CandidateReceiptV2::<H256>::decode(&mut event.field_bytes())?;
			let retry = &receipt.descriptor;
			if retry.para_id() == SENDER.into() && retry.para_head() == head {
				let scheduled = relay.blocks().at(retry.scheduling_parent()).await?;
				anyhow::ensure!(
					scheduled.number() >= stopped &&
						retry.relay_parent() == pair.provider.descriptor.relay_parent(),
					"sender head did not come from the replacement's retry"
				);
				log::info!(
					"Eve resubmitted sender head {head:?}, included at finalized relay #{}",
					block.number()
				);
				break 'resubmitted;
			}
		}
	}
	// A fresh send proves the replacement can author on the recovered suffix.
	let (fresh, more) = submit_sudo(&sender, send_xcm_to(RECEIVER), true).await?;
	anyhow::ensure!(more.len() == 1, "expected one fresh XCM");
	ids.extend(more);
	let actual: H256 = rpc.request("chain_getBlockHash", rpc_params![tip.number()]).await?;
	anyhow::ensure!(
		actual == tip.hash() && sender.blocks().at(fresh).await?.number() > tip.number(),
		"replacement did not preserve the caught-up sender suffix"
	);
	let newest = included_root(relay, relay.blocks().at_latest().await?.hash()).await?;
	log::info!("Eve finalized the caught-up suffix and published {newest:?}");

	let mut blocks = relay.blocks().subscribe_finalized().await?;
	receiver_node.resume().await?;
	let receiver = client(network, RECEIVER_COLLATOR).await?;
	let deliveries = receiver.blocks().subscribe_finalized().await?;
	let offset = call_at(&receiver, None, "RelayParentOffsetApi_relay_parent_offset", &[]).await?;
	let original = &pair.dependent.descriptor;
	let mut retries = BTreeSet::new();
	loop {
		let block = blocks.next().await.ok_or_else(|| anyhow!("relay finality ended"))??;
		for read in backed_reads(relay, &block, offset).await? {
			let descriptor = &read.receipt.descriptor;
			if descriptor.para_head() == original.para_head() &&
				descriptor.relay_parent() == original.relay_parent() &&
				descriptor.scheduling_parent() != original.scheduling_parent()
			{
				log::info!(
					"Receiver retried sealed head {:?} with included root {:?}",
					original.para_head(),
					read.required
				);
				retries.insert(read.receipt.hash());
			}
		}
		for event in block.events().await?.iter() {
			let event = event?;
			if event.pallet_name() != "ParaInclusion" || event.variant_name() != "CandidateIncluded"
			{
				continue;
			}
			let receipt = CandidateReceiptV2::<H256>::decode(&mut event.field_bytes())?;
			if receipt.descriptor.para_id() == RECEIVER.into() &&
				receipt.descriptor.para_head() == original.para_head()
			{
				anyhow::ensure!(
					retries.contains(&receipt.hash()),
					"included head without a verified retry"
				);
				log::info!("Receiver retry included at finalized relay #{}", block.number());
				let routes = ids.into_iter().map(|id| (id, (SENDER, RECEIVER))).collect();
				return check_destination(deliveries, RECEIVER, &routes).await;
			}
		}
	}
}
