// Copyright (C) Parity Technologies (UK) Ltd.
// This file is part of Cumulus.
// SPDX-License-Identifier: GPL-3.0-or-later WITH Classpath-exception-2.0

//! Speculative messaging Prometheus metrics, prefixed with `parachain_spec_msg_`.
//!
//! Delivery metrics count channel leaves, so a lane's final Close counts as one message.
//! Counters start at the first finalized snapshot. Pending gauges include the startup backlog.
//! Age starts when this process observes a message.
//!
//! Observed confirmation percentage per node and recipient, excluding idle traffic.
//! The counter misses messages first acknowledged by the ACK that retires a lane.
//! Use totals: confirmation rates can exceed send rates while draining backlog.
//!
//! ```promql
//! 100 * parachain_spec_msg_messages_confirmed_total
//!   / (parachain_spec_msg_messages_sent_total > 0)
//! ```
//!
//! Oldest pending age in seconds:
//!
//! ```promql
//! clamp_min(time() - (parachain_spec_msg_oldest_pending_timestamp_seconds > 0), 0)
//! ```
//!
//! Fetch success percentage, excluding expected unwritten-stream polls and idle windows:
//!
//! ```promql
//! 100 * sum without(result) (
//!   rate(parachain_spec_msg_fetch_requests_total{result="success"}[5m]))
//! / (sum without(result) (
//!   rate(parachain_spec_msg_fetch_requests_total{result!="unknown_stream_pending"}[5m])) > 0)
//! ```

use cumulus_primitives_core::ParaId;
use cumulus_primitives_spec_messaging::StreamId;
use prometheus_endpoint::{register, CounterVec, GaugeVec, Opts, PrometheusError, Registry, U64};
use std::{
	collections::{BTreeMap, VecDeque},
	sync::Arc,
};

struct Inner {
	sent: CounterVec<U64>,
	confirmed: CounterVec<U64>,
	pending: GaugeVec<U64>,
	oldest_pending: GaugeVec<U64>,
	fetch_requests: CounterVec<U64>,
	fetch_attempts: CounterVec<U64>,
}

/// Shared speculative-messaging metrics. The default is disabled.
#[derive(Clone, Default)]
pub struct Metrics(Option<Arc<Inner>>);

impl Metrics {
	/// Register in the node's registry, or disable instrumentation when it has no registry.
	pub fn register(registry: Option<&Registry>) -> Result<Self, PrometheusError> {
		let Some(registry) = registry else { return Ok(Self::default()) };
		Ok(Self(Some(Arc::new(Inner {
			sent: register(
				CounterVec::new(
					Opts::new(
						"parachain_spec_msg_messages_sent_total",
						"Finalized outbound messages observed after this process's baseline.",
					),
					&["recipient"],
				)?,
				registry,
			)?,
			confirmed: register(
				CounterVec::new(
					Opts::new(
						"parachain_spec_msg_messages_confirmed_total",
						"Sends counted by this process and covered by a finalized receiver watermark.",
					),
					&["recipient"],
				)?,
				registry,
			)?,
			pending: register(
				GaugeVec::new(
					Opts::new(
						"parachain_spec_msg_messages_pending",
						"Finalized messages awaiting receiver confirmation, including the startup backlog.",
					),
					&["recipient"],
				)?,
				registry,
			)?,
			oldest_pending: register(
				GaugeVec::new(
					Opts::new(
						"parachain_spec_msg_oldest_pending_timestamp_seconds",
						"Unix time the oldest pending message was observed in this process; zero if none.",
					),
					&["recipient"],
				)?,
				registry,
			)?,
			fetch_requests: register(
				CounterVec::new(
					Opts::new(
						"parachain_spec_msg_fetch_requests_total",
						"Logical fetch outcomes after peer fallback, including cancelled fetches.",
					),
					&["source", "kind", "result"],
				)?,
				registry,
			)?,
			fetch_attempts: register(
				CounterVec::new(
					Opts::new(
						"parachain_spec_msg_fetch_attempts_total",
						"Individual peer fetch attempt outcomes after decoding and verification.",
					),
					&["source", "kind", "result"],
				)?,
				registry,
			)?,
		}))))
	}

	pub(crate) fn delivery(&self) -> Option<DeliveryMetrics> {
		self.0.as_ref().map(|metrics| DeliveryMetrics {
			metrics: metrics.clone(),
			channels: BTreeMap::new(),
			started: false,
		})
	}

	pub(crate) fn fetch(&self, source: ParaId, kind: FetchKind) -> FetchMetrics<'_> {
		let observation = FetchMetrics {
			metrics: self.0.as_deref(),
			source: self.0.as_ref().map(|_| source.to_string()).unwrap_or_default(),
			kind: kind.label(),
			result: "cancelled",
			attempt_pending: false,
		};
		if let Some(metrics) = observation.metrics {
			// A failed first fetch must yield a zero success rate, not an absent numerator.
			metrics.fetch_requests.with_label_values(&[
				&observation.source,
				observation.kind,
				"success",
			]);
			metrics.fetch_attempts.with_label_values(&[
				&observation.source,
				observation.kind,
				"success",
			]);
		}
		observation
	}
}

/// The caller knows whether an unwritten stream is expected; the wire request alone does not.
#[derive(Clone, Copy)]
pub(crate) enum FetchKind {
	Channel { pending: bool },
	Register { pending: bool },
	Proof,
	Backfill,
	Other,
}

impl FetchKind {
	fn label(self) -> &'static str {
		match self {
			Self::Channel { .. } => "channel",
			Self::Register { .. } => "register",
			Self::Proof => "proof",
			Self::Backfill => "backfill",
			Self::Other => "other",
		}
	}

	pub(crate) fn expects_unknown_stream(self) -> bool {
		matches!(self, Self::Channel { pending: true } | Self::Register { pending: true })
	}
}

/// Dropping an in-progress request (e.g. the inherent's deadline) is observable too.
pub(crate) struct FetchMetrics<'a> {
	metrics: Option<&'a Inner>,
	source: String,
	kind: &'static str,
	result: &'static str,
	attempt_pending: bool,
}

impl FetchMetrics<'_> {
	pub(crate) fn start_attempt(&mut self) {
		self.attempt_pending = true;
	}

	pub(crate) fn attempt(&mut self, result: &'static str) {
		self.attempt_pending = false;
		if let Some(metrics) = self.metrics {
			metrics
				.fetch_attempts
				.with_label_values(&[&self.source, self.kind, result])
				.inc();
		}
	}

	pub(crate) fn finish(&mut self, result: &'static str) {
		self.result = result;
	}
}

impl Drop for FetchMetrics<'_> {
	fn drop(&mut self) {
		if self.attempt_pending {
			self.attempt("cancelled");
		}
		if let Some(metrics) = self.metrics {
			metrics
				.fetch_requests
				.with_label_values(&[&self.source, self.kind, self.result])
				.inc();
		}
	}
}

#[derive(Default)]
struct ChannelDelivery {
	/// Leaves before this are excluded from the counters.
	baseline: u64,
	/// Whether `up_to` is known: false for a lane found at startup until a watermark is read.
	known: bool,
	/// The leaf count at the last observation.
	count: u64,
	/// The last finalized watermark, at most `count`.
	up_to: u64,
	/// Unconfirmed leaves as `(end count, first observed)`, oldest first.
	pending: VecDeque<(u64, u64)>,
}

impl ChannelDelivery {
	/// Update a channel and return new sends and confirmations. `up_to` is `None` when the
	/// watermark read failed and `Some(None)` when the lane has retired.
	fn observe(&mut self, count: u64, up_to: Option<Option<u64>>, now: u64) -> (u64, u64) {
		let sent = count.saturating_sub(self.count.max(self.baseline));
		if count > self.count {
			self.pending.push_back((count, now));
			self.count = count;
		}
		let mark = match up_to {
			None => return (sent, 0),
			// A force-close can retire the lane without confirming any pending sends.
			Some(None) => {
				self.known = true;
				self.up_to = self.count;
				self.pending.clear();
				return (sent, 0);
			},
			Some(Some(mark)) => mark.min(self.count),
		};
		self.known = true;
		let confirmed = mark.max(self.baseline).saturating_sub(self.up_to.max(self.baseline));
		self.up_to = self.up_to.max(mark);
		while self.pending.front().is_some_and(|(end, _)| *end <= self.up_to) {
			self.pending.pop_front();
		}
		(sent, confirmed)
	}
}

/// Observed at retention, from the finalized leaf counts and sender watermarks.
pub(crate) struct DeliveryMetrics {
	metrics: Arc<Inner>,
	channels: BTreeMap<StreamId, ChannelDelivery>,
	/// Whether the first finalized snapshot, which sets the baselines, was observed.
	started: bool,
}

impl DeliveryMetrics {
	pub(crate) fn metrics(&self) -> Metrics {
		Metrics(Some(self.metrics.clone()))
	}

	pub(crate) fn observe(
		&mut self,
		counts: impl IntoIterator<Item = (StreamId, u64)>,
		watermarks: Option<&BTreeMap<StreamId, u64>>,
		now: u64,
	) {
		let mut recipients = BTreeMap::<ParaId, Option<(u64, Option<u64>)>>::new();
		for (stream, count) in counts {
			let StreamId::Channel { recipient, .. } = stream else { continue };
			let started = self.started;
			let channel = self.channels.entry(stream).or_insert_with(|| ChannelDelivery {
				baseline: if started { 0 } else { count },
				known: started,
				..Default::default()
			});
			// Only a successful snapshot can establish that a lane has retired.
			let (sent, confirmed) =
				channel.observe(count, watermarks.map(|marks| marks.get(&stream).copied()), now);
			let label = recipient.to_string();
			self.metrics.sent.with_label_values(&[&label]).inc_by(sent);
			self.metrics.confirmed.with_label_values(&[&label]).inc_by(confirmed);

			// A startup backlog without a watermark must not look like an empty or full queue.
			let totals = recipients.entry(recipient).or_insert(Some((0, None)));
			if !channel.known {
				*totals = None;
			}
			let Some((pending, oldest)) = totals else { continue };
			*pending += channel.count - channel.up_to;
			if let Some((_, first_seen)) = channel.pending.front() {
				*oldest = Some(oldest.map_or(*first_seen, |old| old.min(*first_seen)));
			}
		}
		self.started = true;
		for (recipient, totals) in recipients {
			let label = recipient.to_string();
			let Some((pending, oldest)) = totals else {
				let _ = self.metrics.pending.remove_label_values(&[&label]);
				let _ = self.metrics.oldest_pending.remove_label_values(&[&label]);
				continue;
			};
			self.metrics.pending.with_label_values(&[&label]).set(pending);
			self.metrics
				.oldest_pending
				.with_label_values(&[&label])
				.set(oldest.unwrap_or(0));
		}
	}
}
