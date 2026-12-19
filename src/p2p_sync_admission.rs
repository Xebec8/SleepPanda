//! Bridge bounded P2P block decoding into consensus-backed durable chainstate admission.
//!
//! This module assumes callers have already enforced the peer's requested block
//! batch membership and wire/encoding budgets. It does not itself select peers
//! or trigger a chain reorganization when a side branch becomes best.

use std::convert::Infallible;

use crate::block::Block;
use crate::node_chainstate::{NodeChainstate, NodeChainstateError};
use crate::pow::Hash256;
use crate::pow_engine::PowEngine;
use crate::transaction::Transaction;

/// Durable admission result for one decoded block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockAdmissionKind {
    /// Block extends the active tip and the active journal was advanced.
    ActiveTip,
    /// Block was validated and indexed on a non-active branch.
    SideBranch,
}

/// Compact outcome for a successfully admitted block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockAdmission {
    pub block_hash: Hash256,
    pub height: u64,
    pub kind: BlockAdmissionKind,
}

/// Consensus validate and durably admit a decoded network block.
///
/// First attempts active-tip extension. Only the explicit parent-mismatch case
/// falls back to side-branch admission; every other validation/storage failure
/// is propagated unchanged. Side-branch admission stores the branch but does
/// not automatically reorganize the active chain.
pub fn admit_decoded_block<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    engine: &E,
    block: &Block,
    transactions: &[Transaction],
    adjusted_time: u64,
) -> Result<BlockAdmission, NodeChainstateError<Infallible>> {
    match chainstate.accept_block(engine, &block.header, transactions, adjusted_time) {
        Ok((connected, _journal_sequence)) => Ok(BlockAdmission {
            block_hash: connected.block_hash,
            height: connected.height,
            kind: BlockAdmissionKind::ActiveTip,
        }),
        Err(NodeChainstateError::CandidateDoesNotExtendActiveTip) => {
            let connected = chainstate.accept_side_branch_block(
                engine,
                &block.header,
                transactions,
                adjusted_time,
            )?;
            Ok(BlockAdmission {
                block_hash: connected.block_hash,
                height: connected.height,
                kind: BlockAdmissionKind::SideBranch,
            })
        }
        Err(error) => Err(error),
    }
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
    if blocks.len() != decoded_transactions.len() {
        return Err(NodeChainstateError::CandidateDoesNotExtendActiveTip);
    }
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
