//! Guarded composition of v1 block transaction checks and UTXO updates.
//!
//! This connects structural coinbase/finality checks, Ed25519 input
//! authorization, sequential same-block UTXO visibility, fee accounting, and
//! the existing atomic UTXO block transition. It is not a full block validator:
//! header/PoW, Merkle root, timestamps, maturity, consensus resource limits,
//! and canonical TxId derivation remain caller responsibilities.

use crate::block_index::BranchBlockIndex;
use crate::block_transactions::{
    validate_block_transactions, validate_coinbase_extra_nonce_commitment, BlockTransactionError,
};
use crate::coinbase_maturity::{validate_coinbase_maturity, CoinbaseMaturityError};
use crate::signing::NETWORK_ID_LENGTH;
use crate::spend_validation::{validate_input_authorizations, SpendAuthorizationError};
use crate::transaction::Transaction;
use crate::utxo::{BlockUndo, UtxoError, UtxoSet};

/// Errors from the guarded block transaction transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockTransactionTransitionError {
    Structure(BlockTransactionError),
    Authorization {
        transaction_index: usize,
        error: SpendAuthorizationError,
    },
    TransactionIdCountMismatch,
    FeeOverflow,
    StateTransition(UtxoError),
    CoinbaseMaturity(CoinbaseMaturityError),
}

/// Validate and atomically apply a block's ordered transaction list.
///
/// The first transaction is the coinbase; ordinary_txids must contain one
/// canonical TxId for each later transaction, in exactly the same order.
/// All supplied IDs must be computed with the approved v1 transaction hash suite.
///
/// Ordinary inputs are authorized against a staged UTXO view and applied to
/// that view sequentially. Thus a later transaction may spend outputs created
/// by an earlier ordinary transaction. Current-block coinbase outputs remain
/// unavailable until after all ordinary transactions. The real UTXO set is
/// changed only once the complete transition succeeds.
pub fn apply_validated_block_transactions(
    utxos: &mut UtxoSet,
    transactions: &[Transaction],
    coinbase_txid: [u8; 32],
    ordinary_txids: &[[u8; 32]],
    subsidy_issued_before_block: u128,
    network_id: &[u8; NETWORK_ID_LENGTH],
) -> Result<(u64, BlockUndo), BlockTransactionTransitionError> {
    apply_validated_block_transactions_inner(
        utxos,
        transactions,
        coinbase_txid,
        ordinary_txids,
        subsidy_issued_before_block,
        network_id,
        None,
    )
}

/// Apply a block with exact-branch coinbase maturity enforcement and origin tagging.
///
/// The block index must contain only fully validated ancestors. The supplied
/// block hash and height must identify the candidate being connected.
pub fn apply_validated_block_transactions_with_context(
    utxos: &mut UtxoSet,
    transactions: &[Transaction],
    coinbase_txid: [u8; 32],
    ordinary_txids: &[[u8; 32]],
    subsidy_issued_before_block: u128,
    network_id: &[u8; NETWORK_ID_LENGTH],
    branch_index: &BranchBlockIndex,
    parent_hash: &[u8; 32],
    candidate_hash: [u8; 32],
    candidate_height: u64,
) -> Result<(u64, BlockUndo), BlockTransactionTransitionError> {
    apply_validated_block_transactions_inner(
        utxos,
        transactions,
        coinbase_txid,
        ordinary_txids,
        subsidy_issued_before_block,
        network_id,
        Some((branch_index, parent_hash, candidate_hash, candidate_height)),
    )
}

fn apply_validated_block_transactions_inner(
    utxos: &mut UtxoSet,
    transactions: &[Transaction],
    coinbase_txid: [u8; 32],
    ordinary_txids: &[[u8; 32]],
    subsidy_issued_before_block: u128,
    network_id: &[u8; NETWORK_ID_LENGTH],
    block_context: Option<(&BranchBlockIndex, &[u8; 32], [u8; 32], u64)>,
) -> Result<(u64, BlockUndo), BlockTransactionTransitionError> {
    let validated = validate_block_transactions(transactions)
        .map_err(BlockTransactionTransitionError::Structure)?;
    validate_coinbase_extra_nonce_commitment(&validated.coinbase)
        .map_err(BlockTransactionTransitionError::Structure)?;

    if validated.ordinary.len() != ordinary_txids.len() {
        return Err(BlockTransactionTransitionError::TransactionIdCountMismatch);
    }

    // Preflight signatures in block order against an evolving private copy.
    let mut staged = utxos.clone();
    let mut total_fees = 0u64;
    for (offset, (transaction, txid)) in validated
        .ordinary
        .iter()
        .zip(ordinary_txids.iter())
        .enumerate()
    {
        if let Some((index, parent_hash, _, candidate_height)) = block_context {
            for input in &transaction.inputs {
                if let Some(utxo) = staged.get(&input.previous_output) {
                    if !utxo.origin_metadata_known {
                        return Err(BlockTransactionTransitionError::CoinbaseMaturity(
                            CoinbaseMaturityError::OriginMetadataUnknown,
                        ));
                    }
                    if let Some(origin) = utxo.coinbase_origin {
                        validate_coinbase_maturity(
                            index,
                            &origin.block_hash,
                            parent_hash,
                            candidate_height,
                        )
                        .map_err(BlockTransactionTransitionError::CoinbaseMaturity)?;
                    }
                }
            }
        }
        validate_input_authorizations(transaction, &staged, network_id).map_err(|error| {
            BlockTransactionTransitionError::Authorization {
                transaction_index: offset + 1,
                error,
            }
        })?;
        let fee = staged
            .apply_transaction(transaction, *txid)
            .map_err(BlockTransactionTransitionError::StateTransition)?;
        total_fees = total_fees
            .checked_add(fee)
            .ok_or(BlockTransactionTransitionError::FeeOverflow)?;
    }

    // The authoritative mutation repeats deterministic value/UTXO checks and
    // returns undo data. The staged preflight above proves signatures first.
    let ordinary: Vec<(&Transaction, [u8; 32])> = validated
        .ordinary
        .iter()
        .zip(ordinary_txids.iter().copied())
        .collect();
    let (applied_fees, undo) = match block_context {
        Some((_, _, candidate_hash, candidate_height)) => utxos.apply_block_with_context(
            coinbase_txid,
            &validated.coinbase.outputs[..1],
            &ordinary,
            subsidy_issued_before_block,
            candidate_hash,
            candidate_height,
        ),
        None => utxos.apply_block(
            coinbase_txid,
            &validated.coinbase.outputs[..1],
            &ordinary,
            subsidy_issued_before_block,
        ),
    }
    .map_err(BlockTransactionTransitionError::StateTransition)?;

    debug_assert_eq!(applied_fees, total_fees);
    Ok((applied_fees, undo))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_index::{BranchBlockIndex, IndexedBlock};
    use crate::block_transactions::COINBASE_NULL_OUTPOINT;
    use crate::spend_validation::SINGLE_KEY_LOCK_TAG;
    use crate::transaction::{OutPoint, TxInput, TxOutput};
    use crate::utxo::CoinbaseOrigin;
    use ed25519_dalek::{Signer, SigningKey};

    const NETWORK_ID: [u8; NETWORK_ID_LENGTH] = [0x51; NETWORK_ID_LENGTH];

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

    fn lock_for(key: &SigningKey) -> Vec<u8> {
        let mut script = SINGLE_KEY_LOCK_TAG.to_vec();
        script.extend_from_slice(&key.verifying_key().to_bytes());
        script
    }

    fn funded_utxos(key: &SigningKey) -> (UtxoSet, OutPoint) {
        let point = OutPoint {
            transaction_id: [0x11; 32],
            output_index: 0,
        };
        let mut utxos = UtxoSet::new();
        utxos
            .insert_trusted(
                point,
                TxOutput {
                    value: 700_000_000,
                    locking_script: lock_for(key),
                },
            )
            .unwrap();
        (utxos, point)
    }

    fn signed_spend(point: OutPoint) -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: point,
                unlocking_data: vec![0; 64],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 650_000_000,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        }
    }

    fn sign(tx: &mut Transaction, utxos: &UtxoSet, key: &SigningKey) {
        let previous = &utxos.get(&tx.inputs[0].previous_output).unwrap().output;
        let preimage =
            crate::signing::build_signing_preimage(tx, 0, previous, &NETWORK_ID).unwrap();
        tx.inputs[0].unlocking_data = key.sign(&preimage).to_bytes().to_vec();
    }

    #[test]
    fn applies_authorized_block_and_collects_fees() {
        let key = SigningKey::from_bytes(&[0x29; 32]);
        let (mut utxos, point) = funded_utxos(&key);
        let mut spend = signed_spend(point);
        sign(&mut spend, &utxos, &key);
        let coinbase_id = [0x31; 32];
        let ordinary_id = [0x32; 32];

        let (fees, undo) = apply_validated_block_transactions(
            &mut utxos,
            &[coinbase(), spend],
            coinbase_id,
            &[ordinary_id],
            0,
            &NETWORK_ID,
        )
        .unwrap();

        assert_eq!(fees, 50_000_000);
        assert_eq!(undo.transaction_count(), 1);
        assert_eq!(undo.coinbase_output_count(), 1);
        assert!(utxos.get(&point).is_none());
        assert!(utxos
            .get(&OutPoint {
                transaction_id: ordinary_id,
                output_index: 0
            })
            .is_some());
        assert!(utxos
            .get(&OutPoint {
                transaction_id: coinbase_id,
                output_index: 0
            })
            .is_some());
    }

    #[test]
    fn rejects_invalid_signature_without_mutating_original_state() {
        let key = SigningKey::from_bytes(&[0x2a; 32]);
        let (mut utxos, point) = funded_utxos(&key);
        let mut spend = signed_spend(point);
        sign(&mut spend, &utxos, &key);
        spend.outputs[0].value -= 1;
        let before = utxos.clone();

        let result = apply_validated_block_transactions(
            &mut utxos,
            &[coinbase(), spend],
            [0x41; 32],
            &[[0x42; 32]],
            0,
            &NETWORK_ID,
        );

        assert!(matches!(
            result,
            Err(BlockTransactionTransitionError::Authorization {
                transaction_index: 1,
                ..
            })
        ));
        assert_eq!(utxos, before);
    }

    #[test]
    fn rejects_wrong_txid_count_without_mutating_state() {
        let key = SigningKey::from_bytes(&[0x2b; 32]);
        let (mut utxos, point) = funded_utxos(&key);
        let mut spend = signed_spend(point);
        sign(&mut spend, &utxos, &key);
        let before = utxos.clone();

        assert_eq!(
            apply_validated_block_transactions(
                &mut utxos,
                &[coinbase(), spend],
                [0x51; 32],
                &[],
                0,
                &NETWORK_ID,
            ),
            Err(BlockTransactionTransitionError::TransactionIdCountMismatch)
        );
        assert_eq!(utxos, before);
    }

    fn maturity_index(tip_height: u64) -> BranchBlockIndex {
        let mut index = BranchBlockIndex::new();
        index
            .insert_genesis(IndexedBlock {
                hash: [1; 32],
                parent_hash: [0; 32],
                height: 0,
                timestamp: 0,
                target: [0x7f; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();
        for height in 1..=tip_height {
            index
                .insert_validated_child(IndexedBlock {
                    hash: [(height as u8).wrapping_add(1); 32],
                    parent_hash: [height as u8; 32],
                    height,
                    timestamp: height * 60,
                    target: [0x7f; 32],
                    cumulative_subsidy_issued: 0,
                })
                .unwrap();
        }
        index
    }

    #[test]
    fn contextual_block_application_enforces_coinbase_maturity_and_tags_new_outputs() {
        let key = SigningKey::from_bytes(&[0x39; 32]);
        let point = OutPoint {
            transaction_id: [0x22; 32],
            output_index: 0,
        };
        let mut utxos = UtxoSet::new();
        utxos
            .insert_trusted_with_coinbase_origin(
                point,
                TxOutput {
                    value: 700_000_000,
                    locking_script: lock_for(&key),
                },
                CoinbaseOrigin {
                    block_hash: [2; 32],
                    height: 1,
                },
            )
            .unwrap();
        let mut spend = signed_spend(point);
        sign(&mut spend, &utxos, &key);

        // At candidate height 100 the height-1 coinbase is still immature.
        let short_index = maturity_index(99);
        let before = utxos.clone();
        let rejected = apply_validated_block_transactions_with_context(
            &mut utxos,
            &[coinbase(), spend.clone()],
            [0x31; 32],
            &[[0x32; 32]],
            0,
            &NETWORK_ID,
            &short_index,
            &[100; 32],
            [0xc8; 32],
            100,
        );
        assert!(matches!(
            rejected,
            Err(BlockTransactionTransitionError::CoinbaseMaturity(
                CoinbaseMaturityError::Immature {
                    creation_height: 1,
                    candidate_height: 100,
                    ..
                }
            ))
        ));
        assert_eq!(utxos, before);

        // At candidate height 101 the same output is mature and the new
        // coinbase output records its creating block for future checks.
        let mature_index = maturity_index(100);
        let (_, _) = apply_validated_block_transactions_with_context(
            &mut utxos,
            &[coinbase(), spend],
            [0x41; 32],
            &[[0x42; 32]],
            0,
            &NETWORK_ID,
            &mature_index,
            &[101; 32],
            [0xc9; 32],
            101,
        )
        .unwrap();
        assert_eq!(
            utxos
                .get(&OutPoint {
                    transaction_id: [0x41; 32],
                    output_index: 0
                })
                .unwrap()
                .coinbase_origin,
            Some(CoinbaseOrigin {
                block_hash: [0xc9; 32],
                height: 101
            })
        );
    }

    #[test]
    fn contextual_transition_rejects_unclassified_legacy_outputs() {
        let key = SigningKey::from_bytes(&[0x3a; 32]);
        let point = OutPoint {
            transaction_id: [0x23; 32],
            output_index: 0,
        };
        let mut utxos = UtxoSet::new();
        utxos
            .insert_legacy_unknown_origin(
                point,
                TxOutput {
                    value: 700_000_000,
                    locking_script: lock_for(&key),
                },
            )
            .unwrap();
        let mut spend = signed_spend(point);
        sign(&mut spend, &utxos, &key);
        let index = maturity_index(100);

        let result = apply_validated_block_transactions_with_context(
            &mut utxos,
            &[coinbase(), spend],
            [0x51; 32],
            &[[0x52; 32]],
            0,
            &NETWORK_ID,
            &index,
            &[101; 32],
            [0xca; 32],
            101,
        );
        assert_eq!(
            result,
            Err(BlockTransactionTransitionError::CoinbaseMaturity(
                CoinbaseMaturityError::OriginMetadataUnknown
            ))
        );
        assert!(utxos.get(&point).is_some());
    }

    #[test]
    fn rejects_malformed_coinbase_commitment_before_mutating_state() {
        let key = SigningKey::from_bytes(&[0x2d; 32]);
        let (mut utxos, _) = funded_utxos(&key);
        let before = utxos.clone();
        let mut malformed = coinbase();
        malformed.outputs[1].locking_script[2] ^= 0x01;

        let result = apply_validated_block_transactions(
            &mut utxos, &[malformed], [0x61; 32], &[], 0, &NETWORK_ID,
        );
        assert_eq!(
            result,
            Err(BlockTransactionTransitionError::Structure(
                BlockTransactionError::InvalidCoinbaseExtraNonceCommitment
            ))
        );
        assert_eq!(utxos, before);
    }

    #[test]
    fn rejects_non_coinbase_first_transaction() {
        let key = SigningKey::from_bytes(&[0x2c; 32]);
        let (mut utxos, point) = funded_utxos(&key);
        let mut spend = signed_spend(point);
        sign(&mut spend, &utxos, &key);

        assert!(matches!(
            apply_validated_block_transactions(
                &mut utxos,
                &[spend],
                [0x61; 32],
                &[],
                0,
                &NETWORK_ID,
            ),
            Err(BlockTransactionTransitionError::Structure(
                BlockTransactionError::InvalidCoinbaseOutpoint
            ))
        ));
    }
}
