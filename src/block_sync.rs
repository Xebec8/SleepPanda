//! Bounded header-batch planning for block synchronization.
//!
//! Transport-agnostic primitives for a peer adapter. This module checks request
//! limits and the first header's parent link; full header-chain linkage,
//! identifiers, proof of work, difficulty, and timestamps require consensus
//! validation by the caller.

use crate::block::Block;
use crate::block_index::{BlockIndexError, BranchBlockIndex};
use crate::block_validation::ConnectedBlock;
use crate::header::BlockHeader;
use crate::node_chainstate::{NodeChainstate, NodeChainstateError};
use crate::pow::Hash256;
use crate::pow_engine::PowEngine;
use crate::reorganization::ReorganizationPlan;
use crate::transaction::Transaction;
use std::convert::Infallible;

/// Admit a fully downloaded side-branch block, then commit a reorganization if
/// indexed fork choice selects a different greatest-work tip.
///
/// Header/body fetching and peer policy remain transport-owned. This helper
/// deliberately delegates block consensus checks, durable body storage, and
/// reorganization validation/commit to NodeChainstate.
pub fn accept_side_branch_and_reorganize<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    engine: &E,
    header: &BlockHeader,
    transactions: &[Transaction],
    adjusted_time: u64,
) -> Result<(ConnectedBlock, Option<(ReorganizationPlan, u64)>), NodeChainstateError<Infallible>> {
    let connected =
        chainstate.accept_side_branch_block(engine, header, transactions, adjusted_time)?;
    let reorganization = chainstate.reorganize_to_best_work_tip(engine, adjusted_time)?;
    Ok((connected, reorganization))
}

/// A batch failure together with blocks durably admitted before the failure.
#[derive(Debug)]
pub struct SideBranchBatchError {
    /// Successfully validated and stored blocks; chainstate retains these entries.
    pub accepted: Vec<ConnectedBlock>,
    /// The admission or final reorganization failure.
    pub source: NodeChainstateError<Infallible>,
}

/// Admit an ordered batch of side-branch blocks, then evaluate fork choice once.
///
/// The caller must supply blocks in parent-before-child order. Each block still
/// passes through NodeChainstate's normal consensus and storage path. If a later
/// admission or reorganization fails, the error preserves the successfully
/// admitted prefix because those immutable side-branch entries are already stored.
/// An empty batch is a no-op and does not trigger a reorganization check.
pub fn accept_side_branch_batch_and_reorganize<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    engine: &E,
    blocks: &[(&BlockHeader, &[Transaction])],
    adjusted_time: u64,
) -> Result<(Vec<ConnectedBlock>, Option<(ReorganizationPlan, u64)>), SideBranchBatchError> {
    let mut connected = Vec::with_capacity(blocks.len());
    for (header, transactions) in blocks {
        match chainstate.accept_side_branch_block(engine, header, transactions, adjusted_time) {
            Ok(block) => connected.push(block),
            Err(source) => {
                return Err(SideBranchBatchError {
                    accepted: connected,
                    source,
                })
            }
        }
    }

    let reorganization = if connected.is_empty() {
        None
    } else {
        match chainstate.reorganize_to_best_work_tip(engine, adjusted_time) {
            Ok(result) => result,
            Err(source) => {
                return Err(SideBranchBatchError {
                    accepted: connected,
                    source,
                })
            }
        }
    };
    Ok((connected, reorganization))
}

/// Failure categories for transport adapters to map their peer errors into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncFailureKind {
    /// Peer timeout, temporary disconnect, or transient service failure.
    Transient,
    /// Peer supplied malformed or consensus-invalid data.
    InvalidData,
    /// Request cannot be fulfilled (unsupported or not found).
    Unavailable,
}

impl SyncFailureKind {
    /// Only transient failures should consume retry budget automatically.
    pub fn is_retryable(self) -> bool {
        matches!(self, Self::Transient)
    }
}

/// Transport-neutral retry bounds for a peer request.
///
/// `failed_attempt` is one-based (the initial request is attempt 1). The
/// policy caps both the number of attempts and the exponential delay so a
/// peer adapter cannot retry indefinitely or overflow its delay calculation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncRetryPolicy {
    pub max_attempts: u32,
    pub initial_delay_ms: u64,
    pub max_delay_ms: u64,
}

/// Reasons a classified retry request cannot be scheduled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncRetryRejection {
    NonRetryableFailure,
    InvalidAttemptNumber,
    AttemptBudgetExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncRetryPolicyError {
    ZeroAttempts,
    MaxDelayBelowInitialDelay,
}

impl SyncRetryPolicy {
    pub fn new(
        max_attempts: u32,
        initial_delay_ms: u64,
        max_delay_ms: u64,
    ) -> Result<Self, SyncRetryPolicyError> {
        if max_attempts == 0 {
            return Err(SyncRetryPolicyError::ZeroAttempts);
        }
        if max_delay_ms < initial_delay_ms {
            return Err(SyncRetryPolicyError::MaxDelayBelowInitialDelay);
        }
        Ok(Self {
            max_attempts,
            initial_delay_ms,
            max_delay_ms,
        })
    }

    /// Whether another request attempt is permitted after this failure.
    pub fn should_retry(&self, failed_attempt: u32) -> bool {
        failed_attempt > 0 && failed_attempt < self.max_attempts
    }

    /// Retry only when the failure is transient and budget remains.
    pub fn should_retry_failure(&self, failed_attempt: u32, failure: SyncFailureKind) -> bool {
        failure.is_retryable() && self.should_retry(failed_attempt)
    }

    /// Return the one-based attempt number for the next retry, if permitted.
    pub fn next_attempt_for_failure(
        &self,
        failed_attempt: u32,
        failure: SyncFailureKind,
    ) -> Option<u32> {
        self.should_retry_failure(failed_attempt, failure)
            .then(|| failed_attempt.saturating_add(1))
    }

    /// Return the next retry's attempt number and backoff delay together.
    pub fn retry_schedule_for_failure(
        &self,
        failed_attempt: u32,
        failure: SyncFailureKind,
    ) -> Option<(u32, u64)> {
        self.next_attempt_for_failure(failed_attempt, failure)
            .map(|next_attempt| (next_attempt, self.delay_before_retry_ms(failed_attempt)))
    }

    /// Whether a retry schedule is available for this failure.
    pub fn has_retry_schedule(&self, failed_attempt: u32, failure: SyncFailureKind) -> bool {
        self.retry_schedule_for_failure(failed_attempt, failure)
            .is_some()
    }

    /// Return the retry schedule or the reason it was rejected.
    pub fn retry_decision(
        &self,
        failed_attempt: u32,
        failure: SyncFailureKind,
    ) -> Result<(u32, u64), SyncRetryRejection> {
        if !failure.is_retryable() {
            return Err(SyncRetryRejection::NonRetryableFailure);
        }
        if failed_attempt == 0 {
            return Err(SyncRetryRejection::InvalidAttemptNumber);
        }
        if failed_attempt >= self.max_attempts {
            return Err(SyncRetryRejection::AttemptBudgetExhausted);
        }
        Ok((
            failed_attempt.saturating_add(1),
            self.delay_before_retry_ms(failed_attempt),
        ))
    }

    /// Return the backoff delay when this failure is eligible for a retry.
    ///
    /// The failed attempt number is also the retry number: after attempt 1
    /// fails, the first retry waits for the initial delay.
    pub fn retry_delay_for_failure(
        &self,
        failed_attempt: u32,
        failure: SyncFailureKind,
    ) -> Option<u64> {
        self.next_attempt_for_failure(failed_attempt, failure)
            .map(|_| self.delay_before_retry_ms(failed_attempt))
    }

    /// Delay before the next attempt; retry number 1 gets the initial delay.
    pub fn delay_before_retry_ms(&self, retry_number: u32) -> u64 {
        if retry_number == 0 || self.initial_delay_ms == 0 {
            // A zero delay never grows; avoid iterating once per retry number.
            return 0;
        }
        let mut delay = self.initial_delay_ms;
        for _ in 1..retry_number {
            delay = delay.saturating_mul(2).min(self.max_delay_ms);
            if delay == self.max_delay_ms {
                break;
            }
        }
        delay.min(self.max_delay_ms)
    }
}

/// Default upper bound for block bodies requested in one batch.
pub const DEFAULT_MAX_BLOCKS_PER_REQUEST: usize = 128;

/// Bounds and validates transport-neutral block-body request batches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockDownloadLimits {
    pub max_blocks_per_request: usize,
}

/// A bounded batch of block identifiers to fetch from a peer adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockBatchRequest {
    pub block_ids: Vec<Hash256>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockBatchError {
    ZeroRequestLimit,
    EmptyRequest,
    RequestExceedsLimit,
    DuplicateBlockIdentifier,
    UnrequestedBlock,
    DuplicateResponseBlock,
    BlockIndex(BlockIndexError),
}

impl Default for BlockDownloadLimits {
    fn default() -> Self {
        Self {
            max_blocks_per_request: DEFAULT_MAX_BLOCKS_PER_REQUEST,
        }
    }
}

impl BlockDownloadLimits {
    /// Create limits, rejecting zero because it cannot make progress.
    pub fn new(max_blocks_per_request: usize) -> Result<Self, BlockBatchError> {
        if max_blocks_per_request == 0 {
            return Err(BlockBatchError::ZeroRequestLimit);
        }
        Ok(Self {
            max_blocks_per_request,
        })
    }

    /// Validate downloaded bodies against the request, using caller-computed IDs.
    /// Partial responses are allowed; every returned block must be requested and unique.
    pub fn validate_response<F>(
        &self,
        request: &BlockBatchRequest,
        blocks: &[Block],
        block_id: F,
    ) -> Result<(), BlockBatchError>
    where
        F: Fn(&Block) -> Hash256,
    {
        if self.max_blocks_per_request == 0 {
            return Err(BlockBatchError::ZeroRequestLimit);
        }
        if request.block_ids.is_empty() {
            return Err(BlockBatchError::EmptyRequest);
        }
        if request.block_ids.len() > self.max_blocks_per_request {
            return Err(BlockBatchError::RequestExceedsLimit);
        }
        for (index, id) in request.block_ids.iter().enumerate() {
            if request.block_ids[..index].contains(id) {
                return Err(BlockBatchError::DuplicateBlockIdentifier);
            }
        }
        for (index, block) in blocks.iter().enumerate() {
            let id = block_id(block);
            if !request.block_ids.contains(&id) {
                return Err(BlockBatchError::UnrequestedBlock);
            }
            if blocks[..index].iter().any(|prior| block_id(prior) == id) {
                return Err(BlockBatchError::DuplicateResponseBlock);
            }
        }
        Ok(())
    }

    /// Plan a bounded body request for the exact indexed branch after a common block.
    /// Hashes are returned oldest-first so the caller can process bodies in chain order.
    pub fn request_after_common_block(
        &self,
        index: &BranchBlockIndex,
        common_hash: &[u8; 32],
        branch_tip_hash: &[u8; 32],
    ) -> Result<BlockBatchRequest, BlockBatchError> {
        let block_ids = index
            .block_hashes_after(common_hash, branch_tip_hash, self.max_blocks_per_request)
            .map_err(BlockBatchError::BlockIndex)?;
        self.request(&block_ids)
    }

    /// Validate a peer response and return its bodies in requested chain order.
    /// Missing bodies remain omitted, allowing the caller to schedule follow-up requests.
    pub fn order_response<'a, F>(
        &self,
        request: &BlockBatchRequest,
        blocks: &'a [Block],
        block_id: F,
    ) -> Result<Vec<&'a Block>, BlockBatchError>
    where
        F: Fn(&Block) -> Hash256,
    {
        self.validate_response(request, blocks, &block_id)?;
        let mut ordered = Vec::with_capacity(blocks.len());
        for requested_id in &request.block_ids {
            if let Some(block) = blocks.iter().find(|block| block_id(block) == *requested_id) {
                ordered.push(block);
            }
        }
        Ok(ordered)
    }

    /// Return requested identifiers omitted from a valid partial response.
    ///
    /// The result preserves request order, so callers can directly construct a
    /// follow-up batch without changing the original branch processing order.
    pub fn missing_response_ids<F>(
        &self,
        request: &BlockBatchRequest,
        blocks: &[Block],
        block_id: F,
    ) -> Result<Vec<Hash256>, BlockBatchError>
    where
        F: Fn(&Block) -> Hash256,
    {
        self.validate_response(request, blocks, &block_id)?;
        Ok(request
            .block_ids
            .iter()
            .filter(|requested_id| !blocks.iter().any(|block| block_id(block) == **requested_id))
            .copied()
            .collect())
    }

    /// Build a request from unique identifiers within the configured bound.
    pub fn request(&self, block_ids: &[Hash256]) -> Result<BlockBatchRequest, BlockBatchError> {
        if self.max_blocks_per_request == 0 {
            return Err(BlockBatchError::ZeroRequestLimit);
        }
        if block_ids.is_empty() {
            return Err(BlockBatchError::EmptyRequest);
        }
        if block_ids.len() > self.max_blocks_per_request {
            return Err(BlockBatchError::RequestExceedsLimit);
        }
        for (index, block_id) in block_ids.iter().enumerate() {
            if block_ids[..index].contains(block_id) {
                return Err(BlockBatchError::DuplicateBlockIdentifier);
            }
        }
        Ok(BlockBatchRequest {
            block_ids: block_ids.to_vec(),
        })
    }
}

/// A bounded response plan for serving a peer from a common ancestor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockServePlan {
    pub common_block: crate::block_index::IndexedBlock,
    /// Oldest-first identifiers on the selected local branch.
    pub block_ids: Vec<Hash256>,
}

/// Maximum number of block identifiers accepted in a peer locator.
pub const DEFAULT_MAX_BLOCK_LOCATOR_ENTRIES: usize = 128;

/// Bounds an untrusted peer's common-ancestor locator before index traversal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockLocatorLimits {
    pub max_entries: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockLocatorError {
    ZeroEntryLimit,
    EmptyLocator,
    LocatorExceedsLimit,
    DuplicateLocatorEntry,
    ZeroDownloadLimit,
    BlockIndex(BlockIndexError),
}

impl Default for BlockLocatorLimits {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_MAX_BLOCK_LOCATOR_ENTRIES,
        }
    }
}

impl BlockLocatorLimits {
    pub fn new(max_entries: usize) -> Result<Self, BlockLocatorError> {
        if max_entries == 0 {
            return Err(BlockLocatorError::ZeroEntryLimit);
        }
        Ok(Self { max_entries })
    }

    /// Build a bounded locator for a locally indexed tip.
    ///
    /// The index supplies the compact newest-first ancestry walk; this limit
    /// also constrains what a peer adapter emits on the wire.
    pub fn local_locator(
        &self,
        index: &BranchBlockIndex,
        local_tip: &Hash256,
    ) -> Result<Vec<Hash256>, BlockLocatorError> {
        if self.max_entries == 0 {
            return Err(BlockLocatorError::ZeroEntryLimit);
        }
        let locator = index
            .block_locator(local_tip)
            .map_err(BlockLocatorError::BlockIndex)?;
        if locator.len() > self.max_entries {
            return Err(BlockLocatorError::LocatorExceedsLimit);
        }
        Ok(locator)
    }

    /// Plan a bounded block response directly from a peer's locator.
    ///
    /// Returns None when the peer shares no indexed ancestor with this branch.
    /// An empty block_ids list means the peer is already at the selected tip.
    pub fn serve_after_peer_locator(
        &self,
        index: &BranchBlockIndex,
        local_tip: &Hash256,
        peer_locator: &[Hash256],
        download_limits: &BlockDownloadLimits,
    ) -> Result<Option<BlockServePlan>, BlockLocatorError> {
        if download_limits.max_blocks_per_request == 0 {
            return Err(BlockLocatorError::ZeroDownloadLimit);
        }
        let common = match self.find_common_block(index, local_tip, peer_locator)? {
            Some(common) => common,
            None => return Ok(None),
        };
        let block_ids = index
            .block_hashes_after(
                &common.hash,
                local_tip,
                download_limits.max_blocks_per_request,
            )
            .map_err(BlockLocatorError::BlockIndex)?;
        Ok(Some(BlockServePlan {
            common_block: common,
            block_ids,
        }))
    }

    /// Find the highest common block on a local branch after bounding and
    /// validating the peer-provided locator. Locator order is not trusted.
    pub fn find_common_block(
        &self,
        index: &BranchBlockIndex,
        local_tip: &Hash256,
        peer_locator: &[Hash256],
    ) -> Result<Option<crate::block_index::IndexedBlock>, BlockLocatorError> {
        if self.max_entries == 0 {
            return Err(BlockLocatorError::ZeroEntryLimit);
        }
        if peer_locator.is_empty() {
            return Err(BlockLocatorError::EmptyLocator);
        }
        if peer_locator.len() > self.max_entries {
            return Err(BlockLocatorError::LocatorExceedsLimit);
        }
        for (position, hash) in peer_locator.iter().enumerate() {
            if peer_locator[..position].contains(hash) {
                return Err(BlockLocatorError::DuplicateLocatorEntry);
            }
        }
        index
            .find_common_block(local_tip, peer_locator)
            .map_err(BlockLocatorError::BlockIndex)
    }
}

/// Default upper bound for headers requested in one batch.
pub const DEFAULT_MAX_HEADERS_PER_REQUEST: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeaderSyncLimits {
    pub max_headers_per_request: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeaderBatchRequest {
    pub locator_tip: Hash256,
    pub max_headers: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderBatchError {
    ZeroRequestLimit,
    ResponseExceedsLimit,
    FirstHeaderDoesNotExtendLocator,
    HeadersAreNotContiguous,
    DuplicateHeaderIdentifier,
}

impl Default for HeaderSyncLimits {
    fn default() -> Self {
        Self {
            max_headers_per_request: DEFAULT_MAX_HEADERS_PER_REQUEST,
        }
    }
}

impl HeaderSyncLimits {
    /// Create limits, rejecting zero because it cannot make progress.
    pub fn new(max_headers_per_request: usize) -> Result<Self, HeaderBatchError> {
        if max_headers_per_request == 0 {
            return Err(HeaderBatchError::ZeroRequestLimit);
        }
        Ok(Self {
            max_headers_per_request,
        })
    }

    /// Construct a request anchored at the current local tip.
    pub fn request(&self, locator_tip: Hash256) -> Result<HeaderBatchRequest, HeaderBatchError> {
        if self.max_headers_per_request == 0 {
            return Err(HeaderBatchError::ZeroRequestLimit);
        }
        Ok(HeaderBatchRequest {
            locator_tip,
            max_headers: self.max_headers_per_request,
        })
    }

    /// Check a response's size and whether its first header extends the locator.
    /// An empty response is valid and signals no headers are available.
    pub fn validate_batch(
        &self,
        locator_tip: &Hash256,
        headers: &[BlockHeader],
    ) -> Result<(), HeaderBatchError> {
        if self.max_headers_per_request == 0 {
            return Err(HeaderBatchError::ZeroRequestLimit);
        }
        if headers.len() > self.max_headers_per_request {
            return Err(HeaderBatchError::ResponseExceedsLimit);
        }
        if headers
            .first()
            .is_some_and(|header| header.previous_block_hash != *locator_tip)
        {
            return Err(HeaderBatchError::FirstHeaderDoesNotExtendLocator);
        }
        Ok(())
    }

    /// Return the locator for the next request after validating the response.
    /// Empty batches keep the locator unchanged; non-empty batches advance it
    /// to the final header ID. Header IDs and consensus checks are caller-owned.
    pub fn next_locator<F>(
        &self,
        locator_tip: &Hash256,
        headers: &[BlockHeader],
        header_id: F,
    ) -> Result<Hash256, HeaderBatchError>
    where
        F: Fn(&BlockHeader) -> Hash256,
    {
        self.validate_batch_linkage(locator_tip, headers, &header_id)?;
        Ok(headers.last().map(header_id).unwrap_or(*locator_tip))
    }

    /// Validate parent linkage throughout a batch using caller-computed header IDs.
    /// Consensus rules (proof of work, difficulty, timestamps) remain caller-owned.
    pub fn validate_batch_linkage<F>(
        &self,
        locator_tip: &Hash256,
        headers: &[BlockHeader],
        header_id: F,
    ) -> Result<(), HeaderBatchError>
    where
        F: Fn(&BlockHeader) -> Hash256,
    {
        self.validate_batch(locator_tip, headers)?;
        let mut seen = Vec::with_capacity(headers.len());
        for (position, header) in headers.iter().enumerate() {
            let id = header_id(header);
            // A response must move strictly forward from its anchor. Reject
            // repeated identifiers (including the anchor) to prevent cycles.
            if id == *locator_tip || seen.contains(&id) {
                return Err(HeaderBatchError::DuplicateHeaderIdentifier);
            }
            if position == 0 {
                if header.previous_block_hash != *locator_tip {
                    return Err(HeaderBatchError::FirstHeaderDoesNotExtendLocator);
                }
            } else if header.previous_block_hash != seen[position - 1] {
                return Err(HeaderBatchError::HeadersAreNotContiguous);
            }
            seen.push(id);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(parent: Hash256) -> BlockHeader {
        BlockHeader {
            version: 1,
            previous_block_hash: parent,
            transaction_merkle_root: [2; 32],
            timestamp: 1,
            target: [3; 32],
            nonce: 0,
        }
    }

    #[test]
    fn block_download_request_enforces_bounds_and_unique_ids() {
        let limits = BlockDownloadLimits::new(2).unwrap();
        assert_eq!(limits.request(&[]), Err(BlockBatchError::EmptyRequest));
        assert_eq!(
            limits.request(&[[1; 32], [2; 32], [3; 32]]),
            Err(BlockBatchError::RequestExceedsLimit)
        );
        assert_eq!(
            limits.request(&[[1; 32], [1; 32]]),
            Err(BlockBatchError::DuplicateBlockIdentifier)
        );
        assert_eq!(
            limits.request(&[[1; 32], [2; 32]]),
            Ok(BlockBatchRequest {
                block_ids: vec![[1; 32], [2; 32]]
            })
        );
    }

    #[test]
    fn block_download_limits_reject_zero_and_default_is_bounded() {
        assert_eq!(
            BlockDownloadLimits::new(0),
            Err(BlockBatchError::ZeroRequestLimit)
        );
        assert_eq!(
            BlockDownloadLimits::default().max_blocks_per_request,
            DEFAULT_MAX_BLOCKS_PER_REQUEST
        );
    }

    fn sample_block(id: u8) -> Block {
        Block {
            header: header([id; 32]),
            transactions: vec![vec![id]],
        }
    }

    #[test]
    fn validates_block_download_response_membership_and_uniqueness() {
        let limits = BlockDownloadLimits::new(3).unwrap();
        let request = limits.request(&[[1; 32], [2; 32]]).unwrap();
        let id = |block: &Block| block.header.previous_block_hash;

        assert_eq!(
            limits.validate_response(&request, &[sample_block(1)], id),
            Ok(())
        );
        assert_eq!(
            limits.validate_response(&request, &[sample_block(3)], id),
            Err(BlockBatchError::UnrequestedBlock)
        );
        assert_eq!(
            limits.validate_response(&request, &[sample_block(1), sample_block(1)], id),
            Err(BlockBatchError::DuplicateResponseBlock)
        );
        // Partial responses are valid: peers may not have every requested body.
        assert_eq!(limits.validate_response(&request, &[], id), Ok(()));
    }

    #[test]
    fn failure_classification_retries_only_transient_failures() {
        assert!(SyncFailureKind::Transient.is_retryable());
        assert!(!SyncFailureKind::InvalidData.is_retryable());
        assert!(!SyncFailureKind::Unavailable.is_retryable());
    }

    #[test]
    fn retry_policy_bounds_attempts_and_exponential_delay() {
        let policy = SyncRetryPolicy::new(4, 100, 350).unwrap();
        assert!(policy.should_retry(1));
        assert!(policy.should_retry(3));
        assert!(!policy.should_retry(4));
        assert!(!policy.should_retry(0));
        assert_eq!(policy.delay_before_retry_ms(0), 0);
        assert_eq!(policy.delay_before_retry_ms(1), 100);
        assert_eq!(policy.delay_before_retry_ms(2), 200);
        assert_eq!(policy.delay_before_retry_ms(3), 350);
        assert_eq!(policy.delay_before_retry_ms(20), 350);
        assert_eq!(policy.delay_before_retry_ms(u32::MAX), 350);
    }

    #[test]
    fn zero_initial_delay_returns_immediately_for_large_retry_numbers() {
        let policy = SyncRetryPolicy::new(10, 0, 500).unwrap();
        assert_eq!(policy.delay_before_retry_ms(1), 0);
        assert_eq!(policy.delay_before_retry_ms(u32::MAX), 0);
    }

    #[test]
    fn retry_policy_combines_failure_kind_and_attempt_budget() {
        let policy = SyncRetryPolicy::new(3, 50, 200).unwrap();
        assert!(policy.should_retry_failure(1, SyncFailureKind::Transient));
        assert_eq!(
            policy.retry_decision(1, SyncFailureKind::Transient),
            Ok((2, 50))
        );
        assert_eq!(
            policy.retry_decision(0, SyncFailureKind::Transient),
            Err(SyncRetryRejection::InvalidAttemptNumber)
        );
        assert_eq!(
            policy.retry_decision(3, SyncFailureKind::Transient),
            Err(SyncRetryRejection::AttemptBudgetExhausted)
        );
        assert_eq!(
            policy.retry_decision(1, SyncFailureKind::InvalidData),
            Err(SyncRetryRejection::NonRetryableFailure)
        );
        assert!(policy.has_retry_schedule(1, SyncFailureKind::Transient));
        assert!(!policy.has_retry_schedule(3, SyncFailureKind::Transient));
        assert!(!policy.has_retry_schedule(1, SyncFailureKind::InvalidData));
        assert!(!policy.has_retry_schedule(1, SyncFailureKind::Unavailable));

        assert!(!policy.should_retry_failure(3, SyncFailureKind::Transient));
        assert!(!policy.should_retry_failure(1, SyncFailureKind::InvalidData));
        assert!(!policy.should_retry_failure(1, SyncFailureKind::Unavailable));
        assert_eq!(
            policy.retry_schedule_for_failure(1, SyncFailureKind::Transient),
            Some((2, 50))
        );
        assert_eq!(
            policy.retry_schedule_for_failure(2, SyncFailureKind::Transient),
            Some((3, 100))
        );
        assert_eq!(
            policy.retry_schedule_for_failure(3, SyncFailureKind::Transient),
            None
        );
        assert_eq!(
            policy.retry_schedule_for_failure(1, SyncFailureKind::InvalidData),
            None
        );
        assert_eq!(
            policy.next_attempt_for_failure(1, SyncFailureKind::Transient),
            Some(2)
        );
        assert_eq!(
            policy.next_attempt_for_failure(2, SyncFailureKind::Transient),
            Some(3)
        );
        assert_eq!(
            policy.next_attempt_for_failure(3, SyncFailureKind::Transient),
            None
        );
        assert_eq!(
            policy.next_attempt_for_failure(1, SyncFailureKind::InvalidData),
            None
        );
        assert_eq!(
            policy.next_attempt_for_failure(1, SyncFailureKind::Unavailable),
            None
        );
        assert_eq!(
            policy.retry_delay_for_failure(1, SyncFailureKind::Transient),
            Some(50)
        );
        assert_eq!(
            policy.retry_delay_for_failure(2, SyncFailureKind::Transient),
            Some(100)
        );
        assert_eq!(
            policy.retry_delay_for_failure(3, SyncFailureKind::Transient),
            None
        );
        assert_eq!(
            policy.retry_delay_for_failure(1, SyncFailureKind::InvalidData),
            None
        );
        assert_eq!(
            policy.retry_delay_for_failure(1, SyncFailureKind::Unavailable),
            None
        );
    }

    #[test]
    fn retry_policy_rejects_invalid_bounds() {
        assert_eq!(
            SyncRetryPolicy::new(0, 100, 200),
            Err(SyncRetryPolicyError::ZeroAttempts)
        );
        assert_eq!(
            SyncRetryPolicy::new(2, 200, 100),
            Err(SyncRetryPolicyError::MaxDelayBelowInitialDelay)
        );
    }

    #[test]
    fn coordinator_types_preserve_optional_reorganization_shape() {
        // Compile-time contract test: coordinator reports admission separately
        // from whether fork choice required a durable reorganization.
        fn result_shape(
            value: (ConnectedBlock, Option<(ReorganizationPlan, u64)>),
        ) -> (ConnectedBlock, Option<(ReorganizationPlan, u64)>) {
            value
        }
        let _ = result_shape;
    }

    #[test]
    fn request_is_anchored_and_bounded() {
        let request = HeaderSyncLimits::new(8).unwrap().request([7; 32]).unwrap();
        assert_eq!(request.locator_tip, [7; 32]);
        assert_eq!(request.max_headers, 8);
    }

    #[test]
    fn rejects_zero_limit() {
        assert_eq!(
            HeaderSyncLimits::new(0),
            Err(HeaderBatchError::ZeroRequestLimit)
        );
    }

    #[test]
    fn accepts_empty_batch_and_one_extending_header() {
        let limits = HeaderSyncLimits::new(2).unwrap();
        assert_eq!(limits.validate_batch(&[9; 32], &[]), Ok(()));
        assert_eq!(limits.validate_batch(&[9; 32], &[header([9; 32])]), Ok(()));
    }

    #[test]
    fn rejects_oversized_batch() {
        let limits = HeaderSyncLimits::new(1).unwrap();
        assert_eq!(
            limits.validate_batch(&[9; 32], &[header([9; 32]), header([9; 32])]),
            Err(HeaderBatchError::ResponseExceedsLimit)
        );
    }

    #[test]
    fn validates_contiguous_linkage_and_rejects_gap() {
        let limits = HeaderSyncLimits::new(4).unwrap();
        let first = header([9; 32]);
        let second = header([1; 32]);
        let third = header([2; 32]);
        let id = |h: &BlockHeader| {
            if h.previous_block_hash == [9; 32] {
                [1; 32]
            } else if h.previous_block_hash == [1; 32] {
                [2; 32]
            } else {
                [3; 32]
            }
        };
        assert_eq!(
            limits.validate_batch_linkage(&[9; 32], &[first.clone(), second.clone(), third], id),
            Ok(())
        );
        let disconnected = header([8; 32]);
        assert_eq!(
            limits.validate_batch_linkage(&[9; 32], &[first, disconnected], id),
            Err(HeaderBatchError::HeadersAreNotContiguous)
        );
    }

    #[test]
    fn rejects_header_batches_that_repeat_the_anchor_or_an_identifier() {
        let limits = HeaderSyncLimits::new(4).unwrap();
        let first = header([9; 32]);
        let second = header([1; 32]);
        let id = |h: &BlockHeader| {
            if h.previous_block_hash == [9; 32] {
                [1; 32]
            } else {
                [9; 32]
            }
        };
        let repeats_anchor = |_: &BlockHeader| [9; 32];
        assert_eq!(
            limits.validate_batch_linkage(&[9; 32], &[first.clone()], repeats_anchor),
            Err(HeaderBatchError::DuplicateHeaderIdentifier)
        );
        assert_eq!(
            limits.validate_batch_linkage(&[9; 32], &[first, second], id),
            Err(HeaderBatchError::DuplicateHeaderIdentifier)
        );
    }

    #[test]
    fn next_locator_advances_to_last_header_and_stays_put_on_empty_batch() {
        let limits = HeaderSyncLimits::new(3).unwrap();
        let first = header([9; 32]);
        let second = header([1; 32]);
        let id = |h: &BlockHeader| {
            if h.previous_block_hash == [9; 32] {
                [1; 32]
            } else {
                [2; 32]
            }
        };
        assert_eq!(limits.next_locator(&[9; 32], &[], id), Ok([9; 32]));
        assert_eq!(
            limits.next_locator(&[9; 32], &[first, second], id),
            Ok([2; 32])
        );
    }

    #[test]
    fn rejects_batch_not_extending_locator() {
        let limits = HeaderSyncLimits::new(2).unwrap();
        assert_eq!(
            limits.validate_batch(&[9; 32], &[header([8; 32])]),
            Err(HeaderBatchError::FirstHeaderDoesNotExtendLocator)
        );
    }
}

/// Stateful, transport-neutral header synchronization cursor.
///
/// A peer adapter creates a request from this cursor, downloads a bounded
/// response, and passes each header through its consensus validator before
/// committing the new cursor. A failed validation leaves the cursor unchanged,
/// so malformed peer data cannot move synchronization past an unvalidated
/// header batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderSyncCursor {
    locator_tip: Hash256,
    limits: HeaderSyncLimits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderSyncAcceptError<E> {
    Batch(HeaderBatchError),
    Consensus(E),
}

impl HeaderSyncCursor {
    pub fn new(locator_tip: Hash256, limits: HeaderSyncLimits) -> Result<Self, HeaderBatchError> {
        if limits.max_headers_per_request == 0 {
            return Err(HeaderBatchError::ZeroRequestLimit);
        }
        Ok(Self {
            locator_tip,
            limits,
        })
    }

    pub fn locator_tip(&self) -> Hash256 {
        self.locator_tip
    }

    pub fn request(&self) -> Result<HeaderBatchRequest, HeaderBatchError> {
        self.limits.request(self.locator_tip)
    }

    /// Validate linkage and every header with the caller's consensus validator.
    ///
    /// The supplied validator must check proof of work, expected difficulty,
    /// timestamp rules, and any network-specific header constraints. The cursor
    /// advances only if the entire batch succeeds. Empty batches are accepted
    /// without changing the cursor.
    pub fn accept_batch<E, F, I>(
        &mut self,
        headers: &[BlockHeader],
        header_id: I,
        mut validate_consensus: F,
    ) -> Result<Hash256, HeaderSyncAcceptError<E>>
    where
        I: Fn(&BlockHeader) -> Hash256,
        F: FnMut(&BlockHeader) -> Result<(), E>,
    {
        self.limits
            .validate_batch_linkage(&self.locator_tip, headers, &header_id)
            .map_err(HeaderSyncAcceptError::Batch)?;

        for header in headers {
            validate_consensus(header).map_err(HeaderSyncAcceptError::Consensus)?;
        }

        let next = headers.last().map(&header_id).unwrap_or(self.locator_tip);
        self.locator_tip = next;
        Ok(next)
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;

    fn header(parent: Hash256, timestamp: u64) -> BlockHeader {
        BlockHeader {
            version: 1,
            previous_block_hash: parent,
            transaction_merkle_root: [2; 32],
            timestamp,
            target: [3; 32],
            nonce: 0,
        }
    }

    #[test]
    fn cursor_advances_only_after_entire_batch_passes_consensus() {
        let mut cursor = HeaderSyncCursor::new([9; 32], HeaderSyncLimits::new(4).unwrap()).unwrap();
        let first = header([9; 32], 1);
        let second = header([1; 32], 2);
        let id = |header: &BlockHeader| [header.timestamp as u8; 32];

        assert_eq!(cursor.request().unwrap().locator_tip, [9; 32]);
        let result = cursor.accept_batch(&[first.clone(), second.clone()], id, |header| {
            if header.timestamp == 2 {
                Err("invalid second header")
            } else {
                Ok(())
            }
        });
        assert_eq!(
            result,
            Err(HeaderSyncAcceptError::Consensus("invalid second header"))
        );
        assert_eq!(cursor.locator_tip(), [9; 32]);

        assert_eq!(
            cursor.accept_batch(&[first, second], id, |_| Ok::<(), ()>(())),
            Ok([2; 32])
        );
        assert_eq!(cursor.locator_tip(), [2; 32]);
        assert_eq!(cursor.request().unwrap().locator_tip, [2; 32]);
    }

    #[test]
    fn cursor_keeps_anchor_for_empty_batch_and_rejects_bad_linkage() {
        let mut cursor = HeaderSyncCursor::new([9; 32], HeaderSyncLimits::new(2).unwrap()).unwrap();
        let id = |header: &BlockHeader| [header.timestamp as u8; 32];
        assert_eq!(
            cursor.accept_batch::<(), _, _>(&[], id, |_| Ok(())),
            Ok([9; 32])
        );
        assert_eq!(
            cursor.accept_batch(&[header([8; 32], 1)], id, |_| Ok::<(), ()>(())),
            Err(HeaderSyncAcceptError::Batch(
                HeaderBatchError::FirstHeaderDoesNotExtendLocator
            ))
        );
        assert_eq!(cursor.locator_tip(), [9; 32]);
    }
}
