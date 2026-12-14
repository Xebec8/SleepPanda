//! Glue between validated chainstate, the mining template builder, and the
//! node-owned active-work registry.
//!
//! This is an in-process service layer. It does not provide networking, a
//! mempool, coinbase construction, or persistence for job IDs.

use crate::block_validation::ConnectedBlock;
use crate::mining_template::{build_mining_work, MiningTemplateError};
use crate::node_chainstate::{NodeChainstate, NodeChainstateError};
use crate::pow_engine::PowEngine;
use crate::transaction::Transaction;
use crate::work_protocol::{CandidateBlock, MiningWork};
use crate::work_registry::{NodeWorkRegistry, WorkRegistryError};
use std::convert::Infallible;

/// Failure while preparing or validating miner work.
#[derive(Debug)]
pub enum MiningServiceError {
    Template(MiningTemplateError),
    Registry(WorkRegistryError),
    Chainstate(NodeChainstateError<Infallible>),
}

/// Outcome of accepting a fully validated miner candidate.
#[derive(Debug)]
pub struct AcceptedMinerBlock {
    pub connected: ConnectedBlock,
    pub journal_sequence: u64,
    /// False only if the registry lock was poisoned after the block commit.
    /// The chainstate remains authoritative and rejects old-parent work.
    pub work_invalidated: bool,
}

/// Build and publish work against the node's current active tip.
///
/// The transaction list must be assembled by trusted node code, with the
/// coinbase first and all fee/reward and spend checks completed before publication.
pub fn publish_active_work(
    chainstate: &NodeChainstate,
    registry: &NodeWorkRegistry,
    transactions: &[Transaction],
    timestamp: u64,
    adjusted_time: u64,
    job_id: u64,
    max_attempts: u64,
) -> Result<MiningWork, MiningServiceError> {
    let work = build_mining_work(
        chainstate.index(),
        chainstate.validation_params(),
        chainstate.active_tip().hash,
        transactions,
        timestamp,
        adjusted_time,
        job_id,
        max_attempts,
    )
    .map_err(MiningServiceError::Template)?;
    registry
        .publish(work.clone())
        .map_err(MiningServiceError::Registry)?;
    Ok(work)
}

/// Recheck a miner response, connect its complete block body, then invalidate
/// the consumed work snapshot. Full contextual validation and RandomX PoW are
/// repeated by NodeChainstate::accept_block; registry validation alone never
/// authorizes a block commit.
pub fn accept_miner_candidate<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    registry: &NodeWorkRegistry,
    engine: &E,
    candidate: &CandidateBlock,
    transactions: &[Transaction],
    adjusted_time: u64,
) -> Result<AcceptedMinerBlock, MiningServiceError> {
    registry
        .validate(engine, candidate)
        .map_err(MiningServiceError::Registry)?;

    let (connected, journal_sequence) = chainstate
        .accept_block(engine, &candidate.header, transactions, adjusted_time)
        .map_err(MiningServiceError::Chainstate)?;

    let work_invalidated = registry.invalidate().is_ok();
    Ok(AcceptedMinerBlock {
        connected,
        journal_sequence,
        work_invalidated,
    })
}
