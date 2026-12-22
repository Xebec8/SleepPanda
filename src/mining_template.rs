//! Consensus-context mining work construction for the node/miner boundary.
//!
//! The caller supplies an already-selected, fully checked transaction list
//! (coinbase first). This module derives all header fields that must come from
//! validated branch state. It deliberately does not build coinbase rewards,
//! select mempool transactions, or validate transaction spends; those remain
//! responsibilities of the node's block-assembly path.

use crate::block_index::BranchBlockIndex;
use crate::block_transactions::{validate_block_transactions, BlockTransactionError};
use crate::block_validation::BlockValidationParams;
use crate::difficulty::{expected_target_for_candidate_branch, BranchRetargetError};
use crate::header::BlockHeader;
use crate::merkle::{transaction_merkle_root, MerkleError};
use crate::timestamp::{validate_candidate_timestamp, TimestampValidationError};
use crate::transaction::Transaction;
use crate::transaction_hash::{transaction_id, TransactionHashError};
use crate::work_protocol::{MiningWork, ProtocolError};

/// Errors while deriving a mining job from validated chain metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MiningTemplateError {
    UnknownParent,
    CandidateHeightOverflow,
    InvalidTransactions(BlockTransactionError),
    TransactionHash(TransactionHashError),
    Merkle(MerkleError),
    Difficulty(BranchRetargetError),
    Timestamp(TimestampValidationError),
    InvalidAttemptBudget,
    Protocol(ProtocolError),
}

/// Build a work snapshot for the specified validated parent branch.
///
/// The RandomX key is the 32-byte identifier of the scheduled ancestor block.
/// The expected target and timestamp policy are derived using the exact parent
/// branch. The transaction list must already contain the node-created coinbase
/// followed by selected transactions, with all fees/reward checks performed
/// by the caller before publication. The returned job is not itself block
/// validation or authorization to accept a miner response.
pub fn build_mining_work(
    index: &BranchBlockIndex,
    params: &BlockValidationParams,
    parent_hash: [u8; 32],
    transactions: &[Transaction],
    timestamp: u64,
    adjusted_time: u64,
    job_id: u64,
    max_attempts: u64,
) -> Result<MiningWork, MiningTemplateError> {
    if max_attempts == 0 {
        return Err(MiningTemplateError::InvalidAttemptBudget);
    }
    let parent = index
        .get(&parent_hash)
        .ok_or(MiningTemplateError::UnknownParent)?;
    let height = parent
        .height
        .checked_add(1)
        .ok_or(MiningTemplateError::CandidateHeightOverflow)?;

    validate_block_transactions(transactions).map_err(MiningTemplateError::InvalidTransactions)?;
    validate_candidate_timestamp(index, &parent_hash, height, timestamp, adjusted_time)
        .map_err(MiningTemplateError::Timestamp)?;

    let target = expected_target_for_candidate_branch(
        index,
        &parent_hash,
        height,
        params.retarget_interval,
        &params.network_pow_limit,
        params.target_timespan_seconds,
        params.max_timespan_factor,
    )
    .map_err(MiningTemplateError::Difficulty)?;

    let key_hash = index
        .randomx_key_block_hash_for_candidate(&parent_hash, height)
        .map_err(|_| MiningTemplateError::UnknownParent)?;

    let mut txids = Vec::with_capacity(transactions.len());
    for transaction in transactions {
        txids.push(
            transaction_id(transaction, params.transaction_limits)
                .map_err(MiningTemplateError::TransactionHash)?,
        );
    }
    let merkle_root = transaction_merkle_root(&txids).map_err(MiningTemplateError::Merkle)?;

    let header = BlockHeader {
        version: 1,
        previous_block_hash: parent_hash,
        transaction_merkle_root: merkle_root,
        timestamp,
        target,
        nonce: 0,
    };
    let work = MiningWork {
        job_id,
        key: key_hash.to_vec(),
        header,
        pow_limit: params.network_pow_limit,
        max_attempts,
    };
    // Keep protocol constraints enforced at the construction boundary.
    crate::work_protocol::encode_work(&work).map_err(MiningTemplateError::Protocol)?;
    Ok(work)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_index::IndexedBlock;
    use crate::block_transactions::COINBASE_NULL_OUTPOINT;
    use crate::transaction::{TxInput, TxOutput};
    use crate::transaction_hash::TransactionEncodingLimits;

    fn params() -> BlockValidationParams {
        BlockValidationParams {
            network_pow_limit: [0xff; 32],
            retarget_interval: 2_016,
            target_timespan_seconds: 120_960,
            max_timespan_factor: 4,
            max_coinbase_transaction_bytes: 16_384,
            transaction_limits: TransactionEncodingLimits {
                max_encoded_bytes: 10_000,
                max_inputs: 10,
                max_outputs: 10,
                max_locking_script_bytes: 1_000,
                max_unlocking_data_bytes: 1_000,
            },
        }
    }

    fn index() -> BranchBlockIndex {
        let mut index = BranchBlockIndex::new();
        index
            .insert_genesis(IndexedBlock {
                hash: [7; 32],
                parent_hash: [0; 32],
                height: 0,
                timestamp: 1_700_000_000,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();
        index
    }

    fn coinbase() -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 1,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        }
    }

    #[test]
    fn builds_work_from_parent_context_and_round_trips_protocol() {
        let work = build_mining_work(
            &index(),
            &params(),
            [7; 32],
            &[coinbase()],
            1_700_000_001,
            1_700_000_001,
            42,
            10_000,
        )
        .unwrap();
        assert_eq!(work.job_id, 42);
        assert_eq!(work.header.previous_block_hash, [7; 32]);
        assert_eq!(work.header.target, [0xff; 32]);
        assert_eq!(work.key, vec![7; 32]);
        assert_eq!(
            crate::work_protocol::decode_work(&crate::work_protocol::encode_work(&work).unwrap()),
            Ok(work)
        );
    }

    #[test]
    fn rejects_timestamp_not_after_parent_median() {
        assert!(matches!(
            build_mining_work(
                &index(),
                &params(),
                [7; 32],
                &[coinbase()],
                1_700_000_000,
                1_700_000_000,
                1,
                1
            ),
            Err(MiningTemplateError::Timestamp(
                TimestampValidationError::MedianTimePastViolation { .. }
            ))
        ));
    }

    #[test]
    fn rejects_zero_attempt_budget_and_empty_transactions() {
        assert_eq!(
            build_mining_work(
                &index(),
                &params(),
                [7; 32],
                &[coinbase()],
                1_700_000_001,
                1_700_000_001,
                1,
                0
            ),
            Err(MiningTemplateError::InvalidAttemptBudget)
        );
        assert!(matches!(
            build_mining_work(
                &index(),
                &params(),
                [7; 32],
                &[],
                1_700_000_001,
                1_700_000_001,
                1,
                1
            ),
            Err(MiningTemplateError::InvalidTransactions(_))
        ));
    }
}
