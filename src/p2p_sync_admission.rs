//! Bridge bounded P2P block decoding into consensus-backed durable chainstate admission.
//!
//! This module assumes callers have already enforced the peer's requested block
//! batch membership and wire/encoding budgets. Every successfully admitted block
//! is followed by cumulative-work fork choice and, when warranted, a durable
//! chain reorganization.

use std::convert::Infallible;

use crate::block::Block;
use crate::node_chainstate::{NodeChainstate, NodeChainstateError};
use crate::pow::Hash256;
use crate::pow_engine::PowEngine;
use crate::transaction::Transaction;

/// Durable admission and chain-selection result for one decoded block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockAdmissionKind {
    /// Block extends the active tip and the active journal was advanced.
    ActiveTip,
    /// Block was validated/indexed on a side branch that did not win fork choice.
    SideBranch,
    /// Admission caused a greater-cumulative-work branch to become active.
    Reorganized,
}

/// Compact outcome for a successfully admitted block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockAdmission {
    pub block_hash: Hash256,
    pub height: u64,
    pub kind: BlockAdmissionKind,
}

/// Consensus validate, durably admit, then select and activate the best-work tip.
///
/// First attempts active-tip extension. Only the explicit parent-mismatch case
/// falls back to side-branch admission; all other validation/storage failures
/// propagate. Fork choice is cumulative proof of work and activation revalidates
/// the candidate branch and commits its state transition to the journal.
pub fn admit_decoded_block<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    engine: &E,
    block: &Block,
    transactions: &[Transaction],
    adjusted_time: u64,
) -> Result<BlockAdmission, NodeChainstateError<Infallible>> {
    let mut outcome = match chainstate.accept_block(engine, &block.header, transactions, adjusted_time) {
        Ok((connected, _journal_sequence)) => BlockAdmission {
            block_hash: connected.block_hash,
            height: connected.height,
            kind: BlockAdmissionKind::ActiveTip,
        },
        Err(NodeChainstateError::CandidateDoesNotExtendActiveTip) => {
            let connected = chainstate.accept_side_branch_block(
                engine,
                &block.header,
                transactions,
                adjusted_time,
            )?;
            BlockAdmission {
                block_hash: connected.block_hash,
                height: connected.height,
                kind: BlockAdmissionKind::SideBranch,
            }
        }
        Err(error) => return Err(error),
    };

    if chainstate
        .reorganize_to_best_work_tip(engine, adjusted_time)?
        .is_some()
    {
        outcome.kind = BlockAdmissionKind::Reorganized;
    }

    Ok(outcome)
}

fn validate_batch_cardinality(
    block_count: usize,
    transaction_batch_count: usize,
) -> Result<(), NodeChainstateError<Infallible>> {
    if block_count == transaction_batch_count {
        return Ok(());
    }
    Err(NodeChainstateError::DecodedBatchLengthMismatch {
        block_count,
        transaction_batch_count,
    })
}

/// Admit a batch in its supplied order, stopping on the first invalid block.
/// Earlier blocks may already have been durably accepted when an error occurs.
pub fn admit_decoded_batch<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    engine: &E,
    blocks: &[Block],
    decoded_transactions: &[Vec<Transaction>],
    adjusted_time: u64,
) -> Result<Vec<BlockAdmission>, NodeChainstateError<Infallible>> {
    validate_batch_cardinality(blocks.len(), decoded_transactions.len())?;
    let mut outcomes = Vec::with_capacity(blocks.len());
    for (block, transactions) in blocks.iter().zip(decoded_transactions) {
        outcomes.push(admit_decoded_block(
            chainstate,
            engine,
            block,
            transactions,
            adjusted_time,
        )?);
    }
    Ok(outcomes)
}


#[cfg(test)]
mod tests {
    use super::validate_batch_cardinality;
    use crate::node_chainstate::NodeChainstateError;
    use std::convert::Infallible;

    #[test]
    fn accepts_matching_batch_cardinality_including_empty_batches() {
        assert!(validate_batch_cardinality(0, 0).is_ok());
        assert!(validate_batch_cardinality(3, 3).is_ok());
    }

    #[test]
    fn reports_both_counts_when_batch_cardinality_differs() {
        assert!(matches!(
            validate_batch_cardinality(2, 1),
            Err(NodeChainstateError::DecodedBatchLengthMismatch {
                block_count: 2,
                transaction_batch_count: 1,
            })
        ));
        assert!(matches!(
            validate_batch_cardinality(1, 2),
            Err(NodeChainstateError::DecodedBatchLengthMismatch {
                block_count: 1,
                transaction_batch_count: 2,
            })
        ));
        assert!(matches!(
            validate_batch_cardinality(usize::MAX, 0),
            Err(NodeChainstateError::DecodedBatchLengthMismatch {
                block_count: usize::MAX,
                transaction_batch_count: 0,
            })
        ));
        assert!(matches!(
            validate_batch_cardinality(0, usize::MAX),
            Err(NodeChainstateError::DecodedBatchLengthMismatch {
                block_count: 0,
                transaction_batch_count: usize::MAX,
            })
        ));
    }
}
