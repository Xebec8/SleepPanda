//! Contextual v1 block validation and atomic UTXO connection.
//!
//! This is the first orchestration layer joining the existing consensus
//! primitives. It validates all header commitments and branch context before
//! applying the transaction transition. The supplied branch index must contain
//! only previously accepted blocks, and its network parameters must be trusted.

use crate::block_index::{BlockIndexError, BranchBlockIndex, IndexedBlock};
use crate::block_transaction_transition::{
    apply_validated_block_transactions_with_context, BlockTransactionTransitionError,
};
use crate::block_transactions::{validate_block_transactions, validate_coinbase_extra_nonce_commitment, BlockTransactionError};
use crate::difficulty::{expected_target_for_candidate_branch, BranchRetargetError};
use crate::header::{BlockHeader, HeaderTargetError};
use crate::merkle::{transaction_merkle_root, MerkleError};
use crate::pow::Hash256;
use crate::pow_engine::{check_header_pow, PowEngine};
use crate::signing::NETWORK_ID_LENGTH;
use crate::timestamp::{validate_candidate_timestamp, TimestampValidationError};
use crate::transaction::Transaction;
use crate::transaction_hash::{transaction_id, TransactionEncodingLimits, TransactionHashError};
use crate::utxo::{BlockUndo, UtxoSet};
use crate::utxo_store::{ChainstateJournal, UtxoStoreError};
use std::path::Path;

/// Trusted network-specific parameters required for contextual validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockValidationParams {
    pub network_pow_limit: Hash256,
    pub retarget_interval: u64,
    pub target_timespan_seconds: u64,
    pub max_timespan_factor: u64,
    /// Maximum full serialized coinbase transaction size, including framing fields.
    pub max_coinbase_transaction_bytes: usize,
    pub transaction_limits: TransactionEncodingLimits,
}

/// Result of successfully validating and connecting a block.
#[derive(Debug)]
pub struct ConnectedBlock {
    /// RandomX digest; also the v1 block identifier.
    pub block_hash: Hash256,
    pub height: u64,
    pub fees: u64,
    pub undo: BlockUndo,
}

/// Failure while validating or connecting a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockValidationError {
    UnsupportedHeaderVersion(u32),
    UnknownParent,
    CandidateHeightOverflow,
    DuplicateBlockHash,
    HeaderTarget(HeaderTargetError),
    Difficulty(BranchRetargetError),
    Timestamp(TimestampValidationError),
    TransactionHash(TransactionHashError),
    Merkle(MerkleError),
    MerkleRootMismatch,
    BlockEncoding(crate::block::BlockEncodingError),
    ProofOfWorkEngineFailure,
    InsufficientProofOfWork,
    BlockTransaction(BlockTransactionTransitionError),
    BlockIndex(BlockIndexError),
    ChainstateStore,
    SubsidyIssuanceOverflow,
}

impl From<TransactionHashError> for BlockValidationError {
    fn from(error: TransactionHashError) -> Self {
        Self::TransactionHash(error)
    }
}

/// Validate a candidate block against its exact parent branch, then connect its
/// transactions atomically to the supplied UTXO set.
///
/// The RandomX key is selected from the candidate parent's ancestry. The
/// candidate block identifier is the recomputed RandomX digest over the exact
/// 116-byte serialized header. No block-index insertion occurs here: the
/// caller must persist/connect the returned undo record and only then index
/// the accepted block as validated.
#[allow(clippy::too_many_arguments)]
pub fn validate_and_connect_block<E: PowEngine>(
    engine: &E,
    index: &BranchBlockIndex,
    utxos: &mut UtxoSet,
    header: &BlockHeader,
    transactions: &[Transaction],
    params: &BlockValidationParams,
    adjusted_time: u64,
    network_id: &[u8; NETWORK_ID_LENGTH],
) -> Result<ConnectedBlock, BlockValidationError> {
    validate_and_connect_block_with_timestamp_params(
        engine, index, utxos, header, transactions, params, adjusted_time,
        network_id, crate::timestamp::MEDIAN_TIME_PAST_WINDOW,
        crate::timestamp::MAX_FUTURE_BLOCK_TIME_SECONDS,
    )
}

/// Validate and connect using explicit network-profile timestamp parameters.
#[allow(clippy::too_many_arguments)]
pub fn validate_and_connect_block_with_timestamp_params<E: PowEngine>(
    engine: &E,
    index: &BranchBlockIndex,
    utxos: &mut UtxoSet,
    header: &BlockHeader,
    transactions: &[Transaction],
    params: &BlockValidationParams,
    adjusted_time: u64,
    network_id: &[u8; NETWORK_ID_LENGTH],
    median_time_past_window_blocks: u64,
    future_time_allowance_seconds: u64,
) -> Result<ConnectedBlock, BlockValidationError> {
    if header.version != 1 {
        return Err(BlockValidationError::UnsupportedHeaderVersion(
            header.version,
        ));
    }

    // Reject malformed transaction structure before hashing transactions or
    // invoking the proof-of-work engine. The transition layer repeats this
    // check at its own public boundary.
    validate_block_transactions(transactions).map_err(|error| {
        BlockValidationError::BlockTransaction(BlockTransactionTransitionError::Structure(error))
    })?;
    validate_coinbase_extra_nonce_commitment(&transactions[0]).map_err(|error| {
        BlockValidationError::BlockTransaction(BlockTransactionTransitionError::Structure(error))
    })?;
    // Apply the dedicated coinbase ceiling before transaction hashing or PoW.
    // The general transaction ceiling may be larger, but coinbase must obey
    // its own network-policy limit.
    transactions[0]
        .serialize_with_max_bytes(params.max_coinbase_transaction_bytes)
        .map_err(|_| {
            BlockValidationError::BlockEncoding(
                crate::block::BlockEncodingError::TransactionTooLarge,
            )
        })?;
    let parent = index
        .get(&header.previous_block_hash)
        .ok_or(BlockValidationError::UnknownParent)?;
    let height = parent
        .height
        .checked_add(1)
        .ok_or(BlockValidationError::CandidateHeightOverflow)?;
    let subsidy_issued_before_block = parent.cumulative_subsidy_issued;

    crate::timestamp::validate_candidate_timestamp_with_params(
        index,
        &header.previous_block_hash,
        height,
        header.timestamp,
        adjusted_time,
        median_time_past_window_blocks,
        future_time_allowance_seconds,
    )
    .map_err(BlockValidationError::Timestamp)?;

    let expected_target = expected_target_for_candidate_branch(
        index,
        &header.previous_block_hash,
        height,
        params.retarget_interval,
        &params.network_pow_limit,
        params.target_timespan_seconds,
        params.max_timespan_factor,
    )
    .map_err(BlockValidationError::Difficulty)?;
    header
        .validate_expected_target(&expected_target, &params.network_pow_limit)
        .map_err(BlockValidationError::HeaderTarget)?;

    // Derive every TxId from canonical transaction data. Coinbase unlocking
    // data is deliberately excluded by the approved TxId suite.
    let mut txids = Vec::with_capacity(transactions.len());
    for transaction in transactions {
        txids.push(transaction_id(transaction, params.transaction_limits)?);
    }
    let merkle_root = transaction_merkle_root(&txids).map_err(BlockValidationError::Merkle)?;
    if merkle_root != header.transaction_merkle_root {
        return Err(BlockValidationError::MerkleRootMismatch);
    }

    let key_block_hash = index
        .randomx_key_block_hash_for_candidate(&header.previous_block_hash, height)
        .map_err(|error| {
            BlockValidationError::Difficulty(BranchRetargetError::BlockIndex(error))
        })?;
    let pow = check_header_pow(engine, &key_block_hash, header, &params.network_pow_limit)
        .map_err(|_| BlockValidationError::ProofOfWorkEngineFailure)?;
    if !pow.meets_target {
        return Err(BlockValidationError::InsufficientProofOfWork);
    }
    if let Some(existing) = index.get(&pow.digest) {
        // Reorganization replay deliberately revalidates an already indexed
        // side-branch block against the progressively replaced UTXO state.
        // Permit only the exact indexed header identity; normal acceptance
        // still rejects duplicates when it stages the index insertion.
        if existing.parent_hash != header.previous_block_hash
            || existing.height != height
            || existing.timestamp != header.timestamp
            || existing.target != header.target
        {
            return Err(BlockValidationError::DuplicateBlockHash);
        }
    }

    let coinbase_txid = *txids.first().ok_or(BlockValidationError::Merkle(
        MerkleError::EmptyTransactionList,
    ))?;
    let ordinary_txids = &txids[1..];
    let (fees, undo) = apply_validated_block_transactions_with_context(
        utxos,
        transactions,
        coinbase_txid,
        ordinary_txids,
        subsidy_issued_before_block,
        network_id,
        index,
        &header.previous_block_hash,
        pow.digest,
        height,
    )
    .map_err(BlockValidationError::BlockTransaction)?;

    Ok(ConnectedBlock {
        block_hash: pow.digest,
        height,
        fees,
        undo,
    })
}

/// Validate a block on staged state, durably journal it, then publish the
/// resulting UTXO set and branch-index entry to the caller.
///
/// This journal-only primitive is crate-private deliberately: production block
/// acceptance must go through `validate_store_and_commit_block`, which persists
/// the immutable body and holds the block-store lock through the journal append.
/// Exposing this function publicly would allow callers to select a tip whose
/// body is absent from durable block storage.
#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_connect_and_commit_block<E: PowEngine>(
    engine: &E, index: &mut BranchBlockIndex, active_utxos: &mut UtxoSet,
    journal_path: impl AsRef<Path>, header: &BlockHeader, transactions: &[Transaction],
    params: &BlockValidationParams, adjusted_time: u64,
    network_id: &[u8; NETWORK_ID_LENGTH],
) -> Result<(ConnectedBlock, u64), BlockValidationError> {
    validate_connect_and_commit_block_with_timestamp_params(
        engine, index, active_utxos, journal_path, header, transactions, params,
        adjusted_time, network_id, crate::timestamp::MEDIAN_TIME_PAST_WINDOW,
        crate::timestamp::MAX_FUTURE_BLOCK_TIME_SECONDS,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_connect_and_commit_block_with_timestamp_params<E: PowEngine>(
    engine: &E, index: &mut BranchBlockIndex, active_utxos: &mut UtxoSet,
    journal_path: impl AsRef<Path>, header: &BlockHeader, transactions: &[Transaction],
    params: &BlockValidationParams, adjusted_time: u64,
    network_id: &[u8; NETWORK_ID_LENGTH], median_time_past_window_blocks: u64,
    future_time_allowance_seconds: u64,
) -> Result<(ConnectedBlock, u64), BlockValidationError> {
    let parent = index
        .get(&header.previous_block_hash)
        .ok_or(BlockValidationError::UnknownParent)?;
    // The journal represents the active chainstate, not every side branch.
    // Refuse to connect from a stale or mismatched in-memory parent snapshot.
    match ChainstateJournal::recover_mixed(&journal_path)
        .map_err(|_| BlockValidationError::ChainstateStore)?
    {
        Some(recovered) => {
            if recovered.block_hash != parent.hash
                || recovered.height != parent.height
                || recovered.cumulative_subsidy_issued != parent.cumulative_subsidy_issued
                || recovered.utxos != *active_utxos
            {
                return Err(BlockValidationError::ChainstateStore);
            }
        }
        None => return Err(BlockValidationError::ChainstateStore),
    }

    let mut staged_utxos = active_utxos.clone();
    let connected = validate_and_connect_block_with_timestamp_params(
        engine, index, &mut staged_utxos, header, transactions, params,
        adjusted_time, network_id, median_time_past_window_blocks,
        future_time_allowance_seconds,
    )?;

    let parent = index
        .get(&header.previous_block_hash)
        .ok_or(BlockValidationError::UnknownParent)?;
    let claimed_reward = transactions
        .first()
        .ok_or(BlockValidationError::MerkleRootMismatch)?
        .outputs[..1]
        .iter()
        .try_fold(0u128, |sum, output| {
            sum.checked_add(u128::from(output.value))
                .ok_or(BlockValidationError::SubsidyIssuanceOverflow)
        })?;
    let subsidy_delta = claimed_reward.saturating_sub(u128::from(connected.fees));
    let cumulative_subsidy = parent
        .cumulative_subsidy_issued
        .checked_add(subsidy_delta)
        .ok_or(BlockValidationError::SubsidyIssuanceOverflow)?;

    // Prepare all fallible in-memory index work before writing the durable
    // commit. Once the journal acknowledges, publication is infallible.
    let mut staged_index = index.clone();
    staged_index
        .insert_validated_child(IndexedBlock {
            hash: connected.block_hash,
            parent_hash: header.previous_block_hash,
            height: connected.height,
            timestamp: header.timestamp,
            target: header.target,
            cumulative_subsidy_issued: cumulative_subsidy,
        })
        .map_err(BlockValidationError::BlockIndex)?;

    let sequence = ChainstateJournal::append_block_commit_v2(
        journal_path,
        connected.height,
        header.previous_block_hash,
        connected.block_hash,
        cumulative_subsidy,
        &staged_utxos,
        &connected.undo,
    )
    .map_err(|_error: UtxoStoreError| BlockValidationError::ChainstateStore)?;

    *active_utxos = staged_utxos;
    *index = staged_index;
    Ok((connected, sequence))
}

/// Validate a candidate, persist its canonical body, then journal-commit chainstate.
///
/// The block body is made durable before the journal can select its hash as the
/// active tip. A crash after the body write but before the journal append may
/// leave an unreferenced immutable block, which recovery safely treats as a
/// side block. The second validation inside the commit path binds publication
/// to the current journal tip and live state.
#[allow(clippy::too_many_arguments)]
/// Validate, store, and commit without an additional live-store ceiling.
#[allow(clippy::too_many_arguments)]
pub fn validate_store_and_commit_block<E: PowEngine>(
    engine: &E, index: &mut BranchBlockIndex, active_utxos: &mut UtxoSet,
    block_store: &crate::block_store::BlockStore, journal_path: impl AsRef<Path>,
    header: &BlockHeader, transactions: &[Transaction], params: &BlockValidationParams,
    adjusted_time: u64, network_id: &[u8; NETWORK_ID_LENGTH],
    block_limits: crate::block::BlockEncodingLimits,
) -> Result<(ConnectedBlock, u64), BlockValidationError> {
    validate_store_and_commit_block_inner(engine, index, active_utxos, block_store,
        journal_path, header, transactions, params, adjusted_time, network_id, block_limits, None,
        crate::timestamp::MEDIAN_TIME_PAST_WINDOW, crate::timestamp::MAX_FUTURE_BLOCK_TIME_SECONDS)
}

/// Validate, store, and commit only if the aggregate framed block-store size stays bounded.
#[allow(clippy::too_many_arguments)]
pub fn validate_store_and_commit_block_with_storage_limit<E: PowEngine>(
    engine: &E, index: &mut BranchBlockIndex, active_utxos: &mut UtxoSet,
    block_store: &crate::block_store::BlockStore, journal_path: impl AsRef<Path>,
    header: &BlockHeader, transactions: &[Transaction], params: &BlockValidationParams,
    adjusted_time: u64, network_id: &[u8; NETWORK_ID_LENGTH],
    block_limits: crate::block::BlockEncodingLimits, max_store_bytes: u64,
) -> Result<(ConnectedBlock, u64), BlockValidationError> {
    validate_store_and_commit_block_inner(engine, index, active_utxos, block_store,
        journal_path, header, transactions, params, adjusted_time, network_id, block_limits,
        Some(max_store_bytes), crate::timestamp::MEDIAN_TIME_PAST_WINDOW,
        crate::timestamp::MAX_FUTURE_BLOCK_TIME_SECONDS)
}

/// Validate, store, and commit with explicit network-profile timestamp parameters.
#[allow(clippy::too_many_arguments)]
pub fn validate_store_and_commit_block_with_timestamp_params<E: PowEngine>(
    engine: &E, index: &mut BranchBlockIndex, active_utxos: &mut UtxoSet,
    block_store: &crate::block_store::BlockStore, journal_path: impl AsRef<Path>,
    header: &BlockHeader, transactions: &[Transaction], params: &BlockValidationParams,
    adjusted_time: u64, network_id: &[u8; NETWORK_ID_LENGTH],
    block_limits: crate::block::BlockEncodingLimits, max_store_bytes: u64,
    median_time_past_window_blocks: u64, future_time_allowance_seconds: u64,
) -> Result<(ConnectedBlock, u64), BlockValidationError> {
    validate_store_and_commit_block_inner(
        engine, index, active_utxos, block_store, journal_path, header, transactions,
        params, adjusted_time, network_id, block_limits, Some(max_store_bytes),
        median_time_past_window_blocks, future_time_allowance_seconds,
    )
}

fn validate_store_and_commit_block_inner<E: PowEngine>(
    engine: &E, index: &mut BranchBlockIndex, active_utxos: &mut UtxoSet,
    block_store: &crate::block_store::BlockStore, journal_path: impl AsRef<Path>,
    header: &BlockHeader, transactions: &[Transaction], params: &BlockValidationParams,
    adjusted_time: u64, network_id: &[u8; NETWORK_ID_LENGTH],
    block_limits: crate::block::BlockEncodingLimits, max_store_bytes: Option<u64>,
    median_time_past_window_blocks: u64, future_time_allowance_seconds: u64,
) -> Result<(ConnectedBlock, u64), BlockValidationError> {
    // Validate framing limits and bound each allocation before collecting
    // transaction payloads. Account for the fixed header/count and every
    // length prefix incrementally so aggregate limits are enforced as well.
    if block_limits.max_block_bytes < crate::header::BLOCK_HEADER_SIZE + 4
        || block_limits.max_transactions == 0
        || block_limits.max_transaction_bytes == 0
    {
        return Err(BlockValidationError::BlockEncoding(
            crate::block::BlockEncodingError::InvalidLimits,
        ));
    }
    if transactions.is_empty() {
        return Err(BlockValidationError::BlockEncoding(
            crate::block::BlockEncodingError::EmptyTransactionList,
        ));
    }
    if transactions.len() > block_limits.max_transactions {
        return Err(BlockValidationError::BlockEncoding(
            crate::block::BlockEncodingError::TooManyTransactions,
        ));
    }
    let mut encoded_size = crate::header::BLOCK_HEADER_SIZE + 4;
    let mut encoded_transactions = Vec::with_capacity(transactions.len());
    for transaction in transactions {
        let encoded = transaction
            .serialize_with_max_bytes(block_limits.max_transaction_bytes)
            .map_err(|error| match error {
                crate::transaction::TransactionError::EncodedTransactionTooLarge => {
                    BlockValidationError::BlockEncoding(
                        crate::block::BlockEncodingError::TransactionTooLarge,
                    )
                }
                _ => BlockValidationError::ChainstateStore,
            })?;
        if encoded.is_empty() {
            return Err(BlockValidationError::BlockEncoding(
                crate::block::BlockEncodingError::EmptyTransaction,
            ));
        }
        encoded_size = encoded_size
            .checked_add(4)
            .and_then(|size| size.checked_add(encoded.len()))
            .ok_or(BlockValidationError::BlockEncoding(
                crate::block::BlockEncodingError::LengthOverflow,
            ))?;
        if encoded_size > block_limits.max_block_bytes {
            return Err(BlockValidationError::BlockEncoding(
                crate::block::BlockEncodingError::BlockTooLarge,
            ));
        }
        encoded_transactions.push(encoded);
    }
    let body = crate::block::Block {
        header: header.clone(),
        transactions: encoded_transactions,
    };
    body.serialize(block_limits)
        .map_err(BlockValidationError::BlockEncoding)?;

    let mut preflight_utxos = active_utxos.clone();
    let preflight = validate_and_connect_block_with_timestamp_params(
        engine, index, &mut preflight_utxos, header, transactions, params,
        adjusted_time, network_id, median_time_past_window_blocks,
        future_time_allowance_seconds,
    )?;
    // Keep the block-store lock through the journal append. Startup recovery
    // acquires locks in this same store-then-journal order, so it cannot observe
    // the body without also observing the matching committed tip transition.
    let store_lock = block_store
        .lock_exclusive()
        .map_err(|_| BlockValidationError::ChainstateStore)?;
    if let Some(max_store_bytes) = max_store_bytes {
        block_store.put_block_with_store_lock_and_total_limit(&store_lock, &preflight.block_hash, &body, block_limits, max_store_bytes)
            .map_err(|_| BlockValidationError::ChainstateStore)?;
    } else {
        block_store.put_block_with_store_lock(&store_lock, &preflight.block_hash, &body, block_limits)
            .map_err(|_| BlockValidationError::ChainstateStore)?;
    }

    validate_connect_and_commit_block_with_timestamp_params(
        engine, index, active_utxos, journal_path, header, transactions, params,
        adjusted_time, network_id, median_time_past_window_blocks,
        future_time_allowance_seconds,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_index::IndexedBlock;
    use crate::block_transactions::COINBASE_NULL_OUTPOINT;
    use crate::pow_engine::PowEngine;
    use crate::transaction::{OutPoint, TxInput, TxOutput};
    use std::convert::Infallible;

    struct AcceptAll;
    impl PowEngine for AcceptAll {
        type Error = Infallible;
        fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<Hash256, Self::Error> {
            Ok([2; 32])
        }
    }

    fn index_with_issued(issued: u128) -> BranchBlockIndex {
        let mut index = BranchBlockIndex::new();
        index
            .insert_genesis(IndexedBlock {
                hash: [1; 32],
                parent_hash: [0; 32],
                height: 0,
                timestamp: 1_000,
                target: [0xff; 32],
                cumulative_subsidy_issued: issued,
            })
            .unwrap();
        index
    }

    fn index() -> BranchBlockIndex {
        index_with_issued(0)
    }

    fn coinbase() -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput { value: 500_000_000, locking_script: vec![0x51] },
                TxOutput { value: 0, locking_script: [vec![0x6a, 0x18], b"SPND/CBExtra/v1\0".to_vec(), 0u64.to_le_bytes().to_vec()].concat() },
            ],
            lock_time: 0,
        }
    }

    fn params() -> BlockValidationParams {
        BlockValidationParams {
            network_pow_limit: [0xff; 32],
            retarget_interval: 2_016,
            target_timespan_seconds: 120_960,
            max_timespan_factor: 4,
            max_coinbase_transaction_bytes: 16_384,
            transaction_limits: TransactionEncodingLimits {
                max_encoded_bytes: 1_000_000,
                max_inputs: 10_000,
                max_outputs: 10_000,
                max_locking_script_bytes: 10_000,
                max_unlocking_data_bytes: 10_000,
            },
        }
    }

    #[test]
    fn rejects_coinbase_over_its_dedicated_size_limit_before_pow() {
        let index = index();
        let mut oversized = coinbase();
        oversized.outputs[0].locking_script = vec![0x51; 16_000];
        let transactions = vec![oversized];
        let mut limits = params();
        limits.max_coinbase_transaction_bytes = 512;
        let mut utxos = UtxoSet::new();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [0; 32],
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };

        assert!(matches!(
            validate_and_connect_block(
                &AcceptAll,
                &index,
                &mut utxos,
                &header,
                &transactions,
                &limits,
                1_001,
                &[0x51; NETWORK_ID_LENGTH],
            ),
            Err(BlockValidationError::BlockEncoding(
                crate::block::BlockEncodingError::TransactionTooLarge,
            ))
        ));
    }

    #[test]
    fn validates_commitments_and_connects_valid_coinbase_only_block() {
        let index = index();
        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let mut utxos = UtxoSet::new();
        let connected = validate_and_connect_block(
            &AcceptAll,
            &index,
            &mut utxos,
            &header,
            &transactions,
            &params(),
            1_001,
            &[0x51; NETWORK_ID_LENGTH],
        )
        .unwrap();
        assert_eq!(connected.block_hash, [2; 32]);
        assert_eq!(connected.height, 1);
        assert_eq!(connected.fees, 0);
        assert!(utxos
            .get(&OutPoint {
                transaction_id: txid,
                output_index: 0
            })
            .is_some());
    }

    #[test]
    fn journal_commit_publishes_utxos_and_index_only_after_durable_append() {
        let mut index = index();
        let mut utxos = UtxoSet::new();
        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "spnd-chainstate-{}-{nonce}.wal",
            std::process::id()
        ));
        ChainstateJournal::initialize_v2_checkpoint(
            &path,
            crate::chainstate_transition::ChainTip {
                height: 0,
                hash: [1; 32],
                cumulative_subsidy_issued: 0,
            },
            &utxos,
        )
        .unwrap();
        let (connected, sequence) = validate_connect_and_commit_block(
            &AcceptAll,
            &mut index,
            &mut utxos,
            &path,
            &header,
            &transactions,
            &params(),
            1_001,
            &[0x51; NETWORK_ID_LENGTH],
        )
        .unwrap();
        assert_eq!(sequence, 1);
        assert_eq!(index.get(&connected.block_hash).unwrap().height, 1);
        assert_eq!(
            index
                .get(&connected.block_hash)
                .unwrap()
                .cumulative_subsidy_issued,
            500_000_000
        );
        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.block_hash, connected.block_hash);
        assert_eq!(recovered.utxos, utxos);
        assert_eq!(recovered.cumulative_subsidy_issued, 500_000_000);
        let _ = std::fs::remove_file(&path);
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let _ = std::fs::remove_file(std::path::PathBuf::from(lock_path));
    }

    #[test]
    fn failed_journal_append_leaves_live_state_and_index_unchanged() {
        let mut index = index();
        let mut utxos = UtxoSet::new();
        let before = utxos.clone();
        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let missing_parent =
            std::env::temp_dir().join(format!("spnd-no-dir-{}-{nonce}", std::process::id()));
        let path = missing_parent.join("chainstate.wal");
        let result = validate_connect_and_commit_block(
            &AcceptAll,
            &mut index,
            &mut utxos,
            &path,
            &header,
            &transactions,
            &params(),
            1_001,
            &[0x51; NETWORK_ID_LENGTH],
        );
        assert!(matches!(result, Err(BlockValidationError::ChainstateStore)));
        assert_eq!(utxos, before);
        assert!(index.get(&[2; 32]).is_none());
    }

    #[test]
    fn stored_block_body_exists_before_journal_selects_it_as_active() {
        let mut index = index();
        let mut utxos = UtxoSet::new();
        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "spnd-body-before-journal-{}-{nonce}",
            std::process::id()
        ));
        let store_path = root.join("blocks");
        let journal_path = root.join("chainstate.wal");
        std::fs::create_dir_all(&root).unwrap();
        let store = crate::block_store::BlockStore::open(&store_path).unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal_path,
            crate::chainstate_transition::ChainTip {
                height: 0,
                hash: [1; 32],
                cumulative_subsidy_issued: 0,
            },
            &utxos,
        )
        .unwrap();

        let (connected, sequence) = validate_store_and_commit_block(
            &AcceptAll,
            &mut index,
            &mut utxos,
            &store,
            &journal_path,
            &header,
            &transactions,
            &params(),
            1_001,
            &[0x51; NETWORK_ID_LENGTH],
            crate::block::BlockEncodingLimits {
                max_block_bytes: 1_000_000,
                max_transactions: 10_000,
                max_transaction_bytes: 100_000,
            },
        )
        .unwrap();

        let stored = store
            .get_block(
                &connected.block_hash,
                crate::block::BlockEncodingLimits {
                    max_block_bytes: 1_000_000,
                    max_transactions: 10_000,
                    max_transaction_bytes: 100_000,
                },
            )
            .unwrap();
        assert_eq!(stored.header, header);
        assert_eq!(stored.transactions.len(), 1);
        assert_eq!(sequence, 1);
        let recovered = ChainstateJournal::recover_mixed(&journal_path)
            .unwrap()
            .unwrap();
        assert_eq!(recovered.block_hash, connected.block_hash);
        assert_eq!(recovered.height, 1);
        assert_eq!(recovered.utxos, utxos);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_oversized_block_body_before_pow_or_state_mutation() {
        struct MustNotHash;
        impl PowEngine for MustNotHash {
            type Error = Infallible;

            fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<Hash256, Self::Error> {
                panic!("proof of work must not run for an oversized block body");
            }
        }

        let mut index = index();
        let before_index = index.clone();
        let mut utxos = UtxoSet::new();
        let before_utxos = utxos.clone();
        let root = std::env::temp_dir().join(format!(
            "spnd-oversized-block-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = crate::block_store::BlockStore::open(root.join("blocks")).unwrap();
        let transactions = vec![coinbase()];
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [0; 32],
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let limits = crate::block::BlockEncodingLimits {
            max_block_bytes: 1_000_000,
            max_transactions: 10,
            max_transaction_bytes: 1,
        };

        assert!(matches!(
            validate_store_and_commit_block(
                &MustNotHash,
                &mut index,
                &mut utxos,
                &store,
                root.join("chainstate.wal"),
                &header,
                &transactions,
                &params(),
                1_001,
                &[0x51; NETWORK_ID_LENGTH],
                limits,
            ),
            Err(BlockValidationError::BlockEncoding(
                crate::block::BlockEncodingError::TransactionTooLarge
            ))
        ));
        assert_eq!(utxos, before_utxos);
        assert_eq!(index, before_index);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_excess_transaction_count_before_pow_or_state_mutation() {
        struct MustNotHash;
        impl PowEngine for MustNotHash {
            type Error = Infallible;

            fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<Hash256, Self::Error> {
                panic!("proof of work must not run for an over-count block");
            }
        }

        let mut index = index();
        let before_index = index.clone();
        let mut utxos = UtxoSet::new();
        let before_utxos = utxos.clone();
        let root = std::env::temp_dir().join(format!(
            "spnd-over-count-block-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = crate::block_store::BlockStore::open(root.join("blocks")).unwrap();
        let transactions = vec![coinbase(), coinbase()];
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [0; 32],
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let limits = crate::block::BlockEncodingLimits {
            max_block_bytes: 1_000_000,
            max_transactions: 1,
            max_transaction_bytes: 100_000,
        };

        assert!(matches!(
            validate_store_and_commit_block(
                &MustNotHash,
                &mut index,
                &mut utxos,
                &store,
                root.join("chainstate.wal"),
                &header,
                &transactions,
                &params(),
                1_001,
                &[0x51; NETWORK_ID_LENGTH],
                limits,
            ),
            Err(BlockValidationError::BlockEncoding(
                crate::block::BlockEncodingError::TooManyTransactions
            ))
        ));
        assert_eq!(utxos, before_utxos);
        assert_eq!(index, before_index);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn block_store_failure_does_not_advance_journal_or_live_state() {
        let mut index = index();
        let mut utxos = UtxoSet::new();
        let before_utxos = utxos.clone();
        let before_index = index.clone();
        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "spnd-body-store-failure-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store_path = root.join("blocks");
        let store = crate::block_store::BlockStore::open(&store_path).unwrap();
        std::fs::remove_dir(&store_path).unwrap();
        let journal_path = root.join("chainstate.wal");
        ChainstateJournal::initialize_v2_checkpoint(
            &journal_path,
            crate::chainstate_transition::ChainTip {
                height: 0,
                hash: [1; 32],
                cumulative_subsidy_issued: 0,
            },
            &utxos,
        )
        .unwrap();

        let result = validate_store_and_commit_block(
            &AcceptAll,
            &mut index,
            &mut utxos,
            &store,
            &journal_path,
            &header,
            &transactions,
            &params(),
            1_001,
            &[0x51; NETWORK_ID_LENGTH],
            crate::block::BlockEncodingLimits {
                max_block_bytes: 1_000_000,
                max_transactions: 10_000,
                max_transaction_bytes: 100_000,
            },
        );
        assert!(matches!(result, Err(BlockValidationError::ChainstateStore)));
        assert_eq!(utxos, before_utxos);
        assert_eq!(index, before_index);
        let recovered = ChainstateJournal::recover_mixed(&journal_path)
            .unwrap()
            .unwrap();
        assert_eq!(recovered.block_hash, [1; 32]);
        assert_eq!(recovered.height, 0);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn derives_subsidy_limit_from_validated_parent_history() {
        let index = index_with_issued(crate::MAX_SUPPLY);
        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let mut utxos = UtxoSet::new();
        let before = utxos.clone();
        let result = validate_and_connect_block(
            &AcceptAll,
            &index,
            &mut utxos,
            &header,
            &transactions,
            &params(),
            1_001,
            &[0x51; NETWORK_ID_LENGTH],
        );
        assert!(matches!(
            result,
            Err(BlockValidationError::BlockTransaction(
                BlockTransactionTransitionError::StateTransition(crate::utxo::UtxoError::Reward(
                    crate::reward::RewardError::RewardExceedsMaximum { .. }
                ))
            ))
        ));
        assert_eq!(utxos, before);
    }

    #[test]
    fn rejects_wrong_merkle_root_without_mutating_utxos() {
        let index = index();
        let transactions = vec![coinbase()];
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [9; 32],
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let mut utxos = UtxoSet::new();
        let before = utxos.clone();
        assert!(matches!(
            validate_and_connect_block(
                &AcceptAll,
                &index,
                &mut utxos,
                &header,
                &transactions,
                &params(),
                1_001,
                &[0x51; NETWORK_ID_LENGTH],
            ),
            Err(BlockValidationError::MerkleRootMismatch)
        ));
        assert_eq!(utxos, before);
    }

    #[test]
    fn rejects_malformed_transaction_structure_before_pow_or_state_mutation() {
        struct MustNotHash;
        impl PowEngine for MustNotHash {
            type Error = Infallible;

            fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<Hash256, Self::Error> {
                panic!("proof of work must not run for malformed transactions");
            }
        }

        let index = index();
        let mut malformed_coinbase = coinbase();
        malformed_coinbase.version = 2;
        let transactions = vec![malformed_coinbase];
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [0; 32],
            timestamp: 1_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let mut utxos = UtxoSet::new();
        let before = utxos.clone();

        assert!(matches!(
            validate_and_connect_block(
                &MustNotHash,
                &index,
                &mut utxos,
                &header,
                &transactions,
                &params(),
                1_001,
                &[0x51; NETWORK_ID_LENGTH],
            ),
            Err(BlockValidationError::BlockTransaction(
                BlockTransactionTransitionError::Structure(
                    BlockTransactionError::UnsupportedTransactionVersion {
                        transaction_index: 0,
                        version: 2,
                    }
                )
            ))
        ));
        assert_eq!(utxos, before);
    }

    #[test]
    fn rejects_unexpected_difficulty_target_before_pow_or_state_mutation() {
        struct MustNotHash;
        impl PowEngine for MustNotHash {
            type Error = Infallible;

            fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<Hash256, Self::Error> {
                panic!("proof of work must not run for an invalid target");
            }
        }

        let index = index();
        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_001,
            target: [0xfe; 32],
            nonce: 0,
        };
        let mut utxos = UtxoSet::new();
        let before = utxos.clone();

        assert!(matches!(
            validate_and_connect_block(
                &MustNotHash,
                &index,
                &mut utxos,
                &header,
                &transactions,
                &params(),
                1_001,
                &[0x51; NETWORK_ID_LENGTH],
            ),
            Err(BlockValidationError::HeaderTarget(
                HeaderTargetError::UnexpectedTarget
            ))
        ));
        assert_eq!(utxos, before);
    }

    #[test]
    fn rejects_timestamp_at_branch_median_before_pow_or_state_mutation() {
        let index = index();
        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_000,
            target: [0xff; 32],
            nonce: 0,
        };
        let mut utxos = UtxoSet::new();
        let before = utxos.clone();
        assert!(matches!(
            validate_and_connect_block(
                &AcceptAll,
                &index,
                &mut utxos,
                &header,
                &transactions,
                &params(),
                1_000,
                &[0x51; NETWORK_ID_LENGTH],
            ),
            Err(BlockValidationError::Timestamp(
                TimestampValidationError::MedianTimePastViolation {
                    timestamp: 1_000,
                    median_time_past: 1_000,
                }
            ))
        ));
        assert_eq!(utxos, before);
    }

    #[test]
    fn rejects_timestamp_beyond_adjusted_clock_limit_before_pow() {
        let index = index();
        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 8_201,
            target: [0xff; 32],
            nonce: 0,
        };
        let mut utxos = UtxoSet::new();
        let before = utxos.clone();
        assert!(matches!(
            validate_and_connect_block(
                &AcceptAll,
                &index,
                &mut utxos,
                &header,
                &transactions,
                &params(),
                1_000,
                &[0x51; NETWORK_ID_LENGTH],
            ),
            Err(BlockValidationError::Timestamp(
                TimestampValidationError::TooFarInFuture {
                    timestamp: 8_201,
                    maximum_allowed: 8_200,
                }
            ))
        ));
        assert_eq!(utxos, before);
    }

    struct AcceptFork;
    impl PowEngine for AcceptFork {
        type Error = Infallible;
        fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<Hash256, Self::Error> {
            Ok([9; 32])
        }
    }

    #[test]
    fn validates_timestamp_against_candidate_fork_not_competing_tip() {
        let mut index = BranchBlockIndex::new();
        index
            .insert_genesis(IndexedBlock {
                hash: [1; 32],
                parent_hash: [0; 32],
                height: 0,
                timestamp: 1_000,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();
        index
            .insert_validated_child(IndexedBlock {
                hash: [2; 32],
                parent_hash: [1; 32],
                height: 1,
                timestamp: 1_100,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();
        // This competing branch has a later timestamp, but is not the
        // candidate's parent and must not influence its median-time-past.
        index
            .insert_validated_child(IndexedBlock {
                hash: [3; 32],
                parent_hash: [1; 32],
                height: 1,
                timestamp: 5_000,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();

        let transactions = vec![coinbase()];
        let txid = transaction_id(&transactions[0], params().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: [2; 32],
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_101,
            target: [0xff; 32],
            nonce: 0,
        };
        let mut utxos = UtxoSet::new();
        let connected = validate_and_connect_block(
            &AcceptFork,
            &index,
            &mut utxos,
            &header,
            &transactions,
            &params(),
            1_101,
            &[0x51; NETWORK_ID_LENGTH],
        )
        .unwrap();

        assert_eq!(connected.block_hash, [9; 32]);
        assert_eq!(connected.height, 2);
        assert!(utxos
            .get(&OutPoint {
                transaction_id: txid,
                output_index: 0,
            })
            .is_some());
    }
}
