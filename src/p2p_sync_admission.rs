//! Bridge bounded P2P block decoding into consensus-backed durable chainstate admission.
//!
//! This module assumes callers have already enforced the peer's requested block
//! batch membership and wire/encoding budgets. Every successfully admitted block
//! is followed by cumulative-work fork choice and, when warranted, a durable
//! chain reorganization.

use std::convert::Infallible;

use crate::block::Block;
use crate::mempool::Mempool;
use crate::node_chainstate::{NodeChainstate, NodeChainstateError};
use crate::pow::Hash256;
use crate::pow_engine::PowEngine;
use crate::transaction::Transaction;
use crate::transaction_hash::TransactionHashError;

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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockAdmission {
    pub block_hash: Hash256,
    pub height: u64,
    pub kind: BlockAdmissionKind,
    /// Exact branch-switch plan when this admission activated a new best-work tip.
    pub reorganization: Option<crate::reorganization::ReorganizationPlan>,
}

/// Errors while loading the stored block bodies needed for pool reconciliation.
#[derive(Debug)]
pub enum MempoolReconciliationError {
    BlockBodies(crate::node_chainstate::ReorganizationBlockError),
    TransactionIds(TransactionHashError),
    MissingReorganizationPlan,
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
    let mut outcome =
        match chainstate.accept_block(engine, &block.header, transactions, adjusted_time) {
            Ok((connected, _journal_sequence)) => BlockAdmission {
                block_hash: connected.block_hash,
                height: connected.height,
                kind: BlockAdmissionKind::ActiveTip,
                reorganization: None,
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
                    reorganization: None,
                }
            }
            Err(error) => return Err(error),
        };

    if let Some((plan, _journal_sequence)) =
        chainstate.reorganize_to_best_work_tip(engine, adjusted_time)?
    {
        outcome.kind = BlockAdmissionKind::Reorganized;
        outcome.reorganization = Some(plan);
    }

    Ok(outcome)
}

/// Update the transaction pool after the durable admission/fork-choice result.
///
/// For a reorganization, callers provide transactions from every newly connected
/// block and transactions recovered from every disconnected block. For a normal
/// active-tip extension, the connected block's transactions suffice. A side
/// branch that did not become active leaves the pool unchanged.
pub fn reconcile_mempool_after_admission(
    chainstate: &NodeChainstate,
    mempool: &mut Mempool,
    kind: BlockAdmissionKind,
    newly_connected_transactions: &[Transaction],
    disconnected_transactions: impl IntoIterator<Item = Transaction>,
) -> Result<Vec<[u8; 32]>, TransactionHashError> {
    match kind {
        BlockAdmissionKind::ActiveTip => {
            mempool.reconcile_active_block_transactions(chainstate, newly_connected_transactions)
        }
        BlockAdmissionKind::Reorganized => {
            Ok(mempool.reconcile_reorganization(chainstate, disconnected_transactions))
        }
        BlockAdmissionKind::SideBranch => Ok(Vec::new()),
    }
}

/// Reconcile the pool directly from a block-admission result.
////
//// A reorganization uses the exact plan retained by admission, loading both
//// branches' transactions from durable block storage. Normal extensions use
//// the just-admitted block's decoded transactions; side branches do nothing.
pub fn reconcile_mempool_for_admission(
    chainstate: &NodeChainstate,
    mempool: &mut Mempool,
    admission: &BlockAdmission,
    admitted_transactions: &[Transaction],
) -> Result<Vec<[u8; 32]>, MempoolReconciliationError> {
    match admission.kind {
        BlockAdmissionKind::ActiveTip => mempool
            .reconcile_active_block_transactions(chainstate, admitted_transactions)
            .map_err(MempoolReconciliationError::TransactionIds),
        BlockAdmissionKind::SideBranch => Ok(Vec::new()),
        BlockAdmissionKind::Reorganized => {
            let plan = admission
                .reorganization
                .as_ref()
                .ok_or(MempoolReconciliationError::MissingReorganizationPlan)?;
            reconcile_mempool_for_reorganization(chainstate, mempool, plan)
        }
    }
}

/// Reconcile the pool from the committed branch-switch plan.
///
/// Disconnected blocks are read in reverse plan order (ancestor first), so
/// transactions are reconsidered in dependency order. Transactions on the
/// replacement branch are removed from the pool before the final revalidation.
pub fn reconcile_mempool_for_reorganization(
    chainstate: &NodeChainstate,
    mempool: &mut Mempool,
    plan: &crate::reorganization::ReorganizationPlan,
) -> Result<Vec<[u8; 32]>, MempoolReconciliationError> {
    let connected = chainstate
        .transactions_for_blocks(&plan.connect)
        .map_err(MempoolReconciliationError::BlockBodies)?;
    let mut disconnected_hashes = plan.disconnect.clone();
    disconnected_hashes.reverse();
    let disconnected = chainstate
        .transactions_for_blocks(&disconnected_hashes)
        .map_err(MempoolReconciliationError::BlockBodies)?;

    let mut dropped = mempool.reconcile_reorganization(chainstate, disconnected);
    let confirmed_ids = connected
        .iter()
        .map(|transaction| {
            crate::transaction_hash::transaction_id(
                transaction,
                chainstate.validation_params().transaction_limits,
            )
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(MempoolReconciliationError::TransactionIds)?;
    dropped.extend(mempool.reconcile_active_block(chainstate, &confirmed_ids));
    dropped.sort();
    dropped.dedup();
    Ok(dropped)
}


/// Errors from admitting a decoded batch while keeping the mempool synchronized.
#[derive(Debug)]
pub enum BatchAdmissionError {
    Admission(NodeChainstateError<Infallible>),
    Reconciliation(MempoolReconciliationError),
}

/// Admit decoded blocks in order and reconcile the mempool after every durable
/// active-chain change. A side-branch block leaves the pool untouched; a block
/// that triggers a reorganization reconciles against the exact committed plan.
///
/// As with `admit_decoded_batch`, earlier blocks may already be committed if a
/// later block fails. The mempool is reconciled immediately after each successful
/// admission, so it remains bound to the latest committed active tip on return.
pub fn admit_decoded_batch_with_mempool<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    engine: &E,
    blocks: &[Block],
    decoded_transactions: &[Vec<Transaction>],
    adjusted_time: u64,
    mempool: &mut Mempool,
) -> Result<(Vec<BlockAdmission>, Vec<[u8; 32]>), BatchAdmissionError> {
    validate_batch_cardinality(blocks.len(), decoded_transactions.len())
        .map_err(BatchAdmissionError::Admission)?;

    let mut outcomes = Vec::with_capacity(blocks.len());
    let mut dropped = Vec::new();
    for (block, transactions) in blocks.iter().zip(decoded_transactions) {
        let admission = admit_decoded_block(
            chainstate,
            engine,
            block,
            transactions,
            adjusted_time,
        )
        .map_err(BatchAdmissionError::Admission)?;
        let newly_dropped = reconcile_mempool_for_admission(
            chainstate,
            mempool,
            &admission,
            transactions,
        )
        .map_err(BatchAdmissionError::Reconciliation)?;
        dropped.extend(newly_dropped);
        outcomes.push(admission);
    }

    dropped.sort();
    dropped.dedup();
    Ok((outcomes, dropped))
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
    fn validates_batch_cardinality_across_small_count_matrix() {
        for block_count in 0..=8 {
            for transaction_batch_count in 0..=8 {
                let result = validate_batch_cardinality(block_count, transaction_batch_count);
                if block_count == transaction_batch_count {
                    assert!(
                        result.is_ok(),
                        "matching counts should be accepted: {block_count}"
                    );
                } else {
                    assert!(matches!(
                        result,
                        Err(NodeChainstateError::DecodedBatchLengthMismatch {
                            block_count: reported_blocks,
                            transaction_batch_count: reported_batches,
                        }) if reported_blocks == block_count
                            && reported_batches == transaction_batch_count
                    ), "mismatch should report exact counts: blocks={block_count}, batches={transaction_batch_count}");
                }
            }
        }
    }

    #[test]
    fn reports_batch_cardinality_mismatches_at_usize_boundaries() {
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
