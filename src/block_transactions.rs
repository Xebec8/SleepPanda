//! Structural validation for the ordered transaction list in a v1 block.
//!
//! This module checks coinbase placement and the v1 transaction-finality rules.
//! It does not validate signatures/scripts, transaction IDs, Merkle commitments,
//! UTXO availability, coinbase maturity, fees, or block rewards.

use crate::transaction::{OutPoint, Transaction};

/// The reserved previous outpoint used only by a coinbase input.
pub const COINBASE_NULL_OUTPOINT: OutPoint = OutPoint {
    transaction_id: [0; 32],
    output_index: u32::MAX,
};

/// Structural errors in a block's ordered transaction list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockTransactionError {
    EmptyBlock,
    CoinbaseInputCount,
    InvalidCoinbaseOutpoint,
    CoinbaseHasNoOutputs,
    InvalidCoinbaseExtraNonceCommitment,
    UnsupportedTransactionVersion {
        transaction_index: usize,
        version: u32,
    },
    OrdinaryTransactionHasNoInputs {
        transaction_index: usize,
    },
    OrdinaryTransactionHasNoOutputs {
        transaction_index: usize,
    },
    OrdinaryTransactionUsesCoinbaseOutpoint {
        transaction_index: usize,
    },
    NonZeroLockTime {
        transaction_index: usize,
    },
    NonFinalSequence {
        transaction_index: usize,
        input_index: usize,
    },
}

/// A successfully checked view of the block's coinbase and ordinary transactions.
#[derive(Clone, Copy, Debug)]
pub struct ValidatedBlockTransactions<'a> {
    pub coinbase: &'a Transaction,
    pub ordinary: &'a [Transaction],
}

/// Validate the owner-approved non-genesis v1 coinbase extra-nonce output.
///
/// Output 0 is the payout; output 1 is the unique zero-value commitment.
/// Genesis is validated by its separate exact-vector validator and must not
/// call this function.
pub fn validate_coinbase_extra_nonce_commitment(
    coinbase: &Transaction,
) -> Result<u64, BlockTransactionError> {
    if coinbase.outputs.len() != 2 {
        return Err(BlockTransactionError::InvalidCoinbaseExtraNonceCommitment);
    }
    let commitment = &coinbase.outputs[1];
    if commitment.value != 0
        || commitment.locking_script.len() != 26
        || commitment.locking_script[..2] != [0x6a, 0x18]
        || &commitment.locking_script[2..18] != b"SPND/CBExtra/v1\0"
    {
        return Err(BlockTransactionError::InvalidCoinbaseExtraNonceCommitment);
    }
    if coinbase.outputs[0].locking_script.get(2..18) == Some(&b"SPND/CBExtra/v1\0"[..]) {
        return Err(BlockTransactionError::InvalidCoinbaseExtraNonceCommitment);
    }
    Ok(u64::from_le_bytes(
        commitment.locking_script[18..26].try_into().unwrap(),
    ))
}

/// Validate coinbase placement and v1 ordinary-transaction structural rules.
///
/// The first transaction is the coinbase and must have exactly one input
/// spending the reserved null outpoint. Later transactions are ordinary
/// transactions and may not reference that outpoint. Ordinary transactions
/// require at least one input and output, lock_time zero, and final sequences.
///
/// This function does not mutate state and is safe to call before staging UTXO
/// changes. Transaction ordering is preserved for same-block dependency checks.
pub fn validate_block_transactions(
    transactions: &[Transaction],
) -> Result<ValidatedBlockTransactions<'_>, BlockTransactionError> {
    let (coinbase, ordinary) = transactions
        .split_first()
        .ok_or(BlockTransactionError::EmptyBlock)?;

    if coinbase.version != 1 {
        return Err(BlockTransactionError::UnsupportedTransactionVersion {
            transaction_index: 0,
            version: coinbase.version,
        });
    }
    if coinbase.inputs.len() != 1 {
        return Err(BlockTransactionError::CoinbaseInputCount);
    }
    if coinbase.inputs[0].previous_output != COINBASE_NULL_OUTPOINT {
        return Err(BlockTransactionError::InvalidCoinbaseOutpoint);
    }
    if coinbase.outputs.is_empty() {
        return Err(BlockTransactionError::CoinbaseHasNoOutputs);
    }

    for (offset, transaction) in ordinary.iter().enumerate() {
        let transaction_index = offset + 1;

        if transaction.version != 1 {
            return Err(BlockTransactionError::UnsupportedTransactionVersion {
                transaction_index,
                version: transaction.version,
            });
        }
        if transaction.inputs.is_empty() {
            return Err(BlockTransactionError::OrdinaryTransactionHasNoInputs {
                transaction_index,
            });
        }
        if transaction.outputs.is_empty() {
            return Err(BlockTransactionError::OrdinaryTransactionHasNoOutputs {
                transaction_index,
            });
        }
        if transaction.lock_time != 0 {
            return Err(BlockTransactionError::NonZeroLockTime { transaction_index });
        }

        for (input_index, input) in transaction.inputs.iter().enumerate() {
            if input.previous_output == COINBASE_NULL_OUTPOINT {
                return Err(
                    BlockTransactionError::OrdinaryTransactionUsesCoinbaseOutpoint {
                        transaction_index,
                    },
                );
            }
            if input.sequence != u32::MAX {
                return Err(BlockTransactionError::NonFinalSequence {
                    transaction_index,
                    input_index,
                });
            }
        }
    }

    Ok(ValidatedBlockTransactions { coinbase, ordinary })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::{TxInput, TxOutput};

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


    fn coinbase_with_commitment(extra_nonce: u64) -> Transaction {
        let mut tx = coinbase();
        tx.outputs.push(TxOutput {
            value: 0,
            locking_script: [
                vec![0x6a, 0x18],
                b"SPND/CBExtra/v1\0".to_vec(),
                extra_nonce.to_le_bytes().to_vec(),
            ]
            .concat(),
        });
        tx
    }

    #[test]
    fn validates_extra_nonce_commitment_boundaries() {
        for value in [0, 1, u64::MAX] {
            assert_eq!(
                validate_coinbase_extra_nonce_commitment(&coinbase_with_commitment(value)),
                Ok(value)
            );
        }
    }

    #[test]
    fn rejects_missing_duplicate_malformed_and_nonzero_commitments() {
        let missing = coinbase();
        assert_eq!(
            validate_coinbase_extra_nonce_commitment(&missing),
            Err(BlockTransactionError::InvalidCoinbaseExtraNonceCommitment)
        );

        let mut duplicate = coinbase_with_commitment(1);
        duplicate.outputs.push(duplicate.outputs[1].clone());
        assert_eq!(
            validate_coinbase_extra_nonce_commitment(&duplicate),
            Err(BlockTransactionError::InvalidCoinbaseExtraNonceCommitment)
        );

        let mut malformed = coinbase_with_commitment(1);
        malformed.outputs[1].locking_script[2] ^= 1;
        assert_eq!(
            validate_coinbase_extra_nonce_commitment(&malformed),
            Err(BlockTransactionError::InvalidCoinbaseExtraNonceCommitment)
        );

        let mut nonzero = coinbase_with_commitment(1);
        nonzero.outputs[1].value = 1;
        assert_eq!(
            validate_coinbase_extra_nonce_commitment(&nonzero),
            Err(BlockTransactionError::InvalidCoinbaseExtraNonceCommitment)
        );
    }

    fn ordinary() -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: OutPoint {
                    transaction_id: [7; 32],
                    output_index: 0,
                },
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
    fn rejects_unsupported_coinbase_transaction_version() {
        let mut tx = coinbase();
        tx.version = 2;
        assert_eq!(
            validate_block_transactions(&[tx]).unwrap_err(),
            BlockTransactionError::UnsupportedTransactionVersion {
                transaction_index: 0,
                version: 2,
            }
        );
    }

    #[test]
    fn rejects_unsupported_ordinary_transaction_version() {
        let mut tx = ordinary();
        tx.version = 2;
        assert_eq!(
            validate_block_transactions(&[coinbase(), tx]).unwrap_err(),
            BlockTransactionError::UnsupportedTransactionVersion {
                transaction_index: 1,
                version: 2,
            }
        );
    }

    #[test]
    fn accepts_coinbase_followed_by_final_ordinary_transaction() {
        let transactions = vec![coinbase(), ordinary()];
        let validated = validate_block_transactions(&transactions).unwrap();
        assert_eq!(validated.coinbase, &transactions[0]);
        assert_eq!(validated.ordinary, &transactions[1..]);
    }

    #[test]
    fn rejects_empty_block() {
        assert_eq!(
            validate_block_transactions(&[]).unwrap_err(),
            BlockTransactionError::EmptyBlock
        );
    }

    #[test]
    fn rejects_coinbase_with_wrong_input_count() {
        let mut tx = coinbase();
        tx.inputs.push(tx.inputs[0].clone());
        assert_eq!(
            validate_block_transactions(&[tx]).unwrap_err(),
            BlockTransactionError::CoinbaseInputCount
        );
    }

    #[test]
    fn rejects_coinbase_with_non_null_outpoint() {
        let mut tx = coinbase();
        tx.inputs[0].previous_output.transaction_id[0] = 1;
        assert_eq!(
            validate_block_transactions(&[tx]).unwrap_err(),
            BlockTransactionError::InvalidCoinbaseOutpoint
        );
    }

    #[test]
    fn rejects_coinbase_without_outputs() {
        let mut tx = coinbase();
        tx.outputs.clear();
        assert_eq!(
            validate_block_transactions(&[tx]).unwrap_err(),
            BlockTransactionError::CoinbaseHasNoOutputs
        );
    }

    #[test]
    fn rejects_ordinary_transaction_with_no_inputs() {
        let mut tx = ordinary();
        tx.inputs.clear();
        assert_eq!(
            validate_block_transactions(&[coinbase(), tx]).unwrap_err(),
            BlockTransactionError::OrdinaryTransactionHasNoInputs {
                transaction_index: 1
            }
        );
    }

    #[test]
    fn rejects_ordinary_transaction_with_no_outputs() {
        let mut tx = ordinary();
        tx.outputs.clear();
        assert_eq!(
            validate_block_transactions(&[coinbase(), tx]).unwrap_err(),
            BlockTransactionError::OrdinaryTransactionHasNoOutputs {
                transaction_index: 1
            }
        );
    }

    #[test]
    fn rejects_ordinary_use_of_reserved_null_outpoint() {
        let mut tx = ordinary();
        tx.inputs[0].previous_output = COINBASE_NULL_OUTPOINT;
        assert_eq!(
            validate_block_transactions(&[coinbase(), tx]).unwrap_err(),
            BlockTransactionError::OrdinaryTransactionUsesCoinbaseOutpoint {
                transaction_index: 1
            }
        );
    }

    #[test]
    fn rejects_nonzero_lock_time() {
        let mut tx = ordinary();
        tx.lock_time = 1;
        assert_eq!(
            validate_block_transactions(&[coinbase(), tx]).unwrap_err(),
            BlockTransactionError::NonZeroLockTime {
                transaction_index: 1
            }
        );
    }

    #[test]
    fn rejects_non_final_input_sequence() {
        let mut tx = ordinary();
        tx.inputs[0].sequence -= 1;
        assert_eq!(
            validate_block_transactions(&[coinbase(), tx]).unwrap_err(),
            BlockTransactionError::NonFinalSequence {
                transaction_index: 1,
                input_index: 0
            }
        );
    }
}
