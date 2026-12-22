//! Glue between validated chainstate, the mining template builder, and the
//! node-owned active-work registry.
//!
//! This is an in-process service layer. It does not provide networking, own
//! mempool storage, define wallet payout policy, or persist job IDs.

use crate::block_validation::ConnectedBlock;
use crate::coinbase_builder::{
    build_coinbase_transaction_with_extra_nonce, BuiltCoinbase, CoinbaseBuildError,
};
use crate::header::BlockHeader;
use crate::mempool::Mempool;
use crate::mining_template::{build_mining_work, MiningTemplateError};
use crate::node_chainstate::{NodeChainstate, NodeChainstateError, ReorganizationBlockError};
use crate::pow_engine::PowEngine;
use crate::reorganization::{plan_reorganization, ReorganizationPlanError};
use crate::transaction::Transaction;
use crate::transaction_hash::TransactionEncodingLimits;
use crate::work_protocol::{CandidateBlock, MiningWork};
use crate::work_registry::{NodeWorkRegistry, WorkRegistryError};
use std::convert::Infallible;

/// Failure while preparing or validating miner work.
#[derive(Debug)]
pub enum MiningServiceError {
    Template(MiningTemplateError),
    Coinbase(CoinbaseBuildError),
    MempoolStale,
    FeeOverflow,
    Registry(WorkRegistryError),
    Chainstate(NodeChainstateError<Infallible>),
    ReorganizationPlan(ReorganizationPlanError),
    ReorganizationBlocks(ReorganizationBlockError),
    WorkSequenceExhausted,
    WorkSequenceMismatch,
}

/// Node-owned monotonic counters for a single active mining-work stream.
///
/// Keep one instance alongside its registry. Persist or namespace job IDs
/// across process restarts before accepting remote miner responses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MiningWorkSequence {
    extra_nonce: u64,
    job_id: u64,
}

impl MiningWorkSequence {
    pub const fn new(first_job_id: u64, initial_extra_nonce: u64) -> Self {
        Self {
            extra_nonce: initial_extra_nonce,
            job_id: first_job_id,
        }
    }

    pub const fn current(&self) -> (u64, u64) {
        (self.job_id, self.extra_nonce)
    }

    fn next(&self) -> Result<Self, MiningServiceError> {
        Ok(Self {
            job_id: self
                .job_id
                .checked_add(1)
                .ok_or(MiningServiceError::WorkSequenceExhausted)?,
            extra_nonce: self
                .extra_nonce
                .checked_add(1)
                .ok_or(MiningServiceError::WorkSequenceExhausted)?,
        })
    }

    /// Build and publish the first job in this sequence.
    pub fn publish_initial(
        &self,
        chainstate: &NodeChainstate,
        registry: &NodeWorkRegistry,
        mempool: &Mempool,
        payout_script: Vec<u8>,
        max_transaction_bytes: usize,
        timestamp: u64,
        adjusted_time: u64,
        max_attempts: u64,
    ) -> Result<(MiningWork, Vec<Transaction>), MiningServiceError> {
        let (work, transactions) = build_active_mempool_work_with_extra_nonce(
            chainstate,
            mempool,
            payout_script,
            self.extra_nonce,
            max_transaction_bytes,
            timestamp,
            adjusted_time,
            self.job_id,
            max_attempts,
        )?;
        registry
            .publish(work.clone())
            .map_err(MiningServiceError::Registry)?;
        Ok((work, transactions))
    }

    /// Consume a validated exhaustion report and publish the next coinbase
    /// commitment/template. Sequence counters advance only after registry
    /// replacement succeeds, so stale reports and build failures are retry-safe.
    pub fn rollover_exhausted(
        &mut self,
        chainstate: &NodeChainstate,
        registry: &NodeWorkRegistry,
        mempool: &Mempool,
        exhausted_job_id: u64,
        attempts: u64,
        payout_script: Vec<u8>,
        max_transaction_bytes: usize,
        timestamp: u64,
        adjusted_time: u64,
        max_attempts: u64,
    ) -> Result<(MiningWork, Vec<Transaction>), MiningServiceError> {
        if exhausted_job_id != self.job_id {
            return Err(MiningServiceError::WorkSequenceMismatch);
        }
        // Reject stale or incomplete reports before doing template assembly.
        // The registry rechecks under lock when the replacement is committed.
        registry
            .validate_exhausted(exhausted_job_id, attempts)
            .map_err(MiningServiceError::Registry)?;
        let next = self.next()?;
        let (work, transactions) = build_active_mempool_work_with_extra_nonce(
            chainstate,
            mempool,
            payout_script,
            next.extra_nonce,
            max_transaction_bytes,
            timestamp,
            adjusted_time,
            next.job_id,
            max_attempts,
        )?;
        registry
            .replace_exhausted(exhausted_job_id, attempts, work.clone())
            .map_err(MiningServiceError::Registry)?;
        *self = next;
        Ok((work, transactions))
    }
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

/// Build the coinbase using cumulative subsidy recorded by the validated
/// active tip and fees calculated by trusted transaction validation.
///
/// This deliberately does not accept a miner-supplied subsidy or infer fees
/// from unvalidated transactions. The payout script is selected by trusted
/// wallet/node policy.
pub fn build_active_coinbase(
    chainstate: &NodeChainstate,
    validated_fees: u64,
    payout_script: Vec<u8>,
) -> Result<BuiltCoinbase, MiningServiceError> {
    build_active_coinbase_with_extra_nonce(chainstate, validated_fees, payout_script, 0)
}

/// Build a coinbase with the caller's node-managed extra-nonce value.
pub fn build_active_coinbase_with_extra_nonce(
    chainstate: &NodeChainstate,
    validated_fees: u64,
    payout_script: Vec<u8>,
    extra_nonce: u64,
) -> Result<BuiltCoinbase, MiningServiceError> {
    let issued_subsidy = chainstate.active_tip().cumulative_subsidy_issued;
    let limits: TransactionEncodingLimits = chainstate.validation_params().transaction_limits;
    build_coinbase_transaction_with_extra_nonce(
        issued_subsidy,
        u128::from(validated_fees),
        payout_script,
        extra_nonce,
        limits,
    )
    .map_err(MiningServiceError::Coinbase)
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

/// Assemble a complete mining job and retain the exact transaction body
/// represented by its merkle root. The caller may publish the work and keep
/// this body until the job is accepted or invalidated.
pub fn build_active_mempool_work(
    chainstate: &NodeChainstate,
    mempool: &Mempool,
    payout_script: Vec<u8>,
    max_transaction_bytes: usize,
    timestamp: u64,
    adjusted_time: u64,
    job_id: u64,
    max_attempts: u64,
) -> Result<(MiningWork, Vec<Transaction>), MiningServiceError> {
    if mempool
        .active_tip_hash()
        .is_some_and(|tip| tip != chainstate.active_tip().hash)
    {
        return Err(MiningServiceError::MempoolStale);
    }
    let selected = mempool.select(max_transaction_bytes);
    let fees = selected.iter().try_fold(0u64, |total, entry| {
        total
            .checked_add(entry.fee())
            .ok_or(MiningServiceError::FeeOverflow)
    })?;
    let coinbase = build_active_coinbase(chainstate, fees, payout_script)?;
    let mut transactions = Vec::with_capacity(selected.len() + 1);
    transactions.push(coinbase.transaction);
    transactions.extend(
        selected
            .into_iter()
            .map(|entry| entry.transaction().clone()),
    );
    let work = crate::mining_template::build_mining_work(
        chainstate.index(),
        chainstate.validation_params(),
        chainstate.active_tip().hash,
        &transactions,
        timestamp,
        adjusted_time,
        job_id,
        max_attempts,
    )
    .map_err(MiningServiceError::Template)?;
    Ok((work, transactions))
}

/// Assemble a complete mining job using an explicit extra-nonce value.
pub fn build_active_mempool_work_with_extra_nonce(
    chainstate: &NodeChainstate,
    mempool: &Mempool,
    payout_script: Vec<u8>,
    extra_nonce: u64,
    max_transaction_bytes: usize,
    timestamp: u64,
    adjusted_time: u64,
    job_id: u64,
    max_attempts: u64,
) -> Result<(MiningWork, Vec<Transaction>), MiningServiceError> {
    if mempool
        .active_tip_hash()
        .is_some_and(|tip| tip != chainstate.active_tip().hash)
    {
        return Err(MiningServiceError::MempoolStale);
    }
    let selected = mempool.select(max_transaction_bytes);
    let fees = selected.iter().try_fold(0u64, |total, entry| {
        total
            .checked_add(entry.fee())
            .ok_or(MiningServiceError::FeeOverflow)
    })?;
    let coinbase =
        build_active_coinbase_with_extra_nonce(chainstate, fees, payout_script, extra_nonce)?;
    let mut transactions = Vec::with_capacity(selected.len() + 1);
    transactions.push(coinbase.transaction);
    transactions.extend(
        selected
            .into_iter()
            .map(|entry| entry.transaction().clone()),
    );
    let work = crate::mining_template::build_mining_work(
        chainstate.index(),
        chainstate.validation_params(),
        chainstate.active_tip().hash,
        &transactions,
        timestamp,
        adjusted_time,
        job_id,
        max_attempts,
    )
    .map_err(MiningServiceError::Template)?;
    Ok((work, transactions))
}

/// Select transactions from a chain-bound mempool, derive their aggregate fee,
/// build the coinbase, and publish a complete mining job.
pub fn publish_active_mempool_work(
    chainstate: &NodeChainstate,
    registry: &NodeWorkRegistry,
    mempool: &Mempool,
    payout_script: Vec<u8>,
    max_transaction_bytes: usize,
    timestamp: u64,
    adjusted_time: u64,
    job_id: u64,
    max_attempts: u64,
) -> Result<MiningWork, MiningServiceError> {
    let (work, _) = build_active_mempool_work(
        chainstate,
        mempool,
        payout_script,
        max_transaction_bytes,
        timestamp,
        adjusted_time,
        job_id,
        max_attempts,
    )?;
    registry
        .publish(work.clone())
        .map_err(MiningServiceError::Registry)?;
    Ok(work)
}

#[cfg(test)]
mod work_sequence_tests {
    use super::*;

    #[test]
    fn work_sequence_advances_both_counters_with_checked_arithmetic() {
        let sequence = MiningWorkSequence::new(10, 20);
        let next = sequence.next().unwrap();
        assert_eq!(next.current(), (11, 21));
    }

    #[test]
    fn work_sequence_refuses_job_id_or_extra_nonce_wraparound() {
        let job_overflow = MiningWorkSequence::new(u64::MAX, 0);
        assert!(matches!(
            job_overflow.next(),
            Err(MiningServiceError::WorkSequenceExhausted)
        ));

        let nonce_overflow = MiningWorkSequence::new(0, u64::MAX);
        assert!(matches!(
            nonce_overflow.next(),
            Err(MiningServiceError::WorkSequenceExhausted)
        ));
    }
}

/// Accept a miner candidate and refresh the mempool after the block commits.
///
/// The returned transaction IDs are entries dropped during revalidation. This
/// includes transactions confirmed by the new block and transactions invalidated
/// by its UTXO changes. The underlying candidate acceptance remains identical to
/// `accept_miner_candidate` and still performs full consensus validation.
pub fn accept_miner_candidate_with_mempool<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    registry: &NodeWorkRegistry,
    engine: &E,
    candidate: &CandidateBlock,
    transactions: &[Transaction],
    adjusted_time: u64,
    mempool: &mut Mempool,
) -> Result<(AcceptedMinerBlock, Vec<[u8; 32]>), MiningServiceError> {
    let accepted = accept_miner_candidate(
        chainstate,
        registry,
        engine,
        candidate,
        transactions,
        adjusted_time,
    )?;
    let dropped_transactions = mempool.revalidate(chainstate);
    Ok((accepted, dropped_transactions))
}

/// Accept a validated active-chain extension from a non-mining ingestion path,
/// then rebuild the mempool against the newly committed chainstate.
///
/// Callers should use this boundary for externally received blocks whenever a
/// mempool is present. Failed validation leaves the mempool untouched.
pub fn accept_block_with_mempool<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    engine: &E,
    header: &BlockHeader,
    transactions: &[Transaction],
    adjusted_time: u64,
    mempool: &mut Mempool,
) -> Result<(ConnectedBlock, u64, Vec<[u8; 32]>), MiningServiceError> {
    let (connected, journal_sequence) = chainstate
        .accept_block(engine, header, transactions, adjusted_time)
        .map_err(MiningServiceError::Chainstate)?;
    let dropped_transactions = mempool.revalidate(chainstate);
    Ok((connected, journal_sequence, dropped_transactions))
}

/// Execute a greater-work branch switch and reconcile the mempool atomically
/// with respect to chainstate failure. Disconnected transactions are captured
/// before the durable reorganization, then re-admitted against the new UTXO set.
pub fn reorganize_to_with_mempool<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    engine: &E,
    target_tip_hash: &[u8; 32],
    adjusted_time: u64,
    mempool: &mut Mempool,
) -> Result<
    (
        crate::reorganization::ReorganizationPlan,
        u64,
        Vec<[u8; 32]>,
    ),
    MiningServiceError,
> {
    let plan = plan_reorganization(
        chainstate.index(),
        &chainstate.active_tip().hash,
        target_tip_hash,
    )
    .map_err(MiningServiceError::ReorganizationPlan)?;
    let mut disconnected_hashes = plan.disconnect.clone();
    disconnected_hashes.reverse();
    let disconnected_transactions = chainstate
        .transactions_for_blocks(&disconnected_hashes)
        .map_err(MiningServiceError::ReorganizationBlocks)?;
    let (committed_plan, sequence) = chainstate
        .reorganize_to(engine, target_tip_hash, adjusted_time)
        .map_err(MiningServiceError::Chainstate)?;
    let dropped = mempool.reconcile_reorganization(chainstate, disconnected_transactions);
    Ok((committed_plan, sequence, dropped))
}

/// Select and commit the greatest-work indexed branch, then reconcile the mempool.
///
/// Disconnected transactions are loaded before the durable chainstate commit, so
/// a missing or undecodable block body cannot leave the mempool partially changed.
/// Returns an empty outcome when the active tip is already the greatest-work tip.
pub fn reorganize_to_best_work_tip_with_mempool<E: PowEngine>(
    chainstate: &mut NodeChainstate,
    engine: &E,
    adjusted_time: u64,
    mempool: &mut Mempool,
) -> Result<
    (
        Option<(crate::reorganization::ReorganizationPlan, u64)>,
        Vec<[u8; 32]>,
    ),
    MiningServiceError,
> {
    let (target_tip, plan) = chainstate
        .best_indexed_reorganization()
        .map_err(MiningServiceError::ReorganizationPlan)?;
    if target_tip == chainstate.active_tip().hash {
        return Ok((None, Vec::new()));
    }

    let mut disconnected_hashes = plan.disconnect.clone();
    disconnected_hashes.reverse();
    let disconnected_transactions = chainstate
        .transactions_for_blocks(&disconnected_hashes)
        .map_err(MiningServiceError::ReorganizationBlocks)?;
    let committed = chainstate
        .reorganize_to_best_work_tip(engine, adjusted_time)
        .map_err(MiningServiceError::Chainstate)?
        .expect("the selected best-work tip changed without an intervening mutation");
    let dropped = mempool.reconcile_reorganization(chainstate, disconnected_transactions);
    Ok((Some(committed), dropped))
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
