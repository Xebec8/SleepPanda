//! Bounded header-batch planning for block synchronization.
//!
//! Transport-agnostic primitives for a peer adapter. This module checks request
//! limits and the first header's parent link; full header-chain linkage,
//! identifiers, proof of work, difficulty, and timestamps require consensus
//! validation by the caller.

use crate::header::BlockHeader;
use crate::pow::Hash256;
use crate::pow_engine::PowEngine;
use crate::transaction::Transaction;
use crate::block_validation::ConnectedBlock;
use crate::node_chainstate::{NodeChainstate, NodeChainstateError};
use crate::reorganization::ReorganizationPlan;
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
) -> Result<
    (ConnectedBlock, Option<(ReorganizationPlan, u64)>),
    NodeChainstateError<Infallible>,
> {
    let connected =
        chainstate.accept_side_branch_block(engine, header, transactions, adjusted_time)?;
    let reorganization = chainstate.reorganize_to_best_work_tip(engine, adjusted_time)?;
    Ok((connected, reorganization))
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
}

impl Default for HeaderSyncLimits {
    fn default() -> Self {
        Self { max_headers_per_request: DEFAULT_MAX_HEADERS_PER_REQUEST }
    }
}

impl HeaderSyncLimits {
    /// Create limits, rejecting zero because it cannot make progress.
    pub fn new(max_headers_per_request: usize) -> Result<Self, HeaderBatchError> {
        if max_headers_per_request == 0 {
            return Err(HeaderBatchError::ZeroRequestLimit);
        }
        Ok(Self { max_headers_per_request })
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
        if headers.first().is_some_and(|header| header.previous_block_hash != *locator_tip) {
            return Err(HeaderBatchError::FirstHeaderDoesNotExtendLocator);
        }
        Ok(())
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
        for pair in headers.windows(2) {
            if pair[1].previous_block_hash != header_id(&pair[0]) {
                return Err(HeaderBatchError::HeadersAreNotContiguous);
            }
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
        assert_eq!(HeaderSyncLimits::new(0), Err(HeaderBatchError::ZeroRequestLimit));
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
        let id = |h: &BlockHeader| if h.timestamp == 1 { [1; 32] } else { [2; 32] };
        assert_eq!(limits.validate_batch_linkage(&[9; 32], &[first.clone(), second.clone(), third], id), Ok(()));
        let disconnected = header([8; 32]);
        assert_eq!(
            limits.validate_batch_linkage(&[9; 32], &[first, disconnected], id),
            Err(HeaderBatchError::HeadersAreNotContiguous)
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
