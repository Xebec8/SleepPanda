//! Trusted coinbase transaction construction from validated block economics.
//!
//! Builds the first transaction for a block. The caller must supply cumulative
//! subsidy already issued from validated chainstate and fees computed by the
//! trusted transaction-validation path. Miner-provided claims are not accepted.

use crate::block_transactions::COINBASE_NULL_OUTPOINT;
use crate::reward::{maximum_block_reward, RewardError};
use crate::transaction::{Transaction, TxInput, TxOutput};
use crate::transaction_hash::{transaction_id, TransactionEncodingLimits, TransactionHashError};

/// A coinbase transaction and the consensus-derived values committed by it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltCoinbase {
    pub transaction: Transaction,
    pub transaction_id: [u8; 32],
    pub reward: u64,
}

/// Errors while constructing a bounded coinbase transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoinbaseBuildError {
    Reward(RewardError),
    RewardDoesNotFitTransactionAmount,
    TransactionHash(TransactionHashError),
}

/// Construct a one-output coinbase paying the maximum permitted reward.
///
/// issued_subsidy must come from validated active chainstate. validated_fees
/// must be the sum returned by successful trusted transaction validation.
/// The payout script is opaque because script execution/standardness policy
/// is not defined by this builder. The transaction ID uses the canonical v1
/// hash and caller-supplied encoding limits.
pub const COINBASE_EXTRA_NONCE_PREFIX: &[u8; 16] = b"SPND/CBExtra/v1\0";

/// Build a coinbase with the consensus-defined, zero-value extra-nonce commitment.
pub fn build_coinbase_transaction(
    issued_subsidy: u128,
    validated_fees: u128,
    payout_script: Vec<u8>,
    limits: TransactionEncodingLimits,
) -> Result<BuiltCoinbase, CoinbaseBuildError> {
    build_coinbase_transaction_with_extra_nonce(
        issued_subsidy,
        validated_fees,
        payout_script,
        0,
        limits,
    )
}

/// Build a non-genesis coinbase with its payout and committed extra nonce.
///
/// The commitment script is exactly OP_RETURN, a 24-byte push, the 16-byte
/// domain prefix, and the little-endian u64 extra nonce.
pub fn build_coinbase_transaction_with_extra_nonce(
    issued_subsidy: u128,
    validated_fees: u128,
    payout_script: Vec<u8>,
    extra_nonce: u64,
    limits: TransactionEncodingLimits,
) -> Result<BuiltCoinbase, CoinbaseBuildError> {
    let reward =
        maximum_block_reward(issued_subsidy, validated_fees).map_err(CoinbaseBuildError::Reward)?;
    let reward =
        u64::try_from(reward).map_err(|_| CoinbaseBuildError::RewardDoesNotFitTransactionAmount)?;

    let mut commitment_script = Vec::with_capacity(26);
    commitment_script.extend_from_slice(&[0x6a, 0x18]);
    commitment_script.extend_from_slice(COINBASE_EXTRA_NONCE_PREFIX);
    commitment_script.extend_from_slice(&extra_nonce.to_le_bytes());

    let transaction = Transaction {
        version: 1,
        inputs: vec![TxInput {
            previous_output: COINBASE_NULL_OUTPOINT,
            unlocking_data: Vec::new(),
            sequence: u32::MAX,
        }],
        outputs: vec![
            TxOutput {
                value: reward,
                locking_script: payout_script,
            },
            TxOutput {
                value: 0,
                locking_script: commitment_script,
            },
        ],
        lock_time: 0,
    };
    let transaction_id =
        transaction_id(&transaction, limits).map_err(CoinbaseBuildError::TransactionHash)?;

    Ok(BuiltCoinbase {
        transaction,
        transaction_id,
        reward,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{INITIAL_SUBSIDY, MAX_SUPPLY};

    fn limits() -> TransactionEncodingLimits {
        TransactionEncodingLimits {
            max_encoded_bytes: 10_000,
            max_inputs: 10,
            max_outputs: 10,
            max_locking_script_bytes: 1_000,
            max_unlocking_data_bytes: 1_000,
        }
    }

    #[test]
    fn emits_exact_extra_nonce_commitment_for_zero_one_and_max() {
        for extra_nonce in [0, 1, u64::MAX] {
            let built = build_coinbase_transaction_with_extra_nonce(
                0,
                0,
                vec![0x51],
                extra_nonce,
                limits(),
            )
            .unwrap();
            let output = &built.transaction.outputs[1];
            let mut expected = vec![0x6a, 0x18];
            expected.extend_from_slice(COINBASE_EXTRA_NONCE_PREFIX);
            expected.extend_from_slice(&extra_nonce.to_le_bytes());
            assert_eq!(output.value, 0);
            assert_eq!(output.locking_script, expected);
            assert_eq!(output.locking_script.len(), 26);
            assert_eq!(
                built.transaction_id,
                transaction_id(&built.transaction, limits()).unwrap()
            );
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn extra_nonce_coinbase_matches_independent_txid_and_single_leaf_merkle_vectors() {
        use crate::merkle::transaction_merkle_root;

        let expected = [
            (0, "7143f2ff21cc4622c1e40d8e55e1ff20798f153d2dc2fdb42273888aea827d3b"),
            (1, "0c5057a13abc91f47c2071c4b628f5defaf928bcefbb9a58888338bed9f32fc2"),
            (u64::MAX, "404478f8db03590ad97878e479751688ef726f7b1eac38b2bd275ff33a0e3883"),
        ];

        for (extra_nonce, expected_txid) in expected {
            let built = build_coinbase_transaction_with_extra_nonce(
                0, 0, vec![0x51], extra_nonce, limits(),
            ).unwrap();
            assert_eq!(hex(&built.transaction_id), expected_txid);
            assert_eq!(transaction_merkle_root(&[built.transaction_id]), Ok(built.transaction_id));
        }
    }

    #[test]
    fn builds_coinbase_from_subsidy_and_validated_fees() {
        let built = build_coinbase_transaction(0, 125_000, vec![0x51], limits()).unwrap();
        assert_eq!(built.reward, (INITIAL_SUBSIDY + 125_000) as u64);
        assert_eq!(built.transaction.outputs[0].value, built.reward);
        assert_eq!(
            built.transaction.inputs[0].previous_output,
            COINBASE_NULL_OUTPOINT
        );
        assert_eq!(
            built.transaction_id,
            transaction_id(&built.transaction, limits()).unwrap()
        );
    }

    #[test]
    fn final_subsidy_is_truncated_and_fees_remain_collectible() {
        let built = build_coinbase_transaction(MAX_SUPPLY - 3, 9, vec![0x51], limits()).unwrap();
        assert_eq!(built.reward, 12);
    }

    #[test]
    fn fees_are_collectible_after_subsidy_cap() {
        let built = build_coinbase_transaction(MAX_SUPPLY, 77, vec![0x51], limits()).unwrap();
        assert_eq!(built.reward, 77);
    }

    #[test]
    fn zero_reward_still_has_structurally_valid_output() {
        let built = build_coinbase_transaction(MAX_SUPPLY, 0, vec![0x51], limits()).unwrap();
        assert_eq!(built.reward, 0);
        assert_eq!(built.transaction.outputs.len(), 2);
        assert_eq!(built.transaction.outputs[1].value, 0);
    }

    #[test]
    fn rejects_reward_overflow() {
        assert_eq!(
            build_coinbase_transaction(0, u128::MAX, vec![0x51], limits()),
            Err(CoinbaseBuildError::Reward(RewardError::AmountOverflow))
        );
    }

    #[test]
    fn enforces_callers_transaction_script_limits() {
        let mut limits = limits();
        limits.max_locking_script_bytes = 0;
        assert!(matches!(
            build_coinbase_transaction(0, 0, vec![0x51], limits),
            Err(CoinbaseBuildError::TransactionHash(
                TransactionHashError::ScriptTooLarge
            ))
        ));
    }
}
