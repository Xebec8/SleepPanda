//! Top-level node service joining peer I/O, consensus chainstate, and mempool.
//!
//! This is an integration boundary, not a daemon or a complete network
//! configuration. The caller must open chainstate using trusted, frozen
//! network parameters and drive the TCP runtime from its event loop.

use crate::block::BlockEncodingLimits;
use crate::block_store::BlockStore;
use crate::block_sync::{BlockBatchRequest, BlockDownloadLimits};
use crate::mempool::{Mempool, MempoolError};
use crate::miner::{MiningJob, MiningJobCoordinator};
use crate::mining_service::{
    accept_miner_candidate_with_mempool, build_active_mempool_work,
    build_active_mempool_work_with_extra_nonce, AcceptedMinerBlock, MiningServiceError,
};
use crate::node_chainstate::NodeChainstate;
use crate::node_resource_budget::{NodeResource, NodeResourceBudget, NodeResourceBudgetError};
use crate::node_supervisor::{NodeSupervisor, NodeSupervisorAction, NodeSupervisorReport};
use crate::p2p_address_book::PeerAddressBook;
use crate::p2p_block_requests::{ExpiredBlockRequest, PendingBlockRequests};
use crate::p2p_message::{
    PeerMessage, TransactionInventoryPayload, MAX_WIRE_TRANSACTION_INVENTORY_ENTRIES,
};
use crate::p2p_peer::PeerConnectionState;
use crate::p2p_runtime::{PeerRuntimeError, PeerTcpRuntime};
use crate::p2p_tx_requests::{ExpiredTransactionRequest, PendingTransactionRequests};
use crate::pow_engine::PowEngine;
use crate::transaction::Transaction;
use crate::transaction_hash::{transaction_id, TransactionEncodingLimits};
use crate::work_protocol::{CandidateBlock, MiningWork};
use crate::work_registry::NodeWorkRegistry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{Duration, Instant};

const SEEN_TRANSACTION_CACHE_CAPACITY: usize = 10_000;
const PENDING_TRANSACTION_REQUEST_CAPACITY: usize = 10_000;

fn next_nonce_after_exhausted_batch(start: u64, attempts: u64) -> Option<u64> {
    let available = u128::from(u64::MAX) - u128::from(start) + 1;
    if u128::from(attempts) >= available {
        None
    } else {
        start.checked_add(attempts)
    }
}

/// Bounded record of which peers have accepted a transaction relay queue entry.
#[derive(Default)]
struct TransactionRelayCache {
    peers_by_transaction: HashMap<[u8; 32], HashSet<u64>>,
    transaction_order: VecDeque<[u8; 32]>,
}

impl TransactionRelayCache {
    fn contains_peer(&self, transaction_id: &[u8; 32], peer_id: u64) -> bool {
        self.peers_by_transaction
            .get(transaction_id)
            .is_some_and(|peers| peers.contains(&peer_id))
    }

    fn mark_queued(&mut self, transaction_id: [u8; 32], peer_id: u64) {
        let peers = self.peers_by_transaction.entry(transaction_id).or_default();
        let is_new_transaction = peers.is_empty();
        peers.insert(peer_id);
        if is_new_transaction {
            self.transaction_order.push_back(transaction_id);
        }
        while self.transaction_order.len() > SEEN_TRANSACTION_CACHE_CAPACITY {
            if let Some(expired) = self.transaction_order.pop_front() {
                self.peers_by_transaction.remove(&expired);
            }
        }
    }

    fn remove_peer(&mut self, peer_id: u64) {
        self.peers_by_transaction.retain(|_, peers| {
            peers.remove(&peer_id);
            !peers.is_empty()
        });
        // Keep the eviction order in sync with the map. If an entry is
        // re-announced after its last peer disconnects, a stale queue entry
        // must not evict the newer delivery record prematurely.
        self.transaction_order
            .retain(|transaction_id| self.peers_by_transaction.contains_key(transaction_id));
    }
}

#[cfg(test)]
mod miner_nonce_continuation_tests {
    use super::next_nonce_after_exhausted_batch;

    #[test]
    fn advances_without_reusing_the_exhausted_batch_nonce_range() {
        assert_eq!(next_nonce_after_exhausted_batch(10, 4), Some(14));
        assert_eq!(
            next_nonce_after_exhausted_batch(u64::MAX - 1, 1),
            Some(u64::MAX)
        );
    }

    #[test]
    fn detects_actual_nonce_space_exhaustion_without_wrapping() {
        assert_eq!(next_nonce_after_exhausted_batch(u64::MAX, 1), None);
        assert_eq!(next_nonce_after_exhausted_batch(u64::MAX - 1, 2), None);
    }
}

#[cfg(test)]
mod relay_cache_tests {
    use super::{TransactionRelayCache, SEEN_TRANSACTION_CACHE_CAPACITY};

    #[test]
    fn relay_cache_tracks_delivery_per_peer_and_allows_retry() {
        let mut cache = TransactionRelayCache::default();
        let transaction_id = [7; 32];

        assert!(!cache.contains_peer(&transaction_id, 1));
        assert!(!cache.contains_peer(&transaction_id, 2));

        // A failed queue attempt is deliberately not recorded.
        assert!(!cache.contains_peer(&transaction_id, 1));

        cache.mark_queued(transaction_id, 1);
        assert!(cache.contains_peer(&transaction_id, 1));
        assert!(!cache.contains_peer(&transaction_id, 2));

        // A second attempt for the same peer is suppressed, but another peer
        // can still receive the transaction.
        assert!(cache.contains_peer(&transaction_id, 1));
        cache.mark_queued(transaction_id, 2);
        assert!(cache.contains_peer(&transaction_id, 2));
    }

    #[test]
    fn relay_cache_removes_disconnected_peer_without_dropping_other_deliveries() {
        let mut cache = TransactionRelayCache::default();
        let transaction_id = [4; 32];
        cache.mark_queued(transaction_id, 1);
        cache.mark_queued(transaction_id, 2);

        cache.remove_peer(1);

        assert!(!cache.contains_peer(&transaction_id, 1));
        assert!(cache.contains_peer(&transaction_id, 2));
    }

    #[test]
    fn stale_eviction_order_does_not_drop_reannounced_transaction() {
        let mut cache = TransactionRelayCache::default();
        let transaction_id = [9; 32];
        cache.mark_queued(transaction_id, 1);
        cache.remove_peer(1);
        cache.mark_queued(transaction_id, 2);

        for value in 0..(SEEN_TRANSACTION_CACHE_CAPACITY - 1) {
            let mut other_id = [0; 32];
            other_id[..8].copy_from_slice(&(value as u64 + 100).to_le_bytes());
            cache.mark_queued(other_id, 3);
        }
        assert!(
            cache.contains_peer(&transaction_id, 2),
            "stale eviction entries must not evict a re-announced transaction"
        );

        let mut final_id = [0; 32];
        final_id[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        cache.mark_queued(final_id, 3);
        // The re-announced entry is the oldest live transaction and should
        // be evicted only when the cache actually exceeds its capacity.
        assert!(!cache.contains_peer(&transaction_id, 2));
    }

    #[test]
    fn relay_cache_can_reannounce_after_last_peer_is_removed() {
        let mut cache = TransactionRelayCache::default();
        let transaction_id = [9; 32];
        cache.mark_queued(transaction_id, 1);
        assert!(cache.contains_peer(&transaction_id, 1));

        cache.remove_peer(1);
        assert!(!cache.contains_peer(&transaction_id, 1));

        // Removing the only destination must also remove the empty cache entry,
        // allowing a later peer to receive the same transaction announcement.
        cache.mark_queued(transaction_id, 2);
        assert!(cache.contains_peer(&transaction_id, 2));
    }

    #[test]
    fn relay_cache_evicts_oldest_transaction_at_capacity() {
        let mut cache = TransactionRelayCache::default();
        let oldest = [1; 32];
        cache.mark_queued(oldest, 10);

        for value in 2..=(super::SEEN_TRANSACTION_CACHE_CAPACITY + 1) {
            let mut transaction_id = [0; 32];
            transaction_id[..8].copy_from_slice(&(value as u64).to_le_bytes());
            cache.mark_queued(transaction_id, 10);
        }

        assert!(!cache.contains_peer(&oldest, 10));
    }
}

/// Failures while dispatching a peer's block response into node services.
#[derive(Debug)]
pub enum NodeRuntimeError {
    Peer(PeerRuntimeError),
    ProfilePeerFactory(crate::p2p_peer::ProfilePeerConnectionFactoryError),
    ResourceBudget(NodeResourceBudgetError),
    UnknownPeer,
    PeerNotEstablished,
    Admission(crate::p2p_sync_admission::BatchAdmissionError),
    TransactionAdmission(MempoolError),
    TransactionMessage(crate::p2p_message::PeerMessageError),
    UnsupportedApplicationMessage,
    /// Blocks responses require the original request and network consensus context.
    BlocksRequireRequestContext,
    InvalidControlMessage,
    Mining(MiningServiceError),
    MiningCoordinator(crate::miner::MiningCoordinatorError),
    MinerProcess(std::io::Error),
    WorkProtocol(crate::work_protocol::ProtocolError),
    MinerTimeBudgetReached { job_id: u64, attempts: u64 },
}

/// Temporary validation-work reservation held while an inbound block batch is
/// decoded and admitted. Drop releases capacity on every success/error path.
struct BlockValidationReservation {
    budget: NodeResourceBudget,
    units: usize,
}

impl BlockValidationReservation {
    fn acquire(mut budget: NodeResourceBudget, units: usize) -> Result<Self, NodeResourceBudgetError> {
        budget.reserve(NodeResource::ValidationUnits, units)?;
        Ok(Self { budget, units })
    }
}

impl Drop for BlockValidationReservation {
    fn drop(&mut self) {
        self.budget
            .release(NodeResource::ValidationUnits, self.units)
            .expect("inbound block validation reservation must be released exactly once");
    }
}

/// Read the bounded inventory item count without allocating or decoding IDs.
/// The caller reserves that many validation units before the full codec runs.
fn inventory_validation_units(
    message: &PeerMessage,
) -> Result<usize, crate::p2p_message::PeerMessageError> {
    use crate::p2p_message::{PeerMessageKind, PeerMessageError};

    if message.kind != PeerMessageKind::Inventory || message.payload.len() < 4 {
        return Err(PeerMessageError::InvalidTransactionInventory);
    }
    let count = u32::from_le_bytes(message.payload[..4].try_into().unwrap()) as usize;
    if count > MAX_WIRE_TRANSACTION_INVENTORY_ENTRIES {
        return Err(PeerMessageError::TransactionInventoryTooLarge);
    }
    if count == 0 || message.payload.len() != 4 + count * 32 {
        return Err(PeerMessageError::InvalidTransactionInventory);
    }
    Ok(count)
}

#[cfg(test)]
mod inventory_validation_budget_tests {
    use super::inventory_validation_units;
    use crate::p2p_message::{PeerMessage, PeerMessageKind, TransactionInventoryPayload};

    #[test]
    fn reserves_one_unit_per_announced_transaction_before_decode() {
        let message = PeerMessage::inventory(&TransactionInventoryPayload {
            transaction_ids: vec![[1; 32], [2; 32], [3; 32]],
        })
        .unwrap();
        assert_eq!(inventory_validation_units(&message), Ok(3));
    }

    #[test]
    fn rejects_malformed_inventory_before_reserving() {
        let short = PeerMessage {
            kind: PeerMessageKind::Inventory,
            payload: vec![1, 0, 0],
        };
        assert!(inventory_validation_units(&short).is_err());

        let wrong_length = PeerMessage {
            kind: PeerMessageKind::Inventory,
            payload: vec![2, 0, 0, 0, 1],
        };
        assert!(inventory_validation_units(&wrong_length).is_err());

        let wrong_kind = PeerMessage {
            kind: PeerMessageKind::GetData,
            payload: vec![1, 0, 0, 0].into_iter().chain([0; 32]).collect(),
        };
        assert!(inventory_validation_units(&wrong_kind).is_err());
    }
}

#[cfg(test)]
mod block_validation_reservation_tests {
    use super::BlockValidationReservation;
    use crate::node_resource_budget::{NodeResource, NodeResourceBudget, NodeResourceLimits};

    fn budget(validation_units: usize) -> NodeResourceBudget {
        NodeResourceBudget::new(NodeResourceLimits {
            peer_connections: 1,
            queued_bytes: 1024,
            outstanding_requests: 1,
            validation_units,
            block_storage_bytes: 1024,
            mining_cpu_millis: 1,
        })
    }

    #[test]
    fn validation_lease_enforces_capacity_and_releases_on_drop() {
        let budget = budget(2);
        let reservation = BlockValidationReservation::acquire(budget.clone(), 2).unwrap();
        assert_eq!(budget.usage().validation_units, 2);
        assert!(BlockValidationReservation::acquire(budget.clone(), 1).is_err());
        drop(reservation);
        assert_eq!(budget.usage().validation_units, 0);
        assert!(BlockValidationReservation::acquire(budget.clone(), 2).is_ok());
    }

    #[test]
    fn failed_validation_lease_does_not_consume_capacity() {
        let budget = budget(1);
        assert!(BlockValidationReservation::acquire(budget.clone(), 2).is_err());
        assert_eq!(budget.available(NodeResource::ValidationUnits), 1);
    }
}

/// Outcome of queuing a transaction announcement to established peers.
#[derive(Debug, Default)]
pub struct TransactionRelayReport {
    /// Peers whose bounded write queues accepted the announcement.
    pub queued_peers: Vec<u64>,
    /// Peers that could not queue it, commonly because their write queue is full.
    /// Callers may retry after those peers drain pending output.
    pub failed_peers: Vec<(u64, PeerRuntimeError)>,
}

/// Result of atomically admitting a peer transaction before relaying it.
#[derive(Debug)]
pub struct TransactionAdmissionRelayOutcome {
    /// Canonical transaction identifier returned by mempool admission.
    pub transaction_id: [u8; 32],
    /// Per-peer queue outcomes for the outbound transaction message.
    pub relay: TransactionRelayReport,
}

/// Outcome of serving one peer's bounded GetData transaction request.
#[derive(Debug, Default)]
pub struct InventoryRequestReport {
    pub requested_transaction_ids: Vec<[u8; 32]>,
    pub already_present_transaction_ids: Vec<[u8; 32]>,
    pub already_requested_transaction_ids: Vec<[u8; 32]>,
    pub queued: bool,
}

/// Outcome of comparing a peer inventory with the local mempool and queuing GetData.
#[derive(Debug, Default)]
pub struct GetDataServeReport {
    pub queued_transaction_ids: Vec<[u8; 32]>,
    pub unknown_transaction_ids: Vec<[u8; 32]>,
    pub over_budget_transaction_ids: Vec<[u8; 32]>,
    pub not_queued_transaction_ids: Vec<[u8; 32]>,
    pub bytes_queued: usize,
    pub queue_error: Option<PeerRuntimeError>,
}

fn select_alternate_transaction_peer(
    peer_ids: &[u64],
    source_peer_id: u64,
    mut is_established: impl FnMut(u64) -> bool,
) -> Option<u64> {
    peer_ids
        .iter()
        .copied()
        .filter(|peer_id| *peer_id != source_peer_id)
        .find(|peer_id| is_established(*peer_id))
}

fn classify_inventory_requests(
    transaction_ids: Vec<[u8; 32]>,
    request_limit: usize,
    mut is_present: impl FnMut(&[u8; 32]) -> bool,
    mut is_requested: impl FnMut(&[u8; 32]) -> bool,
) -> InventoryRequestReport {
    let mut report = InventoryRequestReport::default();
    let mut seen_transaction_ids = HashSet::new();
    for transaction_id in transaction_ids {
        if is_present(&transaction_id) {
            report.already_present_transaction_ids.push(transaction_id);
        } else if is_requested(&transaction_id) || !seen_transaction_ids.insert(transaction_id) {
            report
                .already_requested_transaction_ids
                .push(transaction_id);
        } else if report.requested_transaction_ids.len() < request_limit {
            report.requested_transaction_ids.push(transaction_id);
        }
    }
    report
}

#[cfg(test)]
mod transaction_retry_selection_tests {
    use super::select_alternate_transaction_peer;

    #[test]
    fn selects_lowest_established_peer_other_than_request_source() {
        let peer_ids = [9, 3, 7, 2];
        let selected =
            select_alternate_transaction_peer(&peer_ids, 2, |peer_id| peer_id == 3 || peer_id == 7);
        assert_eq!(selected, Some(3));
    }

    #[test]
    fn does_not_retry_to_source_or_unestablished_peers() {
        let peer_ids = [2, 4, 6];
        let selected = select_alternate_transaction_peer(&peer_ids, 2, |_| false);
        assert_eq!(selected, None);
    }
}

#[cfg(test)]
mod inventory_request_tests {
    use super::classify_inventory_requests;
    use std::collections::HashSet;

    #[test]
    fn duplicate_inventory_ids_are_requested_only_once() {
        let duplicate = [7; 32];
        let other = [8; 32];
        let mut report = classify_inventory_requests(
            vec![duplicate, duplicate, other, duplicate],
            10,
            |_| false,
            |_| false,
        );
        assert_eq!(report.requested_transaction_ids, vec![duplicate, other]);
        assert_eq!(
            report.already_requested_transaction_ids,
            vec![duplicate, duplicate]
        );
    }

    #[test]
    fn inventory_classification_respects_presence_pending_and_request_limit() {
        let present = [1; 32];
        let pending = [2; 32];
        let first = [3; 32];
        let over_limit = [4; 32];
        let pending_ids = HashSet::from([pending]);
        let report = classify_inventory_requests(
            vec![present, pending, first, over_limit],
            1,
            |id| *id == present,
            |id| pending_ids.contains(id),
        );
        assert_eq!(report.already_present_transaction_ids, vec![present]);
        assert_eq!(report.already_requested_transaction_ids, vec![pending]);
        assert_eq!(report.requested_transaction_ids, vec![first]);
    }
}

/// Result of dispatching a supported transaction-sync application message.
#[derive(Debug)]
pub enum PeerApplicationMessageOutcome {
    Transaction(TransactionAdmissionRelayOutcome),
    Inventory(InventoryRequestReport),
    GetData(GetDataServeReport),
    /// A GetBlocks request was served and its bounded Blocks response queued.
    GetBlocksResponseQueued,
    /// A requested block batch was admitted and the mempool reconciled.
    BlocksAdmitted {
        admissions: Vec<crate::p2p_sync_admission::BlockAdmission>,
        dropped_transaction_ids: Vec<[u8; 32]>,
    },
    /// An empty Ping was answered with an empty Pong queued to the peer.
    PingResponseQueued,
    /// An empty Pong was received; no response is required.
    PongReceived,
}

/// Outcome of retrying expired transaction-body requests through alternate peers.
#[derive(Debug, Default)]
pub struct TransactionRequestRetryReport {
    /// Requests removed from the timeout tracker during this pass.
    pub expired: Vec<ExpiredTransactionRequest>,
    /// Successfully queued retries, paired with their new peer ID.
    pub retried: Vec<(ExpiredTransactionRequest, u64)>,
    /// Expired requests for which no eligible alternate or tracker capacity was available.
    pub unassigned: Vec<ExpiredTransactionRequest>,
    /// Message-encoding failures that could not be queued.
    pub encoding_failures: Vec<(
        ExpiredTransactionRequest,
        crate::p2p_message::PeerMessageError,
    )>,
    /// Queue failures, paired with the peer that was selected.
    pub failed: Vec<(ExpiredTransactionRequest, u64, PeerRuntimeError)>,
}

/// Outcome of orderly node shutdown. Peer teardown is completed even if
/// stopping the external miner reports an operating-system error.
#[derive(Debug)]
pub struct NodeShutdownReport {
    pub disconnected_peers: Vec<u64>,
    pub miner_cancel_error: Option<std::io::Error>,
    /// Failure to invalidate the active worker snapshot; shutdown still
    /// proceeds, but callers must treat this as an unhealthy shutdown.
    pub work_invalidation_error: Option<crate::work_registry::WorkRegistryError>,
}

impl NodeShutdownReport {
    /// Whether runtime teardown completed without a reported cleanup failure.
    ///
    /// This does not certify durable chainstate flushes: the application owns
    /// storage and must include its own persistence result in process exit status.
    pub fn is_clean(&self) -> bool {
        self.miner_cancel_error.is_none() && self.work_invalidation_error.is_none()
    }
}

#[cfg(test)]
mod node_shutdown_report_tests {
    use super::NodeShutdownReport;

    #[test]
    fn shutdown_is_clean_only_when_all_runtime_cleanup_succeeds() {
        let clean = NodeShutdownReport {
            disconnected_peers: vec![1, 2],
            miner_cancel_error: None,
            work_invalidation_error: None,
        };
        assert!(clean.is_clean());

        let miner_failed = NodeShutdownReport {
            disconnected_peers: vec![],
            miner_cancel_error: Some(std::io::Error::other("worker cleanup failed")),
            work_invalidation_error: None,
        };
        assert!(!miner_failed.is_clean());

        let work_invalidation_failed = NodeShutdownReport {
            disconnected_peers: vec![],
            miner_cancel_error: None,
            work_invalidation_error: Some(crate::work_registry::WorkRegistryError::NoActiveJob),
        };
        assert!(!work_invalidation_failed.is_clean());
    }
}

/// Result of attempting one bounded write on each registered peer socket.
#[derive(Debug, Default)]
pub struct PeerFlushReport {
    /// Bytes accepted by the operating system, keyed by peer ID.
    pub bytes_written: Vec<(u64, usize)>,
    /// Per-peer write errors. WouldBlock is retryable and does not imply disconnect.
    pub failed_peers: Vec<(u64, NodeRuntimeError)>,
}

/// One bounded node event-loop pass across currently registered peers.
#[derive(Debug, Default)]
pub struct PeerPollReport {
    /// Successfully read and dispatched peer batches.
    pub peer_reads: Vec<(u64, PeerReadDispatchReport)>,
    /// Peers whose nonblocking read had no data available; this is normal.
    pub read_would_block: Vec<u64>,
    /// Per-peer read/dispatch failures other than a normal nonblocking read miss.
    pub read_failures: Vec<(u64, NodeRuntimeError)>,
    /// Results of one bounded output flush attempt per peer.
    pub flush: PeerFlushReport,
}

/// Consensus and resource limits for one node-owned network polling cycle.
///
/// Peer identity/handshake construction, outbound candidate discovery, and
/// scheduling remain the caller's responsibility; this groups the stable
/// per-cycle service limits so a process loop does not need a long argument list.
#[derive(Clone, Copy, Debug)]
pub struct NodeNetworkPollConfig {
    pub max_block_bytes: usize,
    pub max_block_response_bytes: usize,
    pub block_limits: BlockEncodingLimits,
    pub download_limits: BlockDownloadLimits,
    pub transaction_limits: TransactionEncodingLimits,
    pub max_transaction_bytes: usize,
    pub max_request_entries: usize,
    pub max_transaction_response_bytes: usize,
    pub adjusted_time: u64,
    pub handshake_timeout: Duration,
    pub idle_timeout: Duration,
    pub transaction_request_timeout: Duration,
}

impl NodeNetworkPollConfig {
    /// Tighten caller-selected network polling limits to an admitted profile.
    ///
    /// Operational limits may be stricter than the profile, but can never
    /// permit block or transaction decoding beyond the profile's ceilings.
    /// Request-rate, timeout, and aggregate response budgets remain explicit
    /// node policy inputs rather than being inferred from consensus limits.
    pub fn apply_approved_profile_resource_limits(
        &mut self,
        profile: crate::network_profile_limits::ProfileResourceLimits,
    ) -> Result<(), crate::network_profile_limits::ProfileResourceLimitError> {
        let (profile_block, profile_transaction) = profile.runtime_limits()?;

        self.max_block_bytes = self.max_block_bytes.min(profile_block.max_block_bytes);
        self.max_block_response_bytes =
            self.max_block_response_bytes.min(profile_block.max_block_bytes);
        self.block_limits.max_block_bytes =
            self.block_limits.max_block_bytes.min(profile_block.max_block_bytes);
        self.block_limits.max_transactions =
            self.block_limits.max_transactions.min(profile_block.max_transactions);
        self.block_limits.max_transaction_bytes =
            self.block_limits.max_transaction_bytes.min(profile_block.max_transaction_bytes);
        self.transaction_limits.max_encoded_bytes = self
            .transaction_limits
            .max_encoded_bytes
            .min(profile_transaction.max_encoded_bytes);
        self.transaction_limits.max_inputs = self
            .transaction_limits
            .max_inputs
            .min(profile_transaction.max_inputs);
        self.transaction_limits.max_outputs = self
            .transaction_limits
            .max_outputs
            .min(profile_transaction.max_outputs);
        self.transaction_limits.max_locking_script_bytes = self
            .transaction_limits
            .max_locking_script_bytes
            .min(profile_transaction.max_locking_script_bytes);
        self.transaction_limits.max_unlocking_data_bytes = self
            .transaction_limits
            .max_unlocking_data_bytes
            .min(profile_transaction.max_unlocking_data_bytes);
        self.max_transaction_bytes = self
            .max_transaction_bytes
            .min(profile_transaction.max_encoded_bytes);
        Ok(())
    }
}

#[cfg(test)]
mod node_network_poll_profile_limit_tests {
    use super::NodeNetworkPollConfig;
    use crate::block::BlockEncodingLimits;
    use crate::block_sync::BlockDownloadLimits;
    use crate::network_profile_limits::{
        ApprovedProfileRuntimeConfig, ProfileDifficultyParams, ProfileGenesisData,
        ProfileResourceLimits, ProfileTimestampParams,
    };
    use crate::transaction_hash::TransactionEncodingLimits;
    use std::time::Duration;

    fn profile() -> ApprovedProfileRuntimeConfig {
        ApprovedProfileRuntimeConfig {
            network: "test".into(),
            network_id: [1; 16],
            genesis_block_hash: [2; 32],
            genesis: ProfileGenesisData {
                serialized_header: [0; crate::header::BLOCK_HEADER_SIZE],
                serialized_transaction: vec![1],
                transaction_id: [3; 32],
            },
            resource_limits: ProfileResourceLimits {
                max_block_bytes: 4096,
                max_transaction_bytes: 1024,
                max_transactions_per_block: 16,
                max_inputs_per_transaction: 8,
                max_outputs_per_transaction: 9,
                max_coinbase_transaction_bytes: 512,
                max_locking_script_bytes: 128,
                max_unlocking_data_bytes: 256,
            },
            difficulty: ProfileDifficultyParams {
                network_pow_limit: [0xff; 32],
                retarget_interval: 10,
                target_timespan_seconds: 100,
                max_timespan_factor: 4,
            },
            timestamps: ProfileTimestampParams {
                median_time_past_window_blocks: 11,
                future_time_allowance_seconds: 7200,
            },
        }
    }

    fn poll_config() -> NodeNetworkPollConfig {
        NodeNetworkPollConfig {
            max_block_bytes: 8192,
            max_block_response_bytes: 16384,
            block_limits: BlockEncodingLimits {
                max_block_bytes: 8192,
                max_transactions: 32,
                max_transaction_bytes: 2048,
            },
            download_limits: BlockDownloadLimits::default(),
            transaction_limits: TransactionEncodingLimits {
                max_encoded_bytes: 2048,
                max_inputs: 32,
                max_outputs: 32,
                max_locking_script_bytes: 512,
                max_unlocking_data_bytes: 512,
            },
            max_transaction_bytes: 2048,
            max_request_entries: 64,
            max_transaction_response_bytes: 8192,
            adjusted_time: 1,
            handshake_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(60),
            transaction_request_timeout: Duration::from_secs(30),
        }
    }

    #[test]
    fn profile_application_tightens_all_block_and_transaction_decode_limits() {
        let mut config = poll_config();
        config.apply_approved_profile_resource_limits(profile().resource_limits).unwrap();

        assert_eq!(config.max_block_bytes, 4096);
        assert_eq!(config.max_block_response_bytes, 4096);
        assert_eq!(config.block_limits.max_block_bytes, 4096);
        assert_eq!(config.block_limits.max_transactions, 16);
        assert_eq!(config.block_limits.max_transaction_bytes, 1024);
        assert_eq!(config.max_transaction_bytes, 1024);
        assert_eq!(config.transaction_limits.max_encoded_bytes, 1024);
        assert_eq!(config.transaction_limits.max_inputs, 8);
        assert_eq!(config.transaction_limits.max_outputs, 9);
        assert_eq!(config.transaction_limits.max_locking_script_bytes, 128);
        assert_eq!(config.transaction_limits.max_unlocking_data_bytes, 256);
    }

    #[test]
    fn profile_application_preserves_stricter_operator_limits() {
        let mut config = poll_config();
        config.max_block_bytes = 2048;
        config.block_limits.max_transactions = 4;
        config.transaction_limits.max_inputs = 2;
        config.apply_approved_profile_resource_limits(profile().resource_limits).unwrap();

        assert_eq!(config.max_block_bytes, 2048);
        assert_eq!(config.block_limits.max_transactions, 4);
        assert_eq!(config.transaction_limits.max_inputs, 2);
    }
}

/// Aggregate outcome of one bounded node network polling cycle.
#[derive(Debug, Default)]
pub struct NodeNetworkPollReport {
    pub accepted_inbound: crate::p2p_runtime::InboundAcceptReport,
    pub connected_outbound: crate::p2p_runtime::OutboundConnectReport,
    pub expired_peers: Vec<u64>,
    pub transaction_retries: TransactionRequestRetryReport,
    pub peers: PeerPollReport,
    /// A nonblocking miner result poll, present only while a worker is owned.
    pub external_miner: Option<Result<ExternalMinerPoll, NodeRuntimeError>>,
}

/// Outcome of polling the node-owned external miner process.
#[derive(Debug)]
pub enum ExternalMinerPoll {
    Running,
    WorkerFailed(String),
    TimeBudgetReached { job_id: u64, attempts: u64 },
    Exhausted,
    Accepted(AcceptedMinerBlock, Vec<[u8; 32]>),
}

/// Result of advancing an exhausted external-miner batch on the same template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalMinerContinuation {
    Continued { job_id: u64, next_nonce: u64 },
    NonceSpaceExhausted,
}

/// Node-owned inputs required to rebuild a fresh coinbase after nonce-space exhaustion.
#[derive(Clone)]
struct ExternalMinerRolloverPolicy {
    payout_script: Vec<u8>,
    max_transaction_bytes: usize,
    timestamp: u64,
    adjusted_time: u64,
    max_attempts: u64,
    extra_nonce: u64,
}

/// Prepare the next coinbase/work snapshot without publishing it. Keeping
/// preparation separate lets the rollover path validate the complete new
/// template before replacing the active job.
fn build_external_miner_rollover_work(
    chainstate: &NodeChainstate,
    mempool: &Mempool,
    policy: &ExternalMinerRolloverPolicy,
    next_job_id: u64,
    adjusted_time: u64,
) -> Result<Option<(MiningWork, Vec<Transaction>, ExternalMinerRolloverPolicy)>, MiningServiceError>
{
    let Some(extra_nonce) = policy.extra_nonce.checked_add(1) else {
        return Ok(None);
    };
    let mut next_policy = policy.clone();
    next_policy.extra_nonce = extra_nonce;
    next_policy.adjusted_time = adjusted_time.max(policy.adjusted_time);
    let (work, transactions) = build_active_mempool_work_with_extra_nonce(
        chainstate,
        mempool,
        next_policy.payout_script.clone(),
        next_policy.extra_nonce,
        next_policy.max_transaction_bytes,
        next_policy.timestamp,
        next_policy.adjusted_time,
        next_job_id,
        next_policy.max_attempts,
    )?;
    Ok(Some((work, transactions, next_policy)))
}

/// The in-process integration point for the network-facing node services.
///
/// Owns one proof-of-work engine, recovered chainstate, transaction pool, and
/// TCP peer runtime. It intentionally does not choose genesis data, consensus
/// parameters, storage paths, or a process/event-loop policy.
pub struct NodeRuntime<E: PowEngine> {
    engine: E,
    // When present, this lock is held for the complete runtime lifetime.
    _data_dir_lock: Option<crate::node_data_dir::NodeDataDirLock>,
    chainstate: NodeChainstate,
    mempool: Mempool,
    peers: PeerTcpRuntime,
    relay_cache: TransactionRelayCache,
    pending_requests: PendingTransactionRequests,
    pending_block_requests: PendingBlockRequests,
    mining_registry: NodeWorkRegistry,
    mining_coordinator: MiningJobCoordinator,
    active_mining_transactions: Vec<Transaction>,
    last_miner_exhaustion: Option<(u64, u64)>,
    last_miner_time_budget: Option<(u64, u64)>,
    external_miner_rollover: Option<ExternalMinerRolloverPolicy>,
    in_process_mining_rollover: Option<ExternalMinerRolloverPolicy>,
    external_miner: crate::miner_process::MinerProcessSupervisor,
}

/// Results from reading and dispatching one peer socket read.
///
/// Block responses are retained for the caller because admission requires the
/// original request and network consensus context. Other dispatch failures
/// retain their original messages for policy or diagnostics.
#[derive(Debug, Default)]
pub struct PeerReadDispatchReport {
    pub outcomes: Vec<PeerApplicationMessageOutcome>,
    pub block_responses: Vec<PeerMessage>,
    pub unhandled_messages: Vec<(PeerMessage, NodeRuntimeError)>,
}

impl<E: PowEngine> NodeRuntime<E> {
    pub fn new(
        engine: E,
        chainstate: NodeChainstate,
        mempool: Mempool,
        peers: PeerTcpRuntime,
    ) -> Self {
        let resource_budget = peers.peer_manager().resource_budget();
        Self {
            engine,
            _data_dir_lock: None,
            chainstate,
            mempool,
            peers,
            relay_cache: TransactionRelayCache::default(),
            pending_requests: PendingTransactionRequests::new_with_resource_budget(
                PENDING_TRANSACTION_REQUEST_CAPACITY,
                resource_budget.clone(),
            ),
            pending_block_requests: PendingBlockRequests::new_with_resource_budget(
                128,
                resource_budget,
            ),
            mining_registry: NodeWorkRegistry::default(),
            mining_coordinator: MiningJobCoordinator::default(),
            active_mining_transactions: Vec::new(),
            last_miner_exhaustion: None,
            last_miner_time_budget: None,
            external_miner_rollover: None,
            in_process_mining_rollover: None,
            external_miner: crate::miner_process::MinerProcessSupervisor::default(),
        }
    }

    /// Construct a runtime from successfully recovered, exclusively locked state.
    ///
    /// The data-directory lock moves into the runtime and remains held until
    /// the runtime is dropped. This prevents a second process from opening the
    /// same chainstate while network or mining services still use it.
    pub fn new_with_locked_chainstate<R>(
        engine: E,
        recovered: R,
        mempool: Mempool,
        peers: PeerTcpRuntime,
    ) -> Self
    where
        R: Into<crate::approved_profile_recovery::LockedApprovedProfileChainstate>,
    {
        let (data_dir_lock, chainstate) = recovered.into().into_parts();
        let mut runtime = Self::new(engine, chainstate, mempool, peers);
        runtime._data_dir_lock = Some(data_dir_lock);
        runtime
    }

    /// Scan one batch and rebuild the coinbase/template only after the
    /// complete u64 nonce space is consumed. Ordinary batch boundaries and
    /// CPU-budget stops leave the existing job available for explicit resume.
    ///
    /// The nested result keeps proof-of-work engine failures distinct from
    /// runtime/template-publication failures.
    pub fn scan_mining_job_batch_with_rollover(
        &mut self,
        job: &MiningJob,
        max_attempts: u64,
        next_job_id: u64,
        config: &crate::node_config::NodeConfig,
    ) -> Result<Result<(crate::miner::MiningBatchOutcome, Option<MiningJob>), E::Error>, NodeRuntimeError> {
        let active = self.mining_registry.active_work()
            .map_err(|error| NodeRuntimeError::Mining(MiningServiceError::Registry(error)))?;
        if !job.matches_work(&active) || job.is_cancelled() {
            return Err(NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::Candidate(
                    crate::candidate_validation::CandidateValidationError::StaleJob,
                ),
            )));
        }
        let outcome = match job.scan_batch_with_node_config(&self.engine, max_attempts, config) {
            Ok(outcome) => outcome,
            Err(error) => return Ok(Err(error)),
        };
        if !matches!(outcome, crate::miner::MiningBatchOutcome::Exhausted { .. })
            || !job.nonce_space_exhausted()
        {
            return Ok(Ok((outcome, None)));
        }
        let Some(policy) = self.in_process_mining_rollover.clone() else {
            return Ok(Ok((outcome, None)));
        };
        let Some((work, transactions, next_policy)) = build_external_miner_rollover_work(
            &self.chainstate, &self.mempool, &policy, next_job_id, policy.adjusted_time,
        ).map_err(|error| NodeRuntimeError::Mining(error))? else {
            self.mining_registry.invalidate()
                .map_err(|error| NodeRuntimeError::Mining(MiningServiceError::Registry(error)))?;
            self.mining_coordinator.cancel_active();
            self.active_mining_transactions.clear();
            self.in_process_mining_rollover = None;
            return Ok(Ok((outcome, None)));
        };
        let replacement = self.publish_mining_work_snapshot(&work, transactions)?;
        self.in_process_mining_rollover = Some(next_policy);
        Ok(Ok((outcome, Some(replacement))))
    }

    /// Scan one in-process mining batch using the node's configured thread CPU-time ceiling. The miner's CPU use is measured
    /// independently of peer I/O and other node work.
    pub fn scan_mining_job_batch_with_config(
        &self,
        job: &MiningJob,
        max_attempts: u64,
        config: &crate::node_config::NodeConfig,
    ) -> Result<crate::miner::MiningBatchOutcome, E::Error> {
        job.scan_batch_with_node_config(&self.engine, max_attempts, config)
    }

    /// Build consensus-derived work from the active chain and mempool, then
    /// publish it to the candidate validator and local nonce-scanning coordinator.
    /// The payout script and resource/time budgets are node policy inputs.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_mining_work(
        &mut self,
        payout_script: Vec<u8>,
        max_transaction_bytes: usize,
        timestamp: u64,
        adjusted_time: u64,
        job_id: u64,
        max_attempts: u64,
    ) -> Result<(MiningWork, MiningJob), NodeRuntimeError> {
        let rollover_payout_script = payout_script.clone();
        let (work, transactions) = build_active_mempool_work(
            &self.chainstate,
            &self.mempool,
            payout_script,
            max_transaction_bytes,
            timestamp,
            adjusted_time,
            job_id,
            max_attempts,
        )
        .map_err(NodeRuntimeError::Mining)?;
        let job = self.publish_mining_work_snapshot(&work, transactions)?;
        self.in_process_mining_rollover = Some(ExternalMinerRolloverPolicy {
            payout_script: rollover_payout_script,
            max_transaction_bytes,
            timestamp,
            adjusted_time,
            max_attempts,
            extra_nonce: 0,
        });
        Ok((work, job))
    }

    /// Publish a fully constructed work snapshot after all fallible preparation
    /// (including optional wire encoding) has completed.
    fn publish_mining_work_snapshot(
        &mut self,
        work: &MiningWork,
        transactions: Vec<Transaction>,
    ) -> Result<MiningJob, NodeRuntimeError> {
        // Do not publish replacement work while an old worker may still be running.
        self.external_miner
            .cancel()
            .map_err(NodeRuntimeError::MinerProcess)?;
        self.mining_registry
            .publish(work.clone())
            .map_err(|error| NodeRuntimeError::Mining(MiningServiceError::Registry(error)))?;
        let job = match self.mining_coordinator.start_job(
            work.key.clone(),
            work.header.clone(),
            work.pow_limit,
        ) {
            Ok(job) => job,
            Err(error) => {
                let _ = self.mining_registry.invalidate();
                self.mining_coordinator.cancel_active();
                return Err(NodeRuntimeError::MiningCoordinator(error));
            }
        };
        self.active_mining_transactions = transactions;
        self.last_miner_exhaustion = None;
        self.last_miner_time_budget = None;
        self.external_miner_rollover = None;
        self.in_process_mining_rollover = None;
        Ok(job)
    }

    /// Build and publish a mining job, returning the bounded work frame
    /// consumed by the standalone `spnd-miner-worker` process.
    ///
    /// Work is still derived from the active chain and mempool by the existing
    /// trusted template builder. The worker receives only a serialized job;
    /// its returned result must come back through
    /// `accept_miner_worker_result_frame` for full node-side validation.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_mining_work_frame(
        &mut self,
        payout_script: Vec<u8>,
        max_transaction_bytes: usize,
        timestamp: u64,
        adjusted_time: u64,
        job_id: u64,
        max_attempts: u64,
    ) -> Result<(Vec<u8>, MiningJob), NodeRuntimeError> {
        self.publish_mining_work_frame_at_nonce(
            payout_script,
            max_transaction_bytes,
            timestamp,
            adjusted_time,
            job_id,
            0,
            max_attempts,
        )
    }

    /// Publish mining work beginning at a caller-selected nonce cursor.
    ///
    /// This supports resuming a persisted or externally managed nonce range.
    /// The cursor is part of the node-owned active snapshot, not merely a
    /// worker-side frame override, so exhaustion accounting remains exact.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_mining_work_frame_at_nonce(
        &mut self,
        payout_script: Vec<u8>,
        max_transaction_bytes: usize,
        timestamp: u64,
        adjusted_time: u64,
        job_id: u64,
        starting_nonce: u64,
        max_attempts: u64,
    ) -> Result<(Vec<u8>, MiningJob), NodeRuntimeError> {
        if max_attempts == 0 {
            return Err(NodeRuntimeError::WorkProtocol(
                crate::work_protocol::ProtocolError::InvalidAttemptBudget,
            ));
        }
        let rollover_payout_script = payout_script.clone();
        let (mut work, transactions) = build_active_mempool_work(
            &self.chainstate,
            &self.mempool,
            payout_script,
            max_transaction_bytes,
            timestamp,
            adjusted_time,
            job_id,
            max_attempts,
        )
        .map_err(NodeRuntimeError::Mining)?;
        work.header.nonce = starting_nonce;
        let frame =
            crate::work_protocol::encode_work(&work).map_err(NodeRuntimeError::WorkProtocol)?;
        let job = self.publish_mining_work_snapshot(&work, transactions)?;
        self.external_miner_rollover = Some(ExternalMinerRolloverPolicy {
            payout_script: rollover_payout_script,
            max_transaction_bytes,
            timestamp,
            adjusted_time,
            max_attempts,
            extra_nonce: 0,
        });
        Ok((frame, job))
    }

    /// Start the external worker using a work frame just returned by
    /// `publish_mining_work_frame`. Starting replacement work kills and reaps
    /// the previous worker before launching the new process.
    pub fn start_external_miner(
        &mut self,
        executable: &Path,
        work_frame: &[u8],
        full_memory: bool,
    ) -> std::io::Result<()> {
        self.external_miner
            .start(executable, work_frame, full_memory)
    }

    /// Start a persistent external miner. The first work frame is sent
    /// immediately; subsequent frames can be queued with send_external_miner_work_frame.
    pub fn start_external_miner_persistent(
        &mut self,
        executable: &Path,
        work_frame: &[u8],
        full_memory: bool,
    ) -> std::io::Result<()> {
        self.external_miner
            .start_persistent(executable, work_frame, full_memory)
    }

    /// Start a one-shot worker using the node's configured CPU-time budget.
    pub fn start_external_miner_with_config(
        &mut self,
        executable: &Path,
        work_frame: &[u8],
        full_memory: bool,
        config: &crate::node_config::NodeConfig,
    ) -> std::io::Result<()> {
        self.external_miner.start_with_cpu_budget(
            executable, work_frame, full_memory, config.mining_cpu_budget(),
        )
    }

    /// Start a persistent worker using the node's configured process CPU-time
    /// budget. The worker measures CPU consumed by its mining process.
    pub fn start_external_miner_persistent_with_config(
        &mut self,
        executable: &Path,
        work_frame: &[u8],
        full_memory: bool,
        config: &crate::node_config::NodeConfig,
    ) -> std::io::Result<()> {
        self.external_miner.start_persistent_with_cpu_budget(
            executable, work_frame, full_memory, config.mining_cpu_budget(),
        )
    }

    /// Submit a later node-published work frame to the persistent worker.
    /// The caller must publish the corresponding registry snapshot first so
    /// any result is checked against the currently active job.
    pub fn send_external_miner_work_frame(&mut self, work_frame: &[u8]) -> std::io::Result<()> {
        self.external_miner.send_work_frame(work_frame)
    }

    /// Poll the external worker without blocking the node event loop. Candidate
    /// results are immediately passed through full NodeRuntime validation.
    pub fn poll_external_miner(
        &mut self,
        adjusted_time: u64,
    ) -> Result<ExternalMinerPoll, NodeRuntimeError> {
        match self.external_miner.poll() {
            crate::miner_process::WorkerPoll::Running => Ok(ExternalMinerPoll::Running),
            crate::miner_process::WorkerPoll::Failed(error) => {
                Ok(ExternalMinerPoll::WorkerFailed(error))
            }
            crate::miner_process::WorkerPoll::Result(frame) => {
                match self.accept_miner_worker_result_frame(&frame, adjusted_time) {
                    Ok(Some((accepted, dropped))) => Ok(ExternalMinerPoll::Accepted(accepted, dropped)),
                    Ok(None) => Ok(ExternalMinerPoll::Exhausted),
                    Err(NodeRuntimeError::MinerTimeBudgetReached { job_id, attempts }) => {
                        self.last_miner_time_budget = Some((job_id, attempts));
                        Ok(ExternalMinerPoll::TimeBudgetReached { job_id, attempts })
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    /// Resume a time-budget-limited batch at the first nonce not yet attempted.
    ///
    /// Unlike exhaustion continuation, this keeps the same coinbase/template
    /// and does not invoke nonce-space rollover. The remaining attempt budget
    /// is reduced by the worker's validated progress report.
    pub fn continue_external_miner_after_time_budget(
        &mut self,
        next_job_id: u64,
    ) -> Result<ExternalMinerContinuation, NodeRuntimeError> {
        let (previous_job_id, attempts) = self.last_miner_time_budget.ok_or_else(|| {
            NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::InvalidExhaustionReport,
            ))
        })?;
        if !self.external_miner.is_persistent_active() {
            return Err(NodeRuntimeError::MinerProcess(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "time-budget continuation requires an active persistent miner",
            )));
        }
        let mut next_work = self.mining_registry.active_work().map_err(|error| {
            NodeRuntimeError::Mining(MiningServiceError::Registry(error))
        })?;
        if next_work.job_id != previous_job_id {
            return Err(NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::InvalidExhaustionReport,
            )));
        }
        let Some(next_nonce) = next_nonce_after_exhausted_batch(next_work.header.nonce, attempts) else {
            return Err(NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::InvalidExhaustionReport,
            )));
        };
        next_work.job_id = next_job_id;
        next_work.header.nonce = next_nonce;
        next_work.max_attempts = next_work.max_attempts.checked_sub(attempts).ok_or_else(|| {
            NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::InvalidExhaustionReport,
            ))
        })?;
        let frame = crate::work_protocol::encode_work(&next_work)
            .map_err(NodeRuntimeError::WorkProtocol)?;
        self.mining_registry
            .replace_partial(previous_job_id, attempts, next_work.clone())
            .map_err(|error| NodeRuntimeError::Mining(MiningServiceError::Registry(error)))?;
        if let Err(error) = self.mining_coordinator.start_job(
            next_work.key.clone(),
            next_work.header.clone(),
            next_work.pow_limit,
        ) {
            let _ = self.mining_registry.invalidate();
            self.mining_coordinator.cancel_active();
            self.active_mining_transactions.clear();
            self.last_miner_time_budget = None;
            let _ = self.external_miner.cancel();
            return Err(NodeRuntimeError::MiningCoordinator(error));
        }
        if let Err(error) = self.external_miner.send_work_frame(&frame) {
            let _ = self.mining_registry.invalidate();
            self.mining_coordinator.cancel_active();
            self.active_mining_transactions.clear();
            self.last_miner_time_budget = None;
            let _ = self.external_miner.cancel();
            return Err(NodeRuntimeError::MinerProcess(error));
        }
        self.last_miner_time_budget = None;
        Ok(ExternalMinerContinuation::Continued {
            job_id: next_job_id,
            next_nonce,
        })
    }

    /// Continue a validated exhausted batch without restarting the persistent worker.
    /// The next job retains the exact key, target, header template and transaction body;
    /// only the job ID and starting nonce change. Returns NonceSpaceExhausted when
    /// the previous batch consumed the final available nonce and the node
    /// has no remaining coinbase extra-nonce space.
    pub fn continue_external_miner_after_exhaustion(
        &mut self,
        next_job_id: u64,
    ) -> Result<ExternalMinerContinuation, NodeRuntimeError> {
        let (exhausted_job_id, attempts) = self.last_miner_exhaustion.ok_or_else(|| {
            NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::InvalidExhaustionReport,
            ))
        })?;
        if !self.external_miner.is_persistent_active() {
            return Err(NodeRuntimeError::MinerProcess(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "nonce-batch continuation requires an active persistent miner",
            )));
        }
        let mut next_work = self
            .mining_registry
            .active_work()
            .map_err(|error| NodeRuntimeError::Mining(MiningServiceError::Registry(error)))?;
        if next_work.job_id != exhausted_job_id {
            return Err(NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::InvalidExhaustionReport,
            )));
        }
        let next_nonce = match next_nonce_after_exhausted_batch(next_work.header.nonce, attempts) {
            Some(nonce) => nonce,
            None => {
                if let Some(policy) = self.external_miner_rollover.as_ref() {
                    return self.rollover_external_miner_after_nonce_exhaustion(
                        next_job_id,
                        policy.adjusted_time,
                    );
                }
                self.mining_registry.invalidate().map_err(|error| {
                    NodeRuntimeError::Mining(MiningServiceError::Registry(error))
                })?;
                self.mining_coordinator.cancel_active();
                self.active_mining_transactions.clear();
                self.last_miner_exhaustion = None;
                self.last_miner_time_budget = None;
                self.external_miner
                    .cancel()
                    .map_err(NodeRuntimeError::MinerProcess)?;
                return Ok(ExternalMinerContinuation::NonceSpaceExhausted);
            }
        };
        next_work.job_id = next_job_id;
        next_work.header.nonce = next_nonce;
        let frame = crate::work_protocol::encode_work(&next_work)
            .map_err(NodeRuntimeError::WorkProtocol)?;
        self.mining_registry
            .replace_exhausted(exhausted_job_id, attempts, next_work.clone())
            .map_err(|error| NodeRuntimeError::Mining(MiningServiceError::Registry(error)))?;
        if let Err(error) = self.mining_coordinator.start_job(
            next_work.key.clone(),
            next_work.header.clone(),
            next_work.pow_limit,
        ) {
            let _ = self.mining_registry.invalidate();
            self.mining_coordinator.cancel_active();
            self.active_mining_transactions.clear();
            self.last_miner_exhaustion = None;
            self.last_miner_time_budget = None;
            let _ = self.external_miner.cancel();
            return Err(NodeRuntimeError::MiningCoordinator(error));
        }
        if let Err(error) = self.external_miner.send_work_frame(&frame) {
            let _ = self.mining_registry.invalidate();
            self.mining_coordinator.cancel_active();
            self.active_mining_transactions.clear();
            self.last_miner_exhaustion = None;
            self.last_miner_time_budget = None;
            let _ = self.external_miner.cancel();
            return Err(NodeRuntimeError::MinerProcess(error));
        }
        self.last_miner_exhaustion = None;
        Ok(ExternalMinerContinuation::Continued {
            job_id: next_job_id,
            next_nonce,
        })
    }

    /// Rebuild the coinbase with the next node-owned extra nonce after the
    /// complete u64 header-nonce space has been exhausted. The replacement
    /// work is fully built and encoded before publication; publishing it
    /// atomically makes the previous job stale before the worker receives it.
    pub fn rollover_external_miner_after_nonce_exhaustion(
        &mut self,
        next_job_id: u64,
        adjusted_time: u64,
    ) -> Result<ExternalMinerContinuation, NodeRuntimeError> {
        let (exhausted_job_id, attempts) = self.last_miner_exhaustion.ok_or_else(|| {
            NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::InvalidExhaustionReport,
            ))
        })?;
        if !self.external_miner.is_persistent_active() {
            return Err(NodeRuntimeError::MinerProcess(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "coinbase rollover requires an active persistent miner",
            )));
        }
        let active = self
            .mining_registry
            .active_work()
            .map_err(|error| NodeRuntimeError::Mining(MiningServiceError::Registry(error)))?;
        if active.job_id != exhausted_job_id
            || next_nonce_after_exhausted_batch(active.header.nonce, attempts).is_some()
        {
            return Err(NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::InvalidExhaustionReport,
            )));
        }
        let mut policy = self.external_miner_rollover.clone().ok_or_else(|| {
            NodeRuntimeError::MinerProcess(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "no retained template policy is available for coinbase rollover",
            ))
        })?;
        let Some((work, transactions, next_policy)) = build_external_miner_rollover_work(
            &self.chainstate,
            &self.mempool,
            &policy,
            next_job_id,
            adjusted_time,
        )
        .map_err(NodeRuntimeError::Mining)?
        else {
            self.mining_registry
                .invalidate()
                .map_err(|error| NodeRuntimeError::Mining(MiningServiceError::Registry(error)))?;
            self.mining_coordinator.cancel_active();
            self.active_mining_transactions.clear();
            self.last_miner_exhaustion = None;
            self.last_miner_time_budget = None;
            self.external_miner_rollover = None;
            self.external_miner
                .cancel()
                .map_err(NodeRuntimeError::MinerProcess)?;
            return Ok(ExternalMinerContinuation::NonceSpaceExhausted);
        };
        let frame =
            crate::work_protocol::encode_work(&work).map_err(NodeRuntimeError::WorkProtocol)?;

        self.mining_registry
            .replace_exhausted(exhausted_job_id, attempts, work.clone())
            .map_err(|error| NodeRuntimeError::Mining(MiningServiceError::Registry(error)))?;
        if let Err(error) = self.mining_coordinator.start_job(
            work.key.clone(),
            work.header.clone(),
            work.pow_limit,
        ) {
            let _ = self.mining_registry.invalidate();
            self.mining_coordinator.cancel_active();
            self.active_mining_transactions.clear();
            self.last_miner_exhaustion = None;
            self.last_miner_time_budget = None;
            let _ = self.external_miner.cancel();
            return Err(NodeRuntimeError::MiningCoordinator(error));
        }
        self.active_mining_transactions = transactions;
        self.last_miner_exhaustion = None;
        if let Err(error) = self.external_miner.send_work_frame(&frame) {
            let _ = self.mining_registry.invalidate();
            self.mining_coordinator.cancel_active();
            self.active_mining_transactions.clear();
            self.external_miner_rollover = None;
            let _ = self.external_miner.cancel();
            return Err(NodeRuntimeError::MinerProcess(error));
        }
        self.external_miner_rollover = Some(next_policy);
        Ok(ExternalMinerContinuation::Continued {
            job_id: next_job_id,
            next_nonce: 0,
        })
    }

    /// Explicitly stop external mining, for shutdown or operator cancellation.
    pub fn cancel_external_miner(&mut self) -> std::io::Result<()> {
        self.external_miner.cancel()
    }

    /// Revalidate a miner's header and full transaction body against the active
    /// work snapshot and chainstate. A successful commit invalidates stale work
    /// and reconciles the mempool before returning.
    pub fn accept_mined_candidate(
        &mut self,
        candidate: &CandidateBlock,
        adjusted_time: u64,
    ) -> Result<(AcceptedMinerBlock, Vec<[u8; 32]>), NodeRuntimeError> {
        if self.active_mining_transactions.is_empty() {
            return Err(NodeRuntimeError::Mining(MiningServiceError::Registry(
                crate::work_registry::WorkRegistryError::NoActiveJob,
            )));
        }
        let transactions = self.active_mining_transactions.clone();
        let accepted = accept_miner_candidate_with_mempool(
            &mut self.chainstate,
            &self.mining_registry,
            &self.engine,
            candidate,
            &transactions,
            adjusted_time,
            &mut self.mempool,
        )
        .map_err(NodeRuntimeError::Mining)?;
        self.active_mining_transactions.clear();
        self.last_miner_exhaustion = None;
        self.last_miner_time_budget = None;
        self.external_miner_rollover = None;
        self.mining_coordinator.cancel_active();
        let _ = self.external_miner.cancel();
        Ok(accepted)
    }

    /// Decode a candidate frame emitted by the one-shot miner worker and
    /// submit it to the same full candidate-validation path as in-process work.
    ///
    /// The frame is untrusted input: the active job, header, proof of work,
    /// transaction body, and current chainstate are still checked by
    /// `accept_mined_candidate`.
    pub fn accept_mined_candidate_frame(
        &mut self,
        frame: &[u8],
        adjusted_time: u64,
    ) -> Result<(AcceptedMinerBlock, Vec<[u8; 32]>), NodeRuntimeError> {
        let candidate = crate::work_protocol::decode_candidate(frame)
            .map_err(NodeRuntimeError::WorkProtocol)?;
        self.accept_mined_candidate(&candidate, adjusted_time)
    }

    /// Consume a framed worker outcome. Exhausted nonce ranges are reported
    /// without being mistaken for candidate-validation failures; candidate
    /// outcomes still pass through the full active-job and chainstate checks.
    pub fn accept_miner_worker_result_frame(
        &mut self,
        frame: &[u8],
        adjusted_time: u64,
    ) -> Result<Option<(AcceptedMinerBlock, Vec<[u8; 32]>)>, NodeRuntimeError> {
        match crate::work_protocol::decode_worker_result(frame)
            .map_err(NodeRuntimeError::WorkProtocol)?
        {
            crate::work_protocol::WorkerResult::Candidate(candidate) => self
                .accept_mined_candidate(&candidate, adjusted_time)
                .map(Some),
            crate::work_protocol::WorkerResult::Exhausted { job_id, attempts } => {
                self.mining_registry
                    .validate_exhausted(job_id, attempts)
                    .map_err(|error| {
                        NodeRuntimeError::Mining(MiningServiceError::Registry(error))
                    })?;
                if let Some(policy) = self.external_miner_rollover.as_mut() {
                    policy.adjusted_time = policy.adjusted_time.max(adjusted_time);
                }
                self.last_miner_exhaustion = Some((job_id, attempts));
                self.last_miner_time_budget = None;
                Ok(None)
            }
            crate::work_protocol::WorkerResult::TimeBudgetReached { job_id, attempts } => {
                let active = self.mining_registry.active_work().map_err(|error| {
                    NodeRuntimeError::Mining(MiningServiceError::Registry(error))
                })?;
                let available = u128::from(u64::MAX) - u128::from(active.header.nonce) + 1;
                if active.job_id != job_id || attempts == 0
                    || u128::from(attempts) > u128::from(active.max_attempts).min(available)
                {
                    return Err(NodeRuntimeError::Mining(MiningServiceError::Registry(
                        crate::work_registry::WorkRegistryError::InvalidExhaustionReport,
                    )));
                }
                Err(NodeRuntimeError::MinerTimeBudgetReached { job_id, attempts })
            }
        }
    }

    /// Decode a request-bound Blocks response, validate and durably admit each
    /// block in request order, and reconcile the mempool after every commit.
    ///
    /// Only an established peer may supply application data. The caller
    /// supplies the block-ID derivation because it depends on the network's
    /// configured proof-of-work key schedule. A failed later block does not
    /// roll back earlier durable admissions; the pool is reconciled after each
    /// successful one by the admission layer.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_peer_blocks<F>(
        &mut self,
        peer_id: u64,
        request: &BlockBatchRequest,
        message: &PeerMessage,
        response_byte_limit: usize,
        block_limits: BlockEncodingLimits,
        download_limits: BlockDownloadLimits,
        transaction_limits: TransactionEncodingLimits,
        adjusted_time: u64,
        block_id: F,
    ) -> Result<
        (
            Vec<crate::p2p_sync_admission::BlockAdmission>,
            Vec<[u8; 32]>,
        ),
        NodeRuntimeError,
    >
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
    {
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }
        if let Some(pending_ids) = self.pending_block_requests.get(peer_id) {
            if pending_ids != request.block_ids.as_slice() {
                return Err(NodeRuntimeError::BlocksRequireRequestContext);
            }
        }

        // Charge one validation unit per requested block before allocating decoded
        // block/transaction objects. The lease remains held through consensus and
        // chainstate admission, then releases on every return path.
        let _validation_reservation = BlockValidationReservation::acquire(
            self.peers.peer_manager().resource_budget(),
            request.block_ids.len(),
        )
        .map_err(NodeRuntimeError::ResourceBudget)?;

        let blocks = self
            .peers
            .decode_blocks_response(
                peer_id,
                request,
                message,
                response_byte_limit,
                block_limits,
                download_limits,
                &block_id,
            )
            .map_err(NodeRuntimeError::Peer)?;
        let decoded = self
            .peers
            .decode_block_transactions(peer_id, &blocks, transaction_limits)
            .map_err(NodeRuntimeError::Peer)?;

        let previous_tip = self.chainstate.active_tip().hash;
        let admission_result = crate::p2p_sync_admission::admit_decoded_batch_with_mempool(
            &mut self.chainstate,
            &self.engine,
            &blocks,
            &decoded,
            adjusted_time,
            &mut self.mempool,
        );
        if self.chainstate.active_tip().hash != previous_tip {
            let _ = self.mining_registry.invalidate();
            self.mining_coordinator.cancel_active();
            let _ = self.external_miner.cancel();
            self.active_mining_transactions.clear();
            self.last_miner_exhaustion = None;
            self.last_miner_time_budget = None;
            self.external_miner_rollover = None;
        }
        let admitted = admission_result.map_err(NodeRuntimeError::Admission)?;
        let received_ids: Vec<[u8; 32]> = blocks.iter().map(&block_id).collect();
        self.pending_block_requests
            .complete_blocks(peer_id, &received_ids);
        Ok(admitted)
    }

    /// Reserve process-wide request capacity, queue GetBlocks, then commit tracking.
    ///
    /// If encoding or queueing fails, the reservation is dropped and its shared
    /// outstanding-request unit is returned without sending an untracked request.
    pub fn request_peer_blocks(
        &mut self,
        peer_id: u64,
        request: &BlockBatchRequest,
    ) -> Result<(), NodeRuntimeError> {
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }

        // Validate and encode before consuming scarce process-wide capacity.
        let message = PeerMessage::get_blocks(&crate::p2p_getblocks::GetBlocksPayload {
            block_ids: request.block_ids.clone(),
        })
        .map_err(NodeRuntimeError::TransactionMessage)?;

        let reservation = self
            .pending_block_requests
            .reserve_request(peer_id)
            .ok_or(NodeRuntimeError::BlocksRequireRequestContext)?;

        self.peers
            .queue_message(peer_id, &message)
            .map_err(NodeRuntimeError::Peer)?;

        if !self.pending_block_requests.record_queued_reserved(
            peer_id,
            &request.block_ids,
            Instant::now(),
            reservation,
        ) {
            return Err(NodeRuntimeError::BlocksRequireRequestContext);
        }
        Ok(())
    }

    /// Admit a Blocks frame using the exact request currently tracked for this peer.
    ///
    /// A response from an unrequested peer, or without an outstanding request, is
    /// rejected. Partial responses retain the omitted IDs in the tracker so the
    /// caller can retry them after this method returns.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_pending_peer_blocks<F>(
        &mut self,
        peer_id: u64,
        message: &PeerMessage,
        response_byte_limit: usize,
        block_limits: BlockEncodingLimits,
        download_limits: BlockDownloadLimits,
        transaction_limits: TransactionEncodingLimits,
        adjusted_time: u64,
        block_id: F,
    ) -> Result<
        (
            Vec<crate::p2p_sync_admission::BlockAdmission>,
            Vec<[u8; 32]>,
        ),
        NodeRuntimeError,
    >
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
    {
        let block_ids = self
            .pending_block_requests
            .get(peer_id)
            .ok_or(NodeRuntimeError::BlocksRequireRequestContext)?
            .to_vec();
        let request = BlockBatchRequest { block_ids };
        self.admit_peer_blocks(
            peer_id,
            &request,
            message,
            response_byte_limit,
            block_limits,
            download_limits,
            transaction_limits,
            adjusted_time,
            block_id,
        )
    }

    /// Inspect the outstanding block IDs for a peer without consuming them.
    pub fn pending_peer_block_ids(&self, peer_id: u64) -> Option<&[[u8; 32]]> {
        self.pending_block_requests.get(peer_id)
    }

    /// Expire outstanding block requests so the caller can retry them elsewhere.
    pub fn expire_block_requests(
        &mut self,
        now: Instant,
        timeout: Duration,
    ) -> Vec<ExpiredBlockRequest> {
        self.pending_block_requests.expire(now, timeout)
    }

    /// Serve a peer's GetBlocks request from the durable block store.
    ///
    /// The response is queued on the peer's bounded write queue; the caller
    /// remains responsible for flushing socket output. Storage and response
    /// byte limits are supplied by the application configuration.
    pub fn handle_peer_getblocks_message(
        &mut self,
        peer_id: u64,
        message: &PeerMessage,
        store: &BlockStore,
        max_block_bytes: usize,
        max_response_bytes: usize,
    ) -> Result<(), NodeRuntimeError> {
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }
        self.peers
            .handle_getblocks_message(peer_id, message, store, max_block_bytes, max_response_bytes)
            .map_err(NodeRuntimeError::Peer)
    }

    /// Admit a decoded transaction received from an established peer.
    ///
    /// Wire decoding, message-size enforcement, and peer-level rate limiting
    /// must happen before this method. Transaction validity, fees, conflicts,
    /// and active-chain binding are derived by the mempool from chainstate.
    /// This method does not relay the transaction to other peers.
    pub fn admit_peer_transaction(
        &mut self,
        peer_id: u64,
        transaction: Transaction,
    ) -> Result<[u8; 32], NodeRuntimeError> {
        let _reservation = BlockValidationReservation::acquire(
            self.peers.peer_manager().resource_budget(),
            1,
        )
        .map_err(NodeRuntimeError::ResourceBudget)?;
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }

        self.mempool
            .admit(&self.chainstate, transaction)
            .map_err(NodeRuntimeError::TransactionAdmission)
    }

    /// Admit a peer transaction and queue it to other established peers.
    ///
    /// The outbound message is encoded before admission so encoding-limit
    /// failures cannot leave an admitted transaction that was never relayed.
    /// Once admission succeeds, per-peer queue failures are reported in the
    /// returned relay report; they do not turn successful admission into an
    /// error. The event loop must flush queued writes and retry failures.
    pub fn admit_peer_transaction_and_relay(
        &mut self,
        origin_peer: u64,
        transaction: Transaction,
        max_transaction_bytes: usize,
    ) -> Result<TransactionAdmissionRelayOutcome, NodeRuntimeError> {
        let reservation = BlockValidationReservation::acquire(
            self.peers.peer_manager().resource_budget(),
            1,
        )
        .map_err(NodeRuntimeError::ResourceBudget)?;
        let outcome = self.admit_peer_transaction_and_relay_reserved(
            origin_peer,
            transaction,
            max_transaction_bytes,
        );
        drop(reservation);
        outcome
    }

    fn admit_peer_transaction_and_relay_reserved(
        &mut self,
        origin_peer: u64,
        transaction: Transaction,
        max_transaction_bytes: usize,
    ) -> Result<TransactionAdmissionRelayOutcome, NodeRuntimeError> {
        let origin = self
            .peers
            .peer_manager()
            .get(origin_peer)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if origin.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }

        let message = PeerMessage::transaction(&transaction, max_transaction_bytes)
            .map_err(NodeRuntimeError::TransactionMessage)?;
        let transaction_id = self
            .mempool
            .admit(&self.chainstate, transaction)
            .map_err(NodeRuntimeError::TransactionAdmission)?;
        let (queued_peers, failed_peers) =
            self.broadcast_transaction_to_unseen_peers(origin_peer, transaction_id, &message);

        Ok(TransactionAdmissionRelayOutcome {
            transaction_id,
            relay: TransactionRelayReport {
                queued_peers,
                failed_peers,
            },
        })
    }

    /// Decode, admit, and relay one inbound Transaction message.
    ///
    /// The peer must already be established. The canonical transaction decoder
    /// enforces the supplied structural limits before mempool validation; the
    /// outbound byte cap is applied before admission by the combined path.
    /// Inbound frame limits and peer rate limiting remain the transport owner's
    /// responsibility.
    pub fn handle_peer_transaction_message(
        &mut self,
        peer_id: u64,
        message: &PeerMessage,
        transaction_limits: TransactionEncodingLimits,
        max_transaction_bytes: usize,
    ) -> Result<TransactionAdmissionRelayOutcome, NodeRuntimeError> {
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }
        // Hold a process-wide validation unit before decoding untrusted payloads,
        // and keep it through mempool validation and relay preparation.
        let reservation = BlockValidationReservation::acquire(
            self.peers.peer_manager().resource_budget(),
            1,
        )
        .map_err(NodeRuntimeError::ResourceBudget)?;
        let transaction = message
            .decode_transaction(transaction_limits)
            .map_err(NodeRuntimeError::TransactionMessage)?;
        let admitted = self.admit_peer_transaction_and_relay_reserved(
            peer_id,
            transaction,
            max_transaction_bytes,
        )?;
        drop(reservation);
        self.pending_requests
            .complete_transaction(&admitted.transaction_id);
        Ok(admitted)
    }

    /// Dispatch a decoded application envelope for transaction synchronization.
    ///
    /// Transaction, Inventory, and GetData messages are routed to their bounded
    /// admission/relay or request/response paths. Handshake, block-sync, and
    /// control messages are intentionally left to their respective handlers.
    /// The caller must enforce outer frame limits and peer-level rate limits.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_peer_application_message(
        &mut self,
        peer_id: u64,
        message: &PeerMessage,
        transaction_limits: TransactionEncodingLimits,
        max_transaction_bytes: usize,
        max_request_entries: usize,
        max_response_bytes: usize,
    ) -> Result<PeerApplicationMessageOutcome, NodeRuntimeError> {
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }

        match message.kind {
            crate::p2p_message::PeerMessageKind::Transaction => self
                .handle_peer_transaction_message(
                    peer_id,
                    message,
                    transaction_limits,
                    max_transaction_bytes,
                )
                .map(PeerApplicationMessageOutcome::Transaction),
            crate::p2p_message::PeerMessageKind::Inventory => self
                .request_missing_transactions(peer_id, message, max_request_entries)
                .map(PeerApplicationMessageOutcome::Inventory),
            crate::p2p_message::PeerMessageKind::GetData => {
                let request = message
                    .decode_get_data()
                    .map_err(NodeRuntimeError::TransactionMessage)?;
                self.serve_get_data(peer_id, &request, max_response_bytes, max_transaction_bytes)
                    .map(PeerApplicationMessageOutcome::GetData)
            }
            crate::p2p_message::PeerMessageKind::Ping => {
                if !message.payload.is_empty() {
                    return Err(NodeRuntimeError::InvalidControlMessage);
                }
                let pong = PeerMessage {
                    kind: crate::p2p_message::PeerMessageKind::Pong,
                    payload: Vec::new(),
                };
                self.peers
                    .queue_message(peer_id, &pong)
                    .map_err(NodeRuntimeError::Peer)?;
                Ok(PeerApplicationMessageOutcome::PingResponseQueued)
            }
            crate::p2p_message::PeerMessageKind::Pong => {
                if !message.payload.is_empty() {
                    return Err(NodeRuntimeError::InvalidControlMessage);
                }
                Ok(PeerApplicationMessageOutcome::PongReceived)
            }
            _ => Err(NodeRuntimeError::UnsupportedApplicationMessage),
        }
    }

    /// Dispatch one established peer message to the node-level handler that owns it.
    ///
    /// GetBlocks is served from the supplied durable store. Transaction,
    /// Inventory, GetData, Ping, and Pong use the consolidated application
    /// dispatcher. Blocks responses remain request-bound and must be passed to
    /// `admit_peer_blocks` with the original request and consensus context;
    /// handshake messages remain owned by the peer connection state machine.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_peer_message(
        &mut self,
        peer_id: u64,
        message: &PeerMessage,
        store: &BlockStore,
        max_block_bytes: usize,
        max_block_response_bytes: usize,
        transaction_limits: TransactionEncodingLimits,
        max_transaction_bytes: usize,
        max_request_entries: usize,
        max_transaction_response_bytes: usize,
    ) -> Result<PeerApplicationMessageOutcome, NodeRuntimeError> {
        match message.kind {
            crate::p2p_message::PeerMessageKind::GetBlocks => {
                self.handle_peer_getblocks_message(
                    peer_id,
                    message,
                    store,
                    max_block_bytes,
                    max_block_response_bytes,
                )?;
                Ok(PeerApplicationMessageOutcome::GetBlocksResponseQueued)
            }
            crate::p2p_message::PeerMessageKind::Blocks => {
                Err(NodeRuntimeError::BlocksRequireRequestContext)
            }
            _ => self.handle_peer_application_message(
                peer_id,
                message,
                transaction_limits,
                max_transaction_bytes,
                max_request_entries,
                max_transaction_response_bytes,
            ),
        }
    }

    /// Read available frames from one peer and dispatch every supported message.
    ///
    /// This is a single nonblocking event-loop step, not a background task. A
    /// transport WouldBlock is returned as a peer error. Blocks responses are
    /// returned intact in `block_responses` so the caller can match each one
    /// with its outstanding request and invoke `admit_pending_peer_blocks`, which
    /// validates against the tracked IDs before consensus admission.
    /// Other per-message failures are retained alongside their original frame;
    /// successful messages continue to be processed rather than aborting the batch.
    #[allow(clippy::too_many_arguments)]
    pub fn read_and_dispatch_peer_once(
        &mut self,
        peer_id: u64,
        store: &BlockStore,
        max_block_bytes: usize,
        max_block_response_bytes: usize,
        transaction_limits: TransactionEncodingLimits,
        max_transaction_bytes: usize,
        max_request_entries: usize,
        max_transaction_response_bytes: usize,
    ) -> Result<PeerReadDispatchReport, NodeRuntimeError> {
        let messages = self
            .peers
            .read_peer_once(peer_id)
            .map_err(NodeRuntimeError::Peer)?;
        let mut report = PeerReadDispatchReport::default();
        for message in messages {
            if message.kind == crate::p2p_message::PeerMessageKind::Blocks {
                report.block_responses.push(message);
                continue;
            }
            match self.handle_peer_message(
                peer_id,
                &message,
                store,
                max_block_bytes,
                max_block_response_bytes,
                transaction_limits,
                max_transaction_bytes,
                max_request_entries,
                max_transaction_response_bytes,
            ) {
                Ok(outcome) => report.outcomes.push(outcome),
                Err(error) => report.unhandled_messages.push((message, error)),
            }
        }
        Ok(report)
    }

    /// Read and dispatch one peer read, including request-bound Blocks admission.
    ///
    /// Unlike `read_and_dispatch_peer_once`, this variant consumes Blocks frames
    /// immediately in wire order and admits them against the peer's tracked request.
    /// The caller supplies network-specific block ID derivation and adjusted time;
    /// consensus validation and durable chainstate admission remain in NodeRuntime.
    #[allow(clippy::too_many_arguments)]
    pub fn read_and_admit_peer_once<F>(
        &mut self,
        peer_id: u64,
        store: &BlockStore,
        max_block_bytes: usize,
        max_block_response_bytes: usize,
        block_limits: BlockEncodingLimits,
        download_limits: BlockDownloadLimits,
        transaction_limits: TransactionEncodingLimits,
        max_transaction_bytes: usize,
        max_request_entries: usize,
        max_transaction_response_bytes: usize,
        adjusted_time: u64,
        block_id: F,
    ) -> Result<PeerReadDispatchReport, NodeRuntimeError>
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
    {
        let messages = self
            .peers
            .read_peer_once(peer_id)
            .map_err(NodeRuntimeError::Peer)?;
        let mut report = PeerReadDispatchReport::default();
        for message in messages {
            if message.kind == crate::p2p_message::PeerMessageKind::Blocks {
                match self.admit_pending_peer_blocks(
                    peer_id,
                    &message,
                    max_block_response_bytes,
                    block_limits,
                    download_limits,
                    transaction_limits,
                    adjusted_time,
                    &block_id,
                ) {
                    Ok((admissions, dropped_transaction_ids)) => {
                        report
                            .outcomes
                            .push(PeerApplicationMessageOutcome::BlocksAdmitted {
                                admissions,
                                dropped_transaction_ids,
                            });
                    }
                    Err(error) => report.unhandled_messages.push((message, error)),
                }
                continue;
            }
            match self.handle_peer_message(
                peer_id,
                &message,
                store,
                max_block_bytes,
                max_block_response_bytes,
                transaction_limits,
                max_transaction_bytes,
                max_request_entries,
                max_transaction_response_bytes,
            ) {
                Ok(outcome) => report.outcomes.push(outcome),
                Err(error) => report.unhandled_messages.push((message, error)),
            }
        }
        Ok(report)
    }

    fn broadcast_transaction_to_unseen_peers(
        &mut self,
        origin_peer: u64,
        transaction_id: [u8; 32],
        message: &PeerMessage,
    ) -> (Vec<u64>, Vec<(u64, PeerRuntimeError)>) {
        let peer_ids: Vec<u64> = self.peers.peer_manager().peer_ids().collect();
        let mut queued_peers = Vec::new();
        let mut failed_peers = Vec::new();

        for peer_id in peer_ids {
            if peer_id == origin_peer {
                continue;
            }
            let established = self
                .peers
                .peer_manager()
                .get(peer_id)
                .is_some_and(|peer| peer.state() == PeerConnectionState::Established);
            if !established || self.relay_cache.contains_peer(&transaction_id, peer_id) {
                continue;
            }

            match self.peers.queue_message(peer_id, message) {
                Ok(()) => {
                    self.relay_cache.mark_queued(transaction_id, peer_id);
                    queued_peers.push(peer_id);
                }
                Err(error) => {
                    failed_peers.push((peer_id, error));
                }
            }
        }

        (queued_peers, failed_peers)
    }

    /// Relay a transaction announcement to established peers other than
    /// its origin. This only queues bounded output; the event loop must flush
    /// each peer. Queue-capacity failures are returned per peer for retry.
    pub fn relay_transaction(
        &mut self,
        origin_peer: u64,
        transaction: &Transaction,
        max_transaction_bytes: usize,
    ) -> Result<TransactionRelayReport, NodeRuntimeError> {
        let origin = self
            .peers
            .peer_manager()
            .get(origin_peer)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if origin.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }
        let message = PeerMessage::transaction(transaction, max_transaction_bytes)
            .map_err(NodeRuntimeError::TransactionMessage)?;
        let transaction_id = transaction_id(
            transaction,
            self.chainstate.validation_params().transaction_limits,
        )
        .map_err(|error| {
            NodeRuntimeError::TransactionAdmission(MempoolError::TransactionHash(error))
        })?;
        let (queued_peers, failed_peers) =
            self.broadcast_transaction_to_unseen_peers(origin_peer, transaction_id, &message);
        Ok(TransactionRelayReport {
            queued_peers,
            failed_peers,
        })
    }

    /// Compare a peer inventory with the local mempool and queue a bounded GetData request.
    ///
    /// The inventory codec rejects empty, duplicate, or oversized announcements.
    /// This method requests only IDs not already present locally; response
    /// validation, timeout/retry policy, and peer rate limiting remain caller-owned.
    pub fn request_missing_transactions(
        &mut self,
        peer_id: u64,
        inventory: &PeerMessage,
        max_request_entries: usize,
    ) -> Result<InventoryRequestReport, NodeRuntimeError> {
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }
        // Charge the shared validation budget before the inventory codec
        // allocates IDs and performs duplicate detection (O(n log n)).
        let inventory_units = inventory_validation_units(inventory)
            .map_err(NodeRuntimeError::TransactionMessage)?;
        let _reservation = BlockValidationReservation::acquire(
            self.peers.peer_manager().resource_budget(),
            inventory_units,
        )
        .map_err(NodeRuntimeError::ResourceBudget)?;
        let inventory = inventory
            .decode_inventory()
            .map_err(NodeRuntimeError::TransactionMessage)?;
        let request_limit = max_request_entries
            .min(MAX_WIRE_TRANSACTION_INVENTORY_ENTRIES)
            .min(self.pending_requests.available_capacity());
        let mut report = classify_inventory_requests(
            inventory.transaction_ids,
            request_limit,
            |transaction_id| self.mempool.contains_transaction_id(transaction_id),
            |transaction_id| self.pending_requests.contains(peer_id, transaction_id),
        );
        if report.requested_transaction_ids.is_empty() {
            return Ok(report);
        }
        // Reserve request slots before allocating the outbound queue entry.
        // Another resource owner may consume shared capacity after the initial
        // available_capacity() snapshot, so only send IDs actually reserved.
        let reserved = self.pending_requests.record_queued(
            peer_id,
            &report.requested_transaction_ids,
            Instant::now(),
        );
        report.requested_transaction_ids = reserved;
        if report.requested_transaction_ids.is_empty() {
            return Ok(report);
        }
        let message = PeerMessage::get_data(&TransactionInventoryPayload {
            transaction_ids: report.requested_transaction_ids.clone(),
        })
        .map_err(NodeRuntimeError::TransactionMessage)?;
        if let Err(error) = self.peers.queue_message(peer_id, &message) {
            // Queue failure means no request was sent; release every reservation.
            for transaction_id in &report.requested_transaction_ids {
                self.pending_requests.complete(peer_id, transaction_id);
            }
            return Err(NodeRuntimeError::Peer(error));
        }
        report.queued = true;
        Ok(report)
    }

    /// Serve requested transaction bodies from the current mempool.
    ///
    /// Both the requested ID count (validated by the inventory codec) and
    /// aggregate response bytes are bounded. Missing IDs and bodies omitted
    /// by the byte budget are reported explicitly. A write-queue failure
    /// stops further sends and is returned in the report alongside any
    /// already-queued transactions.
    pub fn serve_get_data(
        &mut self,
        peer_id: u64,
        request: &TransactionInventoryPayload,
        max_response_bytes: usize,
        max_transaction_bytes: usize,
    ) -> Result<GetDataServeReport, NodeRuntimeError> {
        request
            .encode()
            .map_err(NodeRuntimeError::TransactionMessage)?;
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }

        let entries: HashMap<[u8; 32], Transaction> = self
            .mempool
            .select(self.mempool.total_bytes())
            .into_iter()
            .map(|entry| (entry.transaction_id(), entry.transaction().clone()))
            .collect();
        let mut report = GetDataServeReport::default();
        for transaction_id in &request.transaction_ids {
            let Some(transaction) = entries.get(transaction_id) else {
                report.unknown_transaction_ids.push(*transaction_id);
                continue;
            };
            let message = PeerMessage::transaction(transaction, max_transaction_bytes)
                .map_err(NodeRuntimeError::TransactionMessage)?;
            let message_bytes = message.payload.len();
            if message_bytes > max_response_bytes.saturating_sub(report.bytes_queued) {
                report.over_budget_transaction_ids.push(*transaction_id);
                continue;
            }
            if let Err(error) = self.peers.queue_message(peer_id, &message) {
                report.queue_error = Some(error);
                let failed_index = request
                    .transaction_ids
                    .iter()
                    .position(|id| id == transaction_id)
                    .unwrap_or(0);
                report
                    .not_queued_transaction_ids
                    .extend(request.transaction_ids[failed_index..].iter().copied());
                break;
            }
            report.bytes_queued += message_bytes;
            report.queued_transaction_ids.push(*transaction_id);
        }
        Ok(report)
    }

    /// Queue a bounded inventory of the highest-priority mempool package
    /// selection to one established peer. Returns false when there is nothing
    /// eligible to advertise or the requested inventory count is zero.
    ///
    /// This advertises transaction IDs only; the peer must request missing
    /// bodies with GetData and the application must serve those requests.
    pub fn advertise_mempool(
        &mut self,
        peer_id: u64,
        max_mempool_bytes: usize,
        max_inventory_entries: usize,
    ) -> Result<bool, NodeRuntimeError> {
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }
        let count_limit = max_inventory_entries.min(MAX_WIRE_TRANSACTION_INVENTORY_ENTRIES);
        if count_limit == 0 {
            return Ok(false);
        }
        let transaction_ids: Vec<[u8; 32]> = self
            .mempool
            .select(max_mempool_bytes)
            .into_iter()
            .take(count_limit)
            .map(|entry| entry.transaction_id())
            .collect();
        if transaction_ids.is_empty() {
            return Ok(false);
        }
        let message = PeerMessage::inventory(&TransactionInventoryPayload { transaction_ids })
            .map_err(NodeRuntimeError::TransactionMessage)?;
        self.peers
            .queue_message(peer_id, &message)
            .map_err(NodeRuntimeError::Peer)?;
        Ok(true)
    }

    /// Flush one bounded output chunk for every registered peer socket.
    ///
    /// This is a single nonblocking event-loop step. Peers with no queued output
    /// report zero bytes; WouldBlock and other per-peer errors are retained in
    /// the report so one slow peer does not prevent writes to the others.
    /// Drive one nonblocking pass over registered peers: read and dispatch
    /// available frames, admit request-bound block responses, then attempt one
    /// bounded write on every peer. Listener acceptance, request scheduling,
    /// timer policy, and network-specific consensus context remain caller-owned.
    #[allow(clippy::too_many_arguments)]
    pub fn poll_peers_once<F>(
        &mut self,
        store: &BlockStore,
        max_block_bytes: usize,
        max_block_response_bytes: usize,
        block_limits: BlockEncodingLimits,
        download_limits: BlockDownloadLimits,
        transaction_limits: TransactionEncodingLimits,
        max_transaction_bytes: usize,
        max_request_entries: usize,
        max_transaction_response_bytes: usize,
        adjusted_time: u64,
        block_id: F,
    ) -> PeerPollReport
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
    {
        let peer_ids: Vec<u64> = self.peers.peer_manager().peer_ids().collect();
        let mut report = PeerPollReport::default();
        for peer_id in peer_ids {
            match self.read_and_admit_peer_once(
                peer_id,
                store,
                max_block_bytes,
                max_block_response_bytes,
                block_limits,
                download_limits,
                transaction_limits,
                max_transaction_bytes,
                max_request_entries,
                max_transaction_response_bytes,
                adjusted_time,
                &block_id,
            ) {
                Ok(peer_report) => report.peer_reads.push((peer_id, peer_report)),
                Err(NodeRuntimeError::Peer(PeerRuntimeError::Tcp(
                    crate::p2p_tcp::PeerTcpError::WouldBlock,
                ))) => report.read_would_block.push(peer_id),
                Err(error) => report.read_failures.push((peer_id, error)),
            }
        }
        report.flush = self.flush_peer_writes_once();
        report
    }

    /// Drive one bounded, fair peer I/O pass using the recovered chainstate.
    ///
    /// At most max_peers sockets are read and flushed. Peer selection rotates
    /// across calls; received application messages are dispatched immediately.
    /// Blocks responses remain attached to their original request context and
    /// are admitted through the same consensus path as the unbounded poll.
    #[allow(clippy::too_many_arguments)]
    pub fn poll_peers_bounded_once<F>(
        &mut self,
        max_peers: usize,
        max_block_bytes: usize,
        max_block_response_bytes: usize,
        block_limits: BlockEncodingLimits,
        download_limits: BlockDownloadLimits,
        transaction_limits: TransactionEncodingLimits,
        max_transaction_bytes: usize,
        max_request_entries: usize,
        max_transaction_response_bytes: usize,
        adjusted_time: u64,
        block_id: F,
    ) -> PeerPollReport
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
    {
        let store = self.chainstate.block_store_handle();
        let io = self.peers.poll_io_once(max_peers);
        let mut report = PeerPollReport::default();

        report.read_would_block = io.read_would_block;
        for (peer_id, error) in io.read_failed {
            report
                .read_failures
                .push((peer_id, NodeRuntimeError::Peer(error)));
        }
        for (peer_id, error) in io.write_failed {
            report
                .flush
                .failed_peers
                .push((peer_id, NodeRuntimeError::Peer(error)));
        }
        for (peer_id, messages) in io.received {
            let mut peer_report = PeerReadDispatchReport::default();
            for message in messages {
                if message.kind == crate::p2p_message::PeerMessageKind::Blocks {
                    match self.admit_pending_peer_blocks(
                        peer_id,
                        &message,
                        max_block_response_bytes,
                        block_limits,
                        download_limits,
                        transaction_limits,
                        adjusted_time,
                        &block_id,
                    ) {
                        Ok((admissions, dropped_transaction_ids)) => {
                            peer_report.outcomes.push(
                                PeerApplicationMessageOutcome::BlocksAdmitted {
                                    admissions,
                                    dropped_transaction_ids,
                                },
                            );
                        }
                        Err(error) => peer_report.unhandled_messages.push((message, error)),
                    }
                    continue;
                }
                match self.handle_peer_message(
                    peer_id,
                    &message,
                    &store,
                    max_block_bytes,
                    max_block_response_bytes,
                    transaction_limits,
                    max_transaction_bytes,
                    max_request_entries,
                    max_transaction_response_bytes,
                ) {
                    Ok(outcome) => peer_report.outcomes.push(outcome),
                    Err(error) => peer_report.unhandled_messages.push((message, error)),
                }
            }
            report.peer_reads.push((peer_id, peer_report));
        }
        report.flush.bytes_written = io.written;
        report
    }

    /// Drive one peer event-loop pass using the block store owned by this
    /// runtime's recovered chainstate.
    ///
    /// This keeps peer block serving and admission attached to the same
    /// persistent store as consensus validation, rather than requiring the
    /// process layer to open or retain a separate store handle.
    #[allow(clippy::too_many_arguments)]
    pub fn poll_peers_once_from_chainstate<F>(
        &mut self,
        max_block_bytes: usize,
        max_block_response_bytes: usize,
        block_limits: BlockEncodingLimits,
        download_limits: BlockDownloadLimits,
        transaction_limits: TransactionEncodingLimits,
        max_transaction_bytes: usize,
        max_request_entries: usize,
        max_transaction_response_bytes: usize,
        adjusted_time: u64,
        block_id: F,
    ) -> PeerPollReport
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
    {
        let store = self.chainstate.block_store_handle();
        self.poll_peers_once(
            &store,
            max_block_bytes,
            max_block_response_bytes,
            block_limits,
            download_limits,
            transaction_limits,
            max_transaction_bytes,
            max_request_entries,
            max_transaction_response_bytes,
            adjusted_time,
            block_id,
        )
    }

    /// Run one bounded network cycle while keeping the caller-owned address book
    /// synchronized with outbound dialing and peer expiry.
    ///
    /// Discovery and connection-policy construction remain application-owned;
    /// this method consumes due entries from the retry book and records lifecycle
    /// outcomes without requiring callers to separately orchestrate those hooks.
    pub fn poll_network_once_with_address_book_from_chainstate<F, I, C>(
        &mut self,
        listener: &crate::p2p_tcp::PeerTcpListener,
        inbound_connections: I,
        address_book: &mut PeerAddressBook,
        mut connection_for: C,
        node_config: &crate::node_config::NodeConfig,
        outbound_timeout: Duration,
        now: Instant,
        config: &NodeNetworkPollConfig,
        block_id: F,
    ) -> NodeNetworkPollReport
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
        I: IntoIterator<Item = crate::p2p_peer::PeerConnection>,
        C: FnMut(std::net::SocketAddr) -> crate::p2p_peer::PeerConnection,
    {
        let expired_peers = self.expire_peers_with_address_book(
            address_book,
            now,
            config.handshake_timeout,
            config.idle_timeout,
        );
        let transaction_retries =
            self.retry_expired_transaction_requests(now, config.transaction_request_timeout);
        let accepted_inbound = self.accept_inbound_batch(listener, inbound_connections);
        let connected_outbound = self.connect_due_outbound_addresses(
            address_book,
            now,
            outbound_timeout,
            node_config,
            connection_for,
        );
        let peers = self.poll_peers_once_from_chainstate(
            config.max_block_bytes,
            config.max_block_response_bytes,
            config.block_limits,
            config.download_limits,
            config.transaction_limits,
            config.max_transaction_bytes,
            config.max_request_entries,
            config.max_transaction_response_bytes,
            config.adjusted_time,
            block_id,
        );
        let external_miner = self
            .external_miner
            .has_worker()
            .then(|| self.poll_external_miner(config.adjusted_time));
        NodeNetworkPollReport {
            accepted_inbound,
            connected_outbound,
            expired_peers,
            transaction_retries,
            peers,
            external_miner,
        }
    }

    /// Run one bounded network service cycle using the chainstate-owned block store.
    ///
    /// The caller supplies preconfigured inbound peer protocol states. Expired
    /// peers are removed first, timed-out transaction requests are retried on
    /// eligible established peers, inbound accepts are bounded by peer capacity,
    /// and each remaining peer receives one read/dispatch/write pass.
    pub fn poll_network_once_from_chainstate<F, I, O>(
        &mut self,
        listener: &crate::p2p_tcp::PeerTcpListener,
        inbound_connections: I,
        outbound_candidates: O,
        node_config: &crate::node_config::NodeConfig,
        outbound_timeout: Duration,
        now: Instant,
        config: &NodeNetworkPollConfig,
        block_id: F,
    ) -> NodeNetworkPollReport
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
        I: IntoIterator<Item = crate::p2p_peer::PeerConnection>,
        O: IntoIterator<Item = (std::net::SocketAddr, crate::p2p_peer::PeerConnection)>,
    {
        let expired_peers = self.expire_peers(now, config.handshake_timeout, config.idle_timeout);
        let transaction_retries =
            self.retry_expired_transaction_requests(now, config.transaction_request_timeout);
        let accepted_inbound = self.accept_inbound_batch(listener, inbound_connections);
        let connected_outbound =
            self.connect_outbound_batch(outbound_candidates, outbound_timeout, node_config);
        let peers = self.poll_peers_once_from_chainstate(
            config.max_block_bytes,
            config.max_block_response_bytes,
            config.block_limits,
            config.download_limits,
            config.transaction_limits,
            config.max_transaction_bytes,
            config.max_request_entries,
            config.max_transaction_response_bytes,
            config.adjusted_time,
            block_id,
        );
        let external_miner = self
            .external_miner
            .has_worker()
            .then(|| self.poll_external_miner(config.adjusted_time));
        NodeNetworkPollReport {
            accepted_inbound,
            connected_outbound,
            expired_peers,
            transaction_retries,
            peers,
            external_miner,
        }
    }

    /// Run one bounded node service cycle using the peer address book.
    ///
    /// Expired peers update their known address state before due outbound
    /// addresses are selected. Peer I/O and inbound acceptance have independent
    /// per-cycle limits; outbound attempts remain bounded by NodeConfig.
    pub fn poll_network_bounded_once_with_address_book_from_chainstate<F, I, C>(
        &mut self,
        max_peers: usize,
        max_inbound_accepts: usize,
        listener: &crate::p2p_tcp::PeerTcpListener,
        inbound_connections: I,
        address_book: &mut PeerAddressBook,
        mut connection_for: C,
        node_config: &crate::node_config::NodeConfig,
        outbound_timeout: Duration,
        now: Instant,
        config: &NodeNetworkPollConfig,
        block_id: F,
    ) -> NodeNetworkPollReport
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
        I: IntoIterator<Item = crate::p2p_peer::PeerConnection>,
        C: FnMut(std::net::SocketAddr) -> crate::p2p_peer::PeerConnection,
    {
        let expired_peers = self.expire_peers_with_address_book(
            address_book,
            now,
            config.handshake_timeout,
            config.idle_timeout,
        );
        let transaction_retries =
            self.retry_expired_transaction_requests(now, config.transaction_request_timeout);
        let accepted_inbound = self.accept_inbound_batch(
            listener,
            inbound_connections.into_iter().take(max_inbound_accepts),
        );
        let connected_outbound = self.connect_due_outbound_addresses(
            address_book,
            now,
            outbound_timeout,
            node_config,
            &mut connection_for,
        );
        let peers = self.poll_peers_bounded_once(
            max_peers,
            config.max_block_bytes,
            config.max_block_response_bytes,
            config.block_limits,
            config.download_limits,
            config.transaction_limits,
            config.max_transaction_bytes,
            config.max_request_entries,
            config.max_transaction_response_bytes,
            config.adjusted_time,
            block_id,
        );
        let external_miner = self
            .external_miner
            .has_worker()
            .then(|| self.poll_external_miner(config.adjusted_time));
        NodeNetworkPollReport {
            accepted_inbound,
            connected_outbound,
            expired_peers,
            transaction_retries,
            peers,
            external_miner,
        }
    }

    /// Run one bounded node service cycle using the chainstate-owned block store.
    ///
    /// Lifecycle expiry, transaction-request retry, inbound acceptance, outbound
    /// dialing, peer I/O, and external-miner polling share the same ordering as
    /// the full network cycle. Peer I/O is capped by max_peers and inbound
    /// acceptance by max_inbound_accepts; outbound attempts remain bounded by
    /// the supplied node configuration.
    pub fn poll_network_bounded_once_from_chainstate<F, I, O>(
        &mut self,
        max_peers: usize,
        max_inbound_accepts: usize,
        listener: &crate::p2p_tcp::PeerTcpListener,
        inbound_connections: I,
        outbound_candidates: O,
        node_config: &crate::node_config::NodeConfig,
        outbound_timeout: Duration,
        now: Instant,
        config: &NodeNetworkPollConfig,
        block_id: F,
    ) -> NodeNetworkPollReport
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
        I: IntoIterator<Item = crate::p2p_peer::PeerConnection>,
        O: IntoIterator<Item = (std::net::SocketAddr, crate::p2p_peer::PeerConnection)>,
    {
        let expired_peers = self.expire_peers(now, config.handshake_timeout, config.idle_timeout);
        let transaction_retries =
            self.retry_expired_transaction_requests(now, config.transaction_request_timeout);
        let accepted_inbound = self.accept_inbound_batch(
            listener,
            inbound_connections.into_iter().take(max_inbound_accepts),
        );
        let connected_outbound =
            self.connect_outbound_batch(outbound_candidates, outbound_timeout, node_config);
        let peers = self.poll_peers_bounded_once(
            max_peers,
            config.max_block_bytes,
            config.max_block_response_bytes,
            config.block_limits,
            config.download_limits,
            config.transaction_limits,
            config.max_transaction_bytes,
            config.max_request_entries,
            config.max_transaction_response_bytes,
            config.adjusted_time,
            block_id,
        );
        let external_miner = self
            .external_miner
            .has_worker()
            .then(|| self.poll_external_miner(config.adjusted_time));
        NodeNetworkPollReport {
            accepted_inbound,
            connected_outbound,
            expired_peers,
            transaction_retries,
            peers,
            external_miner,
        }
    }

    pub fn flush_peer_writes_once(&mut self) -> PeerFlushReport {
        let peer_ids: Vec<u64> = self.peers.peer_manager().peer_ids().collect();
        let mut report = PeerFlushReport::default();
        for peer_id in peer_ids {
            match self.peers.flush_peer_once(peer_id) {
                Ok(bytes_written) => report.bytes_written.push((peer_id, bytes_written)),
                Err(error) => report
                    .failed_peers
                    .push((peer_id, NodeRuntimeError::Peer(error))),
            }
        }
        report
    }

    /// Expire stale peers and close their underlying sockets.
    pub fn expire_peers(
        &mut self,
        now: Instant,
        handshake_timeout: std::time::Duration,
        idle_timeout: std::time::Duration,
    ) -> Vec<u64> {
        let expired = self
            .peers
            .expire_peers(now, handshake_timeout, idle_timeout);
        for peer_id in &expired {
            self.pending_requests.remove_peer(*peer_id);
            self.pending_block_requests.remove_peer(*peer_id);
            self.relay_cache.remove_peer(*peer_id);
        }
        expired
    }

    /// Expire stale peers and make their known outbound addresses retryable.
    ///
    /// Inbound peers absent from the address book are ignored. The retry book
    /// remains application-owned, but this method keeps it aligned with node
    /// lifecycle expiry when the application supplies it.
    pub fn expire_peers_with_address_book(
        &mut self,
        address_book: &mut PeerAddressBook,
        now: Instant,
        handshake_timeout: std::time::Duration,
        idle_timeout: std::time::Duration,
    ) -> Vec<u64> {
        let expired_addresses: Vec<_> = self
            .peers
            .peer_manager()
            .peer_ids()
            .filter_map(|peer_id| {
                self.peers
                    .peer_manager()
                    .address(peer_id)
                    .map(|address| (peer_id, address))
            })
            .collect();
        let expired = self.expire_peers(now, handshake_timeout, idle_timeout);
        for peer_id in &expired {
            if let Some((_, address)) = expired_addresses
                .iter()
                .find(|(known_peer_id, _)| known_peer_id == peer_id)
            {
                address_book.record_disconnected(*address, now);
            }
        }
        expired
    }

    /// Expire outstanding GetData requests for caller-managed retry.
    ///
    /// Returned entries identify the peer that failed to answer. The caller
    /// chooses an alternate peer and backoff policy before issuing a new request.
    pub fn expire_transaction_requests(
        &mut self,
        now: Instant,
        timeout: std::time::Duration,
    ) -> Vec<ExpiredTransactionRequest> {
        self.pending_requests.expire(now, timeout)
    }

    /// Expire transaction requests and queue each retry on another established peer.
    ///
    /// Peers are considered in ascending ID order for deterministic selection.
    /// A transaction is retried at most once per pass, even if multiple peer
    /// requests for the same ID expire together. Requests with no alternate peer,
    /// or no tracker capacity, are returned as unassigned for caller policy.
    pub fn retry_expired_transaction_requests(
        &mut self,
        now: Instant,
        timeout: Duration,
    ) -> TransactionRequestRetryReport {
        let expired = self.pending_requests.expire(now, timeout);
        let mut report = TransactionRequestRetryReport {
            expired: expired.clone(),
            ..TransactionRequestRetryReport::default()
        };
        let mut peer_ids: Vec<u64> = self.peers.peer_manager().peer_ids().collect();
        peer_ids.sort_unstable();

        for request in expired {
            if self
                .pending_requests
                .contains_transaction(&request.transaction_id)
                || self.pending_requests.available_capacity() == 0
            {
                report.unassigned.push(request);
                continue;
            }

            let alternate =
                select_alternate_transaction_peer(&peer_ids, request.peer_id, |peer_id| {
                    self.peers
                        .peer_manager()
                        .get(peer_id)
                        .is_some_and(|peer| peer.state() == PeerConnectionState::Established)
                });
            let Some(peer_id) = alternate else {
                report.unassigned.push(request);
                continue;
            };

            let message = match PeerMessage::get_data(&TransactionInventoryPayload {
                transaction_ids: vec![request.transaction_id],
            }) {
                Ok(message) => message,
                Err(error) => {
                    report.encoding_failures.push((request, error));
                    continue;
                }
            };
            match self.peers.queue_message(peer_id, &message) {
                Ok(()) => {
                    self.pending_requests
                        .record_queued(peer_id, &[request.transaction_id], now);
                    report.retried.push((request, peer_id));
                }
                Err(error) => report.failed.push((request, peer_id, error)),
            }
        }
        report
    }

    /// Clear pending transaction requests when an application closes a peer.
    ///
    /// Prefer this method over disconnecting through `peers_mut()`: it also
    /// releases request-tracker entries and relay-deduplication state for the
    /// disconnected peer.
    pub fn disconnect_peer(&mut self, peer_id: u64) -> bool {
        let disconnected = self.peers.disconnect(peer_id);
        if disconnected {
            self.pending_requests.remove_peer(peer_id);
            self.pending_block_requests.remove_peer(peer_id);
            self.relay_cache.remove_peer(peer_id);
        }
        disconnected
    }

    /// Disconnect a peer and schedule its known address for a later retry.
    pub fn disconnect_peer_with_address_book(
        &mut self,
        address_book: &mut PeerAddressBook,
        peer_id: u64,
        now: Instant,
    ) -> bool {
        let address = self.peers.peer_manager().address(peer_id);
        let disconnected = self.disconnect_peer(peer_id);
        if disconnected {
            if let Some(address) = address {
                address_book.record_disconnected(address, now);
            }
        }
        disconnected
    }

    /// Clear pending transaction requests when the transport is closed elsewhere.
    pub fn remove_peer_transaction_requests(&mut self, peer_id: u64) -> usize {
        self.pending_requests.remove_peer(peer_id)
    }

    /// Drive this runtime with the interruptible process supervisor.
    ///
    /// The caller supplies one bounded service-cycle operation (including its
    /// listener, peer factory, network policy, and time source). The supervisor
    /// owns cadence and invokes runtime teardown exactly once on shutdown or
    /// cycle failure. Durable storage flushing remains application-owned.
    pub fn run_supervised<C, CycleError>(
        &mut self,
        supervisor: &NodeSupervisor,
        mut cycle: C,
    ) -> (NodeSupervisorReport<CycleError>, Option<NodeShutdownReport>)
    where
        C: FnMut(&mut Self) -> Result<(), CycleError>,
    {
        let mut shutdown_report = None;
        let report = supervisor.run_with_action(|action| match action {
            NodeSupervisorAction::Cycle => cycle(self),
            NodeSupervisorAction::Shutdown => {
                shutdown_report = Some(self.shutdown());
                Ok(())
            }
        });
        (report, shutdown_report)
    }

    /// Drive the runtime under the process supervisor after registering OS shutdown signals.
    ///
    /// Signal registration happens before the first service cycle. If the OS handler
    /// cannot be installed, no runtime work begins. Once installed, Ctrl-C and
    /// supported termination signals use the same exactly-once teardown path as an
    /// explicit `ShutdownHandle` request. Durable chainstate flushing remains owned
    /// by the process storage layer.
    pub fn run_supervised_with_signal_handler<C, CycleError>(
        &mut self,
        supervisor: &NodeSupervisor,
        cycle: C,
    ) -> Result<(NodeSupervisorReport<CycleError>, Option<NodeShutdownReport>), crate::node_supervisor::ShutdownSignalError>
    where
        C: FnMut(&mut Self) -> Result<(), CycleError>,
    {
        supervisor.shutdown_handle().install_signal_handler()?;
        Ok(self.run_supervised(supervisor, cycle))
    }

    /// Load the peer address book from disk (or initialize it on first run),
    /// supervise the runtime, and persist the book after teardown.
    ///
    /// Only a missing snapshot is treated as an empty first-run state; corrupt
    /// or oversized snapshots abort before the runtime begins. The parent
    /// directory must already exist and be writable for teardown persistence.
    pub fn run_supervised_with_loaded_address_book<C, CycleError>(
        &mut self,
        supervisor: &NodeSupervisor,
        address_book_path: impl AsRef<Path>,
        capacity: usize,
        base_retry_delay: Duration,
        max_retry_delay: Duration,
        now: Instant,
        cycle: C,
    ) -> std::io::Result<(
        PeerAddressBook,
        NodeSupervisorReport<CycleError>,
        Option<NodeShutdownReport>,
        Option<std::io::Error>,
    )>
    where
        C: FnMut(&mut Self, &mut PeerAddressBook) -> Result<(), CycleError>,
    {
        let path = address_book_path.as_ref();
        let mut address_book = PeerAddressBook::load_or_create_from_path(
            path,
            capacity,
            base_retry_delay,
            max_retry_delay,
            now,
        )?;
        let (report, shutdown_report, persistence_error) =
            self.run_supervised_with_address_book(
                supervisor,
                &mut address_book,
                path,
                cycle,
            );
        Ok((address_book, report, shutdown_report, persistence_error))
    }

    /// Drive the runtime while persisting the peer address book at teardown.
    ///
    /// The snapshot is attempted after runtime shutdown regardless of whether
    /// shutdown was requested or the bounded cycle failed. Persistence errors
    /// are reported separately from cycle errors because they use a different
    /// error type and must not be silently discarded by the supervisor.
    pub fn run_supervised_with_address_book<C, CycleError>(
        &mut self,
        supervisor: &NodeSupervisor,
        address_book: &mut PeerAddressBook,
        address_book_path: impl AsRef<Path>,
        mut cycle: C,
    ) -> (
        NodeSupervisorReport<CycleError>,
        Option<NodeShutdownReport>,
        Option<std::io::Error>,
    )
    where
        C: FnMut(&mut Self, &mut PeerAddressBook) -> Result<(), CycleError>,
    {
        let path = address_book_path.as_ref();
        let mut shutdown_report = None;
        let mut persistence_error = None;
        let report = supervisor.run_with_action(|action| match action {
            NodeSupervisorAction::Cycle => cycle(self, address_book),
            NodeSupervisorAction::Shutdown => {
                shutdown_report = Some(self.shutdown());
                persistence_error = address_book.persist_to_path(path).err();
                Ok(())
            }
        });
        (report, shutdown_report, persistence_error)
    }

    /// Close every registered peer and release all peer-scoped request/relay state.
    /// Returns the IDs that were connected at shutdown initiation. This is a
    /// transport shutdown primitive; durable chainstate remains owned by its store.
    pub fn shutdown_peers(&mut self) -> Vec<u64> {
        let peer_ids: Vec<u64> = self.peers.peer_manager().peer_ids().collect();
        for peer_id in &peer_ids {
            self.disconnect_peer(*peer_id);
        }
        peer_ids
    }

    /// Stop the external miner before closing peer transports.
    ///
    /// Peer shutdown is always attempted, even if the miner process cannot be
    /// inspected or reaped; that error is returned in the report for operator
    /// handling rather than preventing network teardown.
    pub fn shutdown(&mut self) -> NodeShutdownReport {
        // Revoke both mining paths before tearing down peer transports. A
        // candidate already in flight must no longer match an active job.
        self.mining_coordinator.cancel_active();
        let work_invalidation_error = self.mining_registry.invalidate().err();
        self.active_mining_transactions.clear();
        self.last_miner_exhaustion = None;
        self.external_miner_rollover = None;
        let miner_cancel_error = self.external_miner.cancel().err();
        let disconnected_peers = self.shutdown_peers();
        NodeShutdownReport {
            disconnected_peers,
            miner_cancel_error,
            work_invalidation_error,
        }
    }

    pub fn chainstate(&self) -> &NodeChainstate {
        &self.chainstate
    }

    pub fn mempool(&self) -> &Mempool {
        &self.mempool
    }

    pub fn mempool_mut(&mut self) -> &mut Mempool {
        &mut self.mempool
    }

    /// Accept and register at most one inbound socket through the owned peer runtime.
    ///
    /// The listener should be nonblocking. The caller constructs the connection
    /// with the node's configured network ID, nonce, frame/message limits, and
    /// handshake policy. Returns None when no inbound socket is ready.
    pub fn accept_peer_once(
        &mut self,
        listener: &crate::p2p_tcp::PeerTcpListener,
        connection: crate::p2p_peer::PeerConnection,
    ) -> Result<Option<u64>, NodeRuntimeError> {
        self.peers
            .accept_one(listener, connection)
            .map_err(NodeRuntimeError::Peer)
    }

    /// Accept one inbound socket using the identity admitted by the trusted
    /// network profile. Callers provide only the process nonce; they cannot
    /// substitute a different network ID or handshake configuration.
    pub fn accept_peer_once_with_profile_factory(
        &mut self,
        listener: &crate::p2p_tcp::PeerTcpListener,
        factory: &crate::p2p_peer::ProfilePeerConnectionFactory,
        local_nonce: u64,
    ) -> Result<Option<u64>, NodeRuntimeError> {
        let connection = factory
            .create(local_nonce)
            .map_err(NodeRuntimeError::ProfilePeerFactory)?;
        self.accept_peer_once(listener, connection)
    }

    /// Accept a bounded batch of inbound TCP peers through the node-owned
    /// peer runtime. The caller supplies protocol state configured for this
    /// node's network identity and handshake policy.
    pub fn accept_inbound_batch<I>(
        &mut self,
        listener: &crate::p2p_tcp::PeerTcpListener,
        connections: I,
    ) -> crate::p2p_runtime::InboundAcceptReport
    where
        I: IntoIterator<Item = crate::p2p_peer::PeerConnection>,
    {
        self.peers.accept_inbound_batch(listener, connections)
    }

    /// Dial due addresses from the bounded retry book and record each outcome.
    ///
    /// The factory must create protocol state using this node's trusted network
    /// identity and handshake policy. Discovery remains application-owned.
    /// Existing connections are marked connected so they are not retried.
    pub fn connect_due_outbound_addresses<F>(
        &mut self,
        address_book: &mut PeerAddressBook,
        now: Instant,
        timeout: Duration,
        config: &crate::node_config::NodeConfig,
        mut connection_for: F,
    ) -> crate::p2p_runtime::OutboundConnectReport
    where
        F: FnMut(std::net::SocketAddr) -> crate::p2p_peer::PeerConnection,
    {
        let dial_budget = config.max_outbound_attempts.min(self.peers.available_slots());
        let due = address_book.due_addresses(now, dial_budget);
        let connected_addresses: std::collections::BTreeSet<_> = self
            .peers
            .peer_manager()
            .peer_ids()
            .filter_map(|peer_id| self.peers.peer_manager().address(peer_id))
            .collect();
        let mut candidates = Vec::with_capacity(due.len());
        let mut skipped_duplicates = Vec::new();
        for address in due {
            if connected_addresses.contains(&address) {
                skipped_duplicates.push(address);
            } else {
                candidates.push((address, connection_for(address)));
            }
        }
        let mut report = self.connect_outbound_batch(candidates, timeout, config);
        report.skipped_duplicates.extend(skipped_duplicates);
        for (address, _) in &report.connected {
            address_book.record_success(*address);
        }
        for (address, _) in &report.failed {
            address_book.record_failure(*address, now);
        }
        for address in &report.skipped_duplicates {
            address_book.record_success(*address);
        }
        report
    }

    /// Attempt a bounded outbound batch using only peer identities created
    /// by the admitted network profile. This is the preferred batch API for
    /// executable/runtime integrations; callers supply addresses and nonces,
    /// never handshake network IDs or peer protocol configurations.
    pub fn connect_outbound_batch_with_profile_factory<I>(
        &mut self,
        candidates: I,
        timeout: Duration,
        config: &crate::node_config::NodeConfig,
        factory: &crate::p2p_peer::ProfilePeerConnectionFactory,
    ) -> Result<crate::p2p_runtime::OutboundConnectReport, NodeRuntimeError>
    where
        I: IntoIterator<Item = (std::net::SocketAddr, u64)>,
    {
        let mut connections = Vec::new();
        for (address, local_nonce) in candidates {
            let connection = factory
                .create(local_nonce)
                .map_err(NodeRuntimeError::ProfilePeerFactory)?;
            connections.push((address, connection));
        }
        Ok(self.connect_outbound_batch(connections, timeout, config))
    }

    /// Accept a bounded inbound batch with the network identity admitted by
    /// the profile factory. Each socket receives a fresh caller-supplied nonce;
    /// callers cannot inject a peer connection configured for another network.
    pub fn accept_inbound_batch_with_profile_factory<I>(
        &mut self,
        listener: &crate::p2p_tcp::PeerTcpListener,
        factory: &crate::p2p_peer::ProfilePeerConnectionFactory,
        local_nonces: I,
    ) -> Result<crate::p2p_runtime::InboundAcceptReport, NodeRuntimeError>
    where
        I: IntoIterator<Item = u64>,
    {
        let mut connections = Vec::new();
        for local_nonce in local_nonces {
            let connection = factory
                .create(local_nonce)
                .map_err(NodeRuntimeError::ProfilePeerFactory)?;
            connections.push(connection);
        }
        Ok(self.accept_inbound_batch(listener, connections))
    }

    /// Attempt one configured batch of outbound peers.
    ///
    /// The operational configuration supplies the per-batch dial budget;
    /// candidate ordering, address discovery, and retry scheduling remain
    /// caller-owned. The transport enforces available peer capacity as well.
    pub fn connect_outbound_batch<I>(
        &mut self,
        candidates: I,
        timeout: Duration,
        config: &crate::node_config::NodeConfig,
    ) -> crate::p2p_runtime::OutboundConnectReport
    where
        I: IntoIterator<Item = (std::net::SocketAddr, crate::p2p_peer::PeerConnection)>,
    {
        self.peers
            .connect_outbound_batch(candidates, timeout, config.max_outbound_attempts)
    }

    /// Establish an outbound peer using the network identity admitted by the
    /// trusted profile. This mirrors the profile-bound inbound path.
    pub fn connect_peer_with_profile_factory(
        &mut self,
        address: std::net::SocketAddr,
        timeout: Duration,
        factory: &crate::p2p_peer::ProfilePeerConnectionFactory,
        local_nonce: u64,
    ) -> Result<u64, NodeRuntimeError> {
        let connection = factory
            .create(local_nonce)
            .map_err(NodeRuntimeError::ProfilePeerFactory)?;
        self.connect_peer(address, timeout, connection)
    }

    /// Establish and register one outbound TCP peer with a bounded connect timeout.
    ///
    /// Connection construction remains caller-owned so network identity and
    /// handshake configuration are not silently selected by this library.
    pub fn connect_peer(
        &mut self,
        address: std::net::SocketAddr,
        timeout: Duration,
        connection: crate::p2p_peer::PeerConnection,
    ) -> Result<u64, NodeRuntimeError> {
        self.peers
            .connect_outbound(address, timeout, connection)
            .map_err(NodeRuntimeError::Peer)
    }

    pub fn peers(&self) -> &PeerTcpRuntime {
        &self.peers
    }

    pub fn peers_mut(&mut self) -> &mut PeerTcpRuntime {
        &mut self.peers
    }
}

#[cfg(test)]
mod miner_rollover_time_tests {
    use super::*;
    use crate::block::{Block, BlockEncodingLimits};
    use crate::block_index::IndexedBlock;
    use crate::block_store::BlockStoreRecoveryLimits;
    use crate::chainstate_transition::ChainTip;
    use crate::mempool::MempoolLimits;
    use crate::node_chainstate::NodeChainstateConfig;
    use crate::signing::NETWORK_ID_LENGTH;
    use crate::transaction::{Transaction, TxOutput};
    use crate::transaction_hash::TransactionEncodingLimits;
    use crate::utxo::UtxoSet;
    use crate::utxo_store::ChainstateJournal;
    use crate::work_protocol::{encode_worker_result, WorkerResult};
    use std::fs;

    struct AcceptAll;
    impl PowEngine for AcceptAll {
        type Error = std::convert::Infallible;
        fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<[u8; 32], Self::Error> {
            Ok([1; 32])
        }
    }

    #[test]
    fn validated_exhaustion_prepares_fresh_coinbase_work_and_rejects_old_job() {
        let root = std::env::temp_dir().join(format!(
            "spnd-miner-rollover-time-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let block_limits = BlockEncodingLimits {
            max_block_bytes: 1_000_000,
            max_transactions: 10,
            max_transaction_bytes: 100_000,
        };
        let genesis = [0x71; 32];
        let genesis_block = Block {
            header: crate::header::BlockHeader {
                version: 1,
                previous_block_hash: [0; 32],
                transaction_merkle_root: [1; 32],
                timestamp: 1_700_000_000,
                target: [0xff; 32],
                nonce: 0,
            },
            transactions: vec![Transaction {
                version: 1,
                inputs: vec![],
                outputs: vec![TxOutput {
                    value: 1,
                    locking_script: vec![0x51],
                }],
                lock_time: 0,
            }
            .serialize()
            .unwrap()],
        };
        let validation = crate::block_validation::BlockValidationParams {
            network_pow_limit: [0xff; 32],
            retarget_interval: 2_016,
            target_timespan_seconds: 120_960,
            max_timespan_factor: 4,
            max_coinbase_transaction_bytes: 16_384,
            transaction_limits: TransactionEncodingLimits {
                max_encoded_bytes: 100_000,
                max_inputs: 100,
                max_outputs: 100,
                max_locking_script_bytes: 10_000,
                max_unlocking_data_bytes: 10_000,
            },
        };
        let store = BlockStore::open(root.join("blocks")).unwrap();
        store
            .put_block(&genesis, &genesis_block, block_limits)
            .unwrap();
        let journal = root.join("chainstate.wal");
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();
        let chainstate = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            NodeChainstateConfig {
                genesis_block_hash: genesis,
                validation,
                network_id: [0x51; NETWORK_ID_LENGTH],
                block_limits,
                block_store_recovery_limits: BlockStoreRecoveryLimits::default(),
            },
            &UtxoSet::new(),
            &AcceptAll,
            1_700_000_100,
            |id, block, _transactions, _utxos| {
                Ok::<_, std::convert::Infallible>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    crate::utxo::BlockUndo::default(),
                ))
            },
        )
        .unwrap();
        let mempool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let peers = PeerTcpRuntime::new(7, 3, 256, 256).unwrap();
        let mut runtime = NodeRuntime::new(AcceptAll, chainstate, mempool, peers);
        runtime
            .publish_mining_work_frame(vec![0x51], 100_000, 1_700_000_001, 1_700_000_100, 10, 1)
            .unwrap();
        let exhaustion = encode_worker_result(&WorkerResult::Exhausted {
            job_id: 10,
            attempts: 1,
        })
        .unwrap();

        runtime
            .accept_miner_worker_result_frame(&exhaustion, 1_700_000_250)
            .unwrap();
        runtime
            .accept_miner_worker_result_frame(&exhaustion, 1_700_000_200)
            .unwrap();

        let policy = runtime.external_miner_rollover.as_ref().unwrap().clone();
        assert_eq!(policy.adjusted_time, 1_700_000_250);

        let previous = runtime.mining_registry.active_work().unwrap();
        let (next_work, next_transactions, next_policy) = build_external_miner_rollover_work(
            &runtime.chainstate,
            &runtime.mempool,
            &policy,
            11,
            1_700_000_200,
        )
        .unwrap()
        .expect("extra-nonce space should remain");

        assert_eq!(next_work.job_id, 11);
        assert_eq!(next_work.header.nonce, 0);
        assert_ne!(
            next_work.header.transaction_merkle_root, previous.header.transaction_merkle_root,
            "coinbase extra nonce must produce a new transaction merkle root"
        );
        assert_eq!(
            next_transactions.len(),
            runtime.active_mining_transactions.len()
        );
        assert_eq!(next_policy.extra_nonce, policy.extra_nonce + 1);
        assert_eq!(next_policy.adjusted_time, 1_700_000_250);

        runtime
            .mining_registry
            .replace_exhausted(10, 1, next_work)
            .unwrap();
        assert!(
            runtime.mining_registry.validate_exhausted(10, 1).is_err(),
            "the exhausted job must become stale after rollover publication"
        );
        assert!(runtime.mining_registry.validate_exhausted(11, 1).is_ok());

        let listener =
            crate::p2p_tcp::PeerTcpListener::bind("127.0.0.1:0".parse().unwrap(), true).unwrap();
        let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let inbound_connection = crate::p2p_peer::PeerConnection::new(
            crate::p2p_session::PeerSessionConfig::new(
                crate::p2p_transport::FrameLimits::new(128).unwrap(),
                crate::p2p_message::PeerMessageLimits::new(1, 125).unwrap(),
            )
            .unwrap(),
            crate::p2p_handshake::PeerHandshakeConfig {
                network_id: *b"SleepPandaNetID!",
                local_nonce: 88,
            },
            1024,
        )
        .unwrap();
        let poll_config = NodeNetworkPollConfig {
            max_block_bytes: 1_000_000,
            max_block_response_bytes: 1_000_000,
            block_limits,
            download_limits: crate::block_sync::BlockDownloadLimits::default(),
            transaction_limits: TransactionEncodingLimits {
                max_encoded_bytes: 100_000,
                max_inputs: 100,
                max_outputs: 100,
                max_locking_script_bytes: 10_000,
                max_unlocking_data_bytes: 10_000,
            },
            max_transaction_bytes: 100_000,
            max_request_entries: 10,
            max_transaction_response_bytes: 100_000,
            adjusted_time: 1_700_000_250,
            handshake_timeout: std::time::Duration::from_secs(30),
            idle_timeout: std::time::Duration::from_secs(60),
            transaction_request_timeout: std::time::Duration::from_secs(10),
        };
        let mut address_book =
            PeerAddressBook::new(8, Duration::from_secs(1), Duration::from_secs(60)).unwrap();
        let poll = runtime.poll_network_once_with_address_book_from_chainstate(
            &listener,
            std::iter::once(inbound_connection),
            &mut address_book,
            |_| {
                panic!("no outbound address is due in this regression test");
            },
            &crate::node_config::NodeConfig::default(),
            Duration::from_secs(1),
            Instant::now(),
            &poll_config,
            |_| [0; 32],
        );
        assert_eq!(poll.accepted_inbound.accepted.len(), 1);
        assert!(poll.accepted_inbound.failed.is_empty());
        assert_eq!(poll.connected_outbound.attempted, 0);
        assert!(poll.connected_outbound.connected.is_empty());
        assert!(poll.external_miner.is_none());
        assert_eq!(poll.peers.flush.bytes_written.len(), 1);
        assert!(poll.expired_peers.is_empty());
        assert!(poll.transaction_retries.retried.is_empty());
        assert!(poll.peers.peer_reads.is_empty());
        assert_eq!(poll.peers.read_would_block.len(), 1);
        assert_eq!(
            poll.peers.read_would_block[0],
            poll.accepted_inbound.accepted[0]
        );
        assert!(poll.peers.read_failures.is_empty());
        assert!(poll.peers.flush.failed_peers.is_empty());

        let bounded = runtime.poll_peers_bounded_once(
            1,
            1_000_000,
            1_000_000,
            block_limits,
            crate::block_sync::BlockDownloadLimits::default(),
            TransactionEncodingLimits {
                max_encoded_bytes: 100_000,
                max_inputs: 100,
                max_outputs: 100,
                max_locking_script_bytes: 10_000,
                max_unlocking_data_bytes: 10_000,
            },
            100_000,
            10,
            100_000,
            1_700_000_250,
            |_| [0; 32],
        );
        assert!(bounded.peer_reads.is_empty());
        assert_eq!(
            bounded.read_would_block,
            vec![poll.accepted_inbound.accepted[0]]
        );
        assert!(bounded.read_failures.is_empty());
        assert!(bounded.flush.failed_peers.is_empty());
        assert!(bounded.flush.bytes_written.is_empty());

        let cycle = runtime.poll_network_bounded_once_from_chainstate(
            1,
            0,
            &listener,
            std::iter::once_with(|| {
                panic!("zero inbound budget must not consume a connection")
            }),
            std::iter::empty(),
            &crate::node_config::NodeConfig::default(),
            Duration::from_secs(1),
            Instant::now(),
            &poll_config,
            |_| [0; 32],
        );
        assert!(cycle.accepted_inbound.accepted.is_empty());
        assert!(cycle.accepted_inbound.failed.is_empty());
        assert_eq!(cycle.connected_outbound.attempted, 0);
        assert!(cycle.expired_peers.is_empty());
        assert_eq!(
            cycle.peers.read_would_block,
            vec![poll.accepted_inbound.accepted[0]]
        );
        assert!(cycle.peers.read_failures.is_empty());
        assert!(cycle.peers.flush.failed_peers.is_empty());
        assert!(cycle.external_miner.is_none());

        let mut bounded_address_book =
            PeerAddressBook::new(8, Duration::from_secs(1), Duration::from_secs(60)).unwrap();
        let accepted_peer_id = poll.accepted_inbound.accepted[0];
        let accepted_peer_address = runtime
            .peers
            .peer_manager()
            .address(accepted_peer_id)
            .unwrap();
        bounded_address_book
            .insert(accepted_peer_address, Instant::now())
            .unwrap();
        assert!(bounded_address_book.record_success(accepted_peer_address));
        let expiry_time = Instant::now() + Duration::from_secs(31);
        let address_book_cycle = runtime
            .poll_network_bounded_once_with_address_book_from_chainstate(
                1,
                0,
                &listener,
                std::iter::once_with(|| {
                    panic!("zero inbound budget must not consume a connection")
                }),
                &mut bounded_address_book,
                |_| panic!("backoff must prevent an immediate reconnect attempt"),
                &crate::node_config::NodeConfig::default(),
                Duration::from_secs(1),
                expiry_time,
                &poll_config,
                |_| [0; 32],
            );
        assert!(address_book_cycle.accepted_inbound.accepted.is_empty());
        assert!(address_book_cycle.accepted_inbound.failed.is_empty());
        assert_eq!(address_book_cycle.connected_outbound.attempted, 0);
        assert_eq!(address_book_cycle.expired_peers, vec![accepted_peer_id]);
        assert!(address_book_cycle.peers.read_would_block.is_empty());
        assert!(address_book_cycle.peers.read_failures.is_empty());
        assert!(address_book_cycle.peers.flush.failed_peers.is_empty());
        assert!(address_book_cycle.external_miner.is_none());
        assert_eq!(
            bounded_address_book.due_addresses(expiry_time + Duration::from_secs(1), 1),
            vec![accepted_peer_address]
        );

        // Exercise outbound success and failure through the same address-book
        // integration used by the bounded service cycle.
        let reachable_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let reachable_address = reachable_listener.local_addr().unwrap();
        let refused_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let refused_address = refused_listener.local_addr().unwrap();
        drop(refused_listener);

        let dial_time = expiry_time + Duration::from_secs(2);
        let mut dial_book =
            PeerAddressBook::new(3, Duration::from_secs(1), Duration::from_secs(8)).unwrap();
        dial_book.insert(reachable_address, dial_time).unwrap();
        dial_book.insert(refused_address, dial_time).unwrap();
        let dial_report = runtime.connect_due_outbound_addresses(
            &mut dial_book,
            dial_time,
            Duration::from_secs(1),
            &crate::node_config::NodeConfig::default(),
            |_| {
                crate::p2p_peer::PeerConnection::new(
                    crate::p2p_session::PeerSessionConfig::new(
                        crate::p2p_transport::FrameLimits::new(128).unwrap(),
                        crate::p2p_message::PeerMessageLimits::new(1, 125).unwrap(),
                    )
                    .unwrap(),
                    crate::p2p_handshake::PeerHandshakeConfig {
                        network_id: *b"SleepPandaNetID!",
                        local_nonce: 89,
                    },
                    1024,
                )
                .unwrap()
            },
        );
        assert_eq!(dial_report.attempted, 2);
        assert_eq!(dial_report.connected.len(), 1);
        assert_eq!(dial_report.connected[0].0, reachable_address);
        assert_eq!(dial_report.failed.len(), 1);
        assert_eq!(dial_report.failed[0].0, refused_address);
        assert!(dial_book.due_addresses(dial_time + Duration::from_millis(999), 2).is_empty());
        assert_eq!(
            dial_book.due_addresses(dial_time + Duration::from_secs(1), 2),
            vec![refused_address]
        );
        assert!(
            dial_book
                .due_addresses(dial_time + Duration::from_secs(10), 2)
                .contains(&refused_address),
            "failed dials must become eligible again after backoff"
        );
        assert!(
            !dial_book
                .due_addresses(dial_time + Duration::from_secs(10), 2)
                .contains(&reachable_address),
            "successful dials must remain suppressed while connected"
        );

        // A stale due entry for an address already connected through another
        // path must be suppressed before protocol state is constructed.
        let mut duplicate_book =
            PeerAddressBook::new(1, Duration::from_secs(1), Duration::from_secs(8)).unwrap();
        duplicate_book.insert(reachable_address, dial_time).unwrap();
        let duplicate_report = runtime.connect_due_outbound_addresses(
            &mut duplicate_book,
            dial_time + Duration::from_secs(20),
            Duration::from_secs(1),
            &crate::node_config::NodeConfig::default(),
            |_| panic!("connected duplicate must not construct protocol state"),
        );
        assert_eq!(duplicate_report.attempted, 0);
        assert_eq!(duplicate_report.skipped_duplicates, vec![reachable_address]);
        assert!(
            duplicate_book
                .due_addresses(dial_time + Duration::from_secs(20), 1)
                .is_empty(),
            "an already-connected address must be marked successful"
        );

        drop(reachable_listener);
        drop(client);
        drop(runtime);
        fs::remove_dir_all(root).unwrap();
    }

    struct RejectAll;
    impl PowEngine for RejectAll {
        type Error = std::convert::Infallible;
        fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<[u8; 32], Self::Error> {
            Ok([0xff; 32])
        }
    }

    #[test]
    fn in_process_rollover_occurs_only_after_actual_nonce_space_exhaustion() {
        let root = std::env::temp_dir().join(format!(
            "spnd-in-process-rollover-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let block_limits = BlockEncodingLimits {
            max_block_bytes: 1_000_000,
            max_transactions: 10,
            max_transaction_bytes: 100_000,
        };
        let genesis = [0x72; 32];
        let genesis_block = Block {
            header: crate::header::BlockHeader {
                version: 1,
                previous_block_hash: [0; 32],
                transaction_merkle_root: [1; 32],
                timestamp: 1_700_000_000,
                target: [0xff; 32],
                nonce: 0,
            },
            transactions: vec![Transaction {
                version: 1,
                inputs: vec![],
                outputs: vec![TxOutput { value: 1, locking_script: vec![0x51] }],
                lock_time: 0,
            }.serialize().unwrap()],
        };
        let validation = crate::block_validation::BlockValidationParams {
            network_pow_limit: [0x7f; 32],
            retarget_interval: 2_016,
            target_timespan_seconds: 120_960,
            max_timespan_factor: 4,
            max_coinbase_transaction_bytes: 16_384,
            transaction_limits: TransactionEncodingLimits {
                max_encoded_bytes: 100_000,
                max_inputs: 100,
                max_outputs: 100,
                max_locking_script_bytes: 10_000,
                max_unlocking_data_bytes: 10_000,
            },
        };
        let store = BlockStore::open(root.join("blocks")).unwrap();
        store.put_block(&genesis, &genesis_block, block_limits).unwrap();
        let journal = root.join("chainstate.wal");
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip { height: 0, hash: genesis, cumulative_subsidy_issued: 0 },
            &UtxoSet::new(),
        ).unwrap();
        let chainstate = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            NodeChainstateConfig {
                genesis_block_hash: genesis,
                validation,
                network_id: [0x52; NETWORK_ID_LENGTH],
                block_limits,
                block_store_recovery_limits: BlockStoreRecoveryLimits::default(),
            },
            &UtxoSet::new(),
            &RejectAll,
            1_700_000_100,
            |id, block, _transactions, _utxos| {
                Ok::<_, std::convert::Infallible>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    crate::utxo::BlockUndo::default(),
                ))
            },
        ).unwrap();
        let mempool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let peers = PeerTcpRuntime::new(7, 3, 256, 256).unwrap();
        let mut runtime = NodeRuntime::new(RejectAll, chainstate, mempool, peers);
        let (mut work, transactions) = build_active_mempool_work(
            &runtime.chainstate,
            &runtime.mempool,
            vec![0x51],
            100_000,
            1_700_000_001,
            1_700_000_100,
            20,
            1,
        ).unwrap();
        work.header.nonce = u64::MAX;
        let old_job = runtime.publish_mining_work_snapshot(&work, transactions).unwrap();
        runtime.in_process_mining_rollover = Some(ExternalMinerRolloverPolicy {
            payout_script: vec![0x51],
            max_transaction_bytes: 100_000,
            timestamp: 1_700_000_001,
            adjusted_time: 1_700_000_100,
            max_attempts: 1,
            extra_nonce: 0,
        });

        let config = crate::node_config::NodeConfig::default();
        let (outcome, replacement) = runtime.scan_mining_job_batch_with_rollover(
            &old_job, 1, 21, &config,
        ).unwrap().unwrap();

        assert!(matches!(outcome, crate::miner::MiningBatchOutcome::Exhausted { hashes_attempted: 1 }));
        let replacement = replacement.expect("final nonce must publish replacement work");
        assert!(old_job.is_cancelled());
        assert_eq!(replacement.generation(), old_job.generation() + 1);
        let active = runtime.mining_registry.active_work().unwrap();
        assert_eq!(active.job_id, 21);
        assert_eq!(active.header.nonce, 0);
        assert_eq!(runtime.in_process_mining_rollover.as_ref().unwrap().extra_nonce, 1);
        drop(runtime);
        fs::remove_dir_all(root).unwrap();
    }


    #[test]
    fn bounded_batch_completion_retains_active_job_without_rollover() {
        let root = std::env::temp_dir().join(format!(
            "spnd-in-process-batch-retain-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let block_limits = BlockEncodingLimits {
            max_block_bytes: 1_000_000,
            max_transactions: 10,
            max_transaction_bytes: 100_000,
        };
        let genesis = [0x72; 32];
        let genesis_block = Block {
            header: crate::header::BlockHeader {
                version: 1,
                previous_block_hash: [0; 32],
                transaction_merkle_root: [1; 32],
                timestamp: 1_700_000_000,
                target: [0xff; 32],
                nonce: 0,
            },
            transactions: vec![Transaction {
                version: 1,
                inputs: vec![],
                outputs: vec![TxOutput { value: 1, locking_script: vec![0x51] }],
                lock_time: 0,
            }.serialize().unwrap()],
        };
        let validation = crate::block_validation::BlockValidationParams {
            network_pow_limit: [0x7f; 32],
            retarget_interval: 2_016,
            target_timespan_seconds: 120_960,
            max_timespan_factor: 4,
            max_coinbase_transaction_bytes: 16_384,
            transaction_limits: TransactionEncodingLimits {
                max_encoded_bytes: 100_000,
                max_inputs: 100,
                max_outputs: 100,
                max_locking_script_bytes: 10_000,
                max_unlocking_data_bytes: 10_000,
            },
        };
        let store = BlockStore::open(root.join("blocks")).unwrap();
        store.put_block(&genesis, &genesis_block, block_limits).unwrap();
        let journal = root.join("chainstate.wal");
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip { height: 0, hash: genesis, cumulative_subsidy_issued: 0 },
            &UtxoSet::new(),
        ).unwrap();
        let chainstate = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            NodeChainstateConfig {
                genesis_block_hash: genesis,
                validation,
                network_id: [0x52; NETWORK_ID_LENGTH],
                block_limits,
                block_store_recovery_limits: BlockStoreRecoveryLimits::default(),
            },
            &UtxoSet::new(),
            &RejectAll,
            1_700_000_100,
            |id, block, _transactions, _utxos| {
                Ok::<_, std::convert::Infallible>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    crate::utxo::BlockUndo::default(),
                ))
            },
        ).unwrap();
        let mempool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let peers = PeerTcpRuntime::new(7, 3, 256, 256).unwrap();
        let mut runtime = NodeRuntime::new(RejectAll, chainstate, mempool, peers);
        let (mut work, transactions) = build_active_mempool_work(
            &runtime.chainstate,
            &runtime.mempool,
            vec![0x51],
            100_000,
            1_700_000_001,
            1_700_000_100,
            20,
            1,
        ).unwrap();
        let old_job = runtime.publish_mining_work_snapshot(&work, transactions).unwrap();
        runtime.in_process_mining_rollover = Some(ExternalMinerRolloverPolicy {
            payout_script: vec![0x51],
            max_transaction_bytes: 100_000,
            timestamp: 1_700_000_001,
            adjusted_time: 1_700_000_100,
            max_attempts: 1,
            extra_nonce: 0,
        });

        let config = crate::node_config::NodeConfig::default();
        let (outcome, replacement) = runtime.scan_mining_job_batch_with_rollover(
            &old_job, 1, 21, &config,
        ).unwrap().unwrap();

        assert!(matches!(outcome, crate::miner::MiningBatchOutcome::Exhausted { hashes_attempted: 1 }));
        assert!(replacement.is_none(), "a bounded batch ending before nonce exhaustion must not roll over");
        assert!(!old_job.is_cancelled(), "the active job must remain usable for the next batch");
        let active = runtime.mining_registry.active_work().unwrap();
        assert_eq!(active.job_id, 20);
        assert_eq!(active.header.nonce, 0);
        assert_eq!(runtime.in_process_mining_rollover.as_ref().unwrap().extra_nonce, 0);
        drop(runtime);
        fs::remove_dir_all(root).unwrap();
    }

}
