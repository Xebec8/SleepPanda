//! Deterministic in-memory UTXO state transition prototype.
//!
//! This module only manages output existence and value conservation. Callers
//! MUST validate transaction structure, signatures/locking scripts, maturity,
//! lock-time rules, and chain context before applying a transaction. The
//! transaction identifier is supplied by the caller because SleepPanda's
//! transaction-ID hash has not yet been finalized. This is not persistent
//! storage and does not implement block-level rollback or reorganization.

use std::collections::{BTreeMap, BTreeSet};

use crate::reward::{validate_reward_claim, RewardError};
use crate::transaction::{OutPoint, Transaction, TransactionError, TxOutput};

/// An output currently available to be spent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Utxo {
    pub output: TxOutput,
}

/// Undo data for one successfully applied transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransactionUndo {
    spent: Vec<(OutPoint, Utxo)>,
    created: Vec<OutPoint>,
}

/// Undo data for an ordered batch of non-coinbase transactions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockUndo {
    transactions: Vec<TransactionUndo>,
    coinbase_created: Vec<OutPoint>,
}

/// Deterministic set of unspent transaction outputs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UtxoSet {
    entries: BTreeMap<OutPoint, Utxo>,
}

/// Errors from applying a non-coinbase transaction to the UTXO set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UtxoError {
    EmptyInputs,
    EmptyOutputs,
    TooManyOutputs,
    DuplicateInput(OutPoint),
    MissingInput(OutPoint),
    OutputAlreadyExists(OutPoint),
    Value(TransactionError),
    TotalValueOverflow,
    UndoMismatch(OutPoint),
    Reward(RewardError),
}

impl From<RewardError> for UtxoError {
    fn from(error: RewardError) -> Self {
        Self::Reward(error)
    }
}

impl From<TransactionError> for UtxoError {
    fn from(error: TransactionError) -> Self {
        Self::Value(error)
    }
}

impl UtxoSet {
    /// Iterate over the deterministic snapshot records for the persistence layer.
    pub(crate) fn snapshot_entries(&self) -> impl Iterator<Item = (&OutPoint, &Utxo)> {
        self.entries.iter()
    }

    /// Create an empty UTXO set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of currently unspent outputs.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the set contains no outputs.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up an unspent output.
    pub fn get(&self, outpoint: &OutPoint) -> Option<&Utxo> {
        self.entries.get(outpoint)
    }

    /// Sum all unspent values with overflow detection.
    pub fn total_value(&self) -> Result<u64, UtxoError> {
        self.entries.values().try_fold(0u64, |sum, utxo| {
            sum.checked_add(utxo.output.value)
                .ok_or(UtxoError::TotalValueOverflow)
        })
    }

    /// Insert a trusted initial-chain or block-created output.
    ///
    /// This low-level operation does not prove that the output was authorized
    /// by a valid block. Consensus/block validation must precede its use.
    pub fn insert_trusted(
        &mut self,
        outpoint: OutPoint,
        output: TxOutput,
    ) -> Result<(), UtxoError> {
        if self.entries.contains_key(&outpoint) {
            return Err(UtxoError::OutputAlreadyExists(outpoint));
        }
        self.entries.insert(outpoint, Utxo { output });
        Ok(())
    }

    /// Atomically consume inputs and create outputs for a non-coinbase tx.
    ///
    /// Returns the fee. Use `apply_transaction_with_undo` when a caller needs
    /// to support disconnecting this transaction later.
    pub fn apply_transaction(
        &mut self,
        transaction: &Transaction,
        transaction_id: [u8; 32],
    ) -> Result<u64, UtxoError> {
        self.apply_transaction_with_undo(transaction, transaction_id)
            .map(|(fee, _undo)| fee)
    }

    /// Apply one non-coinbase transaction and return the exact undo record.
    ///
    /// The supplied transaction_id must be the canonical identifier computed
    /// by the caller. Script/signature, maturity, lock-time, transaction-ID,
    /// and chain-context validation remain the caller's responsibility.
    pub fn apply_transaction_with_undo(
        &mut self,
        transaction: &Transaction,
        transaction_id: [u8; 32],
    ) -> Result<(u64, TransactionUndo), UtxoError> {
        if transaction.inputs.is_empty() {
            return Err(UtxoError::EmptyInputs);
        }
        if transaction.outputs.is_empty() {
            return Err(UtxoError::EmptyOutputs);
        }
        u32::try_from(transaction.outputs.len()).map_err(|_| UtxoError::TooManyOutputs)?;

        let mut seen = BTreeSet::new();
        let mut input_values = Vec::with_capacity(transaction.inputs.len());
        let mut spent = Vec::with_capacity(transaction.inputs.len());
        for input in &transaction.inputs {
            let outpoint = input.previous_output;
            if !seen.insert(outpoint) {
                return Err(UtxoError::DuplicateInput(outpoint));
            }
            let utxo = self
                .entries
                .get(&outpoint)
                .cloned()
                .ok_or(UtxoError::MissingInput(outpoint))?;
            input_values.push(utxo.output.value);
            spent.push((outpoint, utxo));
        }

        let fee = transaction.fee_from_input_values(&input_values)?;

        let mut created = Vec::with_capacity(transaction.outputs.len());
        for index in 0..transaction.outputs.len() {
            let outpoint = OutPoint {
                transaction_id,
                output_index: index as u32,
            };
            if self.entries.contains_key(&outpoint) {
                return Err(UtxoError::OutputAlreadyExists(outpoint));
            }
            created.push(outpoint);
        }

        // Stage all changes before replacing the live state.
        let mut staged = self.entries.clone();
        for (outpoint, _) in &spent {
            staged.remove(outpoint);
        }
        for (outpoint, output) in created.iter().copied().zip(&transaction.outputs) {
            staged.insert(
                outpoint,
                Utxo {
                    output: output.clone(),
                },
            );
        }
        self.entries = staged;

        Ok((fee, TransactionUndo { spent, created }))
    }

    /// Apply an ordered sequence of non-coinbase transactions atomically.
    ///
    /// Transactions later in the slice may spend outputs created by earlier
    /// transactions in the same batch. On any failure, the original UTXO set
    /// remains unchanged. Coinbase outputs are intentionally not included;
    /// block reward validation/creation must be handled by the block layer.
    pub fn apply_transactions(
        &mut self,
        transactions: &[(&Transaction, [u8; 32])],
    ) -> Result<(u64, BlockUndo), UtxoError> {
        let mut staged = self.clone();
        let mut total_fees = 0u64;
        let mut undo = BlockUndo::default();

        for (transaction, transaction_id) in transactions {
            let (fee, transaction_undo) =
                staged.apply_transaction_with_undo(transaction, *transaction_id)?;
            total_fees = total_fees
                .checked_add(fee)
                .ok_or(UtxoError::TotalValueOverflow)?;
            undo.transactions.push(transaction_undo);
        }

        *self = staged;
        Ok((total_fees, undo))
    }

    /// Atomically connect a block's non-coinbase transactions and coinbase outputs.
    ///
    /// Ordinary transactions are applied first, so they cannot spend outputs
    /// created by this block's coinbase transaction. Coinbase outputs are
    /// inserted only after all ordinary transactions have been processed.
    /// Their total value must not exceed the next subsidy plus valid fees.
    /// The caller supplies the canonical coinbase transaction ID and the
    /// cumulative subsidy issued before this block.
    ///
    /// This is a state-transition primitive, not full block validation.
    /// Scripts/signatures, transaction IDs, header/merkle validity, coinbase
    /// structure, maturity, and chain context remain caller responsibilities.
    pub fn apply_block(
        &mut self,
        coinbase_transaction_id: [u8; 32],
        coinbase_outputs: &[TxOutput],
        transactions: &[(&Transaction, [u8; 32])],
        subsidy_issued_before_block: u128,
    ) -> Result<(u64, BlockUndo), UtxoError> {
        if coinbase_outputs.is_empty() {
            return Err(UtxoError::EmptyOutputs);
        }
        u32::try_from(coinbase_outputs.len()).map_err(|_| UtxoError::TooManyOutputs)?;

        let mut staged = self.clone();
        let (total_fees, mut undo) = staged.apply_transactions(transactions)?;
        let claimed_reward = coinbase_outputs.iter().try_fold(0u128, |sum, output| {
            sum.checked_add(u128::from(output.value))
                .ok_or(UtxoError::TotalValueOverflow)
        })?;
        validate_reward_claim(
            subsidy_issued_before_block,
            u128::from(total_fees),
            claimed_reward,
        )?;

        let mut coinbase_created = Vec::with_capacity(coinbase_outputs.len());
        for (index, output) in coinbase_outputs.iter().enumerate() {
            let outpoint = OutPoint {
                transaction_id: coinbase_transaction_id,
                output_index: index as u32,
            };
            if staged.entries.contains_key(&outpoint) {
                return Err(UtxoError::OutputAlreadyExists(outpoint));
            }
            coinbase_created.push(outpoint);
            staged.entries.insert(
                outpoint,
                Utxo {
                    output: output.clone(),
                },
            );
        }
        undo.coinbase_created = coinbase_created;
        *self = staged;
        Ok((total_fees, undo))
    }

    /// Disconnect a batch in reverse transaction order using its undo data.
    ///
    /// The operation is atomic: inconsistent undo data leaves the live set
    /// unchanged. The caller must ensure this undo record belongs to the
    /// current active tip and is applied exactly once.
    pub fn disconnect_transactions(&mut self, undo: &BlockUndo) -> Result<(), UtxoError> {
        let mut staged = self.clone();

        for transaction_undo in undo.transactions.iter().rev() {
            for outpoint in &transaction_undo.created {
                if !staged.entries.contains_key(outpoint) {
                    return Err(UtxoError::UndoMismatch(*outpoint));
                }
            }
            for (outpoint, _) in &transaction_undo.spent {
                if staged.entries.contains_key(outpoint) {
                    return Err(UtxoError::UndoMismatch(*outpoint));
                }
            }

            for outpoint in &transaction_undo.created {
                staged.entries.remove(outpoint);
            }
            for (outpoint, utxo) in &transaction_undo.spent {
                staged.entries.insert(*outpoint, utxo.clone());
            }
        }

        // Coinbase outputs are removed after ordinary transactions unwind.
        for outpoint in &undo.coinbase_created {
            if !staged.entries.contains_key(outpoint) {
                return Err(UtxoError::UndoMismatch(*outpoint));
            }
        }
        for outpoint in &undo.coinbase_created {
            staged.entries.remove(outpoint);
        }

        *self = staged;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::TxInput;

    fn outpoint(byte: u8, index: u32) -> OutPoint {
        OutPoint {
            transaction_id: [byte; 32],
            output_index: index,
        }
    }

    fn spend(inputs: Vec<OutPoint>, outputs: Vec<TxOutput>) -> Transaction {
        Transaction {
            version: 1,
            inputs: inputs
                .into_iter()
                .map(|previous_output| TxInput {
                    previous_output,
                    unlocking_data: vec![],
                    sequence: u32::MAX,
                })
                .collect(),
            outputs,
            lock_time: 0,
        }
    }

    fn output(value: u64) -> TxOutput {
        TxOutput {
            value,
            locking_script: vec![0x51],
        }
    }

    fn funded_set() -> (UtxoSet, OutPoint) {
        let point = outpoint(1, 0);
        let mut set = UtxoSet::new();
        set.insert_trusted(point, output(100)).unwrap();
        (set, point)
    }

    #[test]
    fn applies_spend_and_creates_new_outputs() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![output(70), output(20)]);
        assert_eq!(set.apply_transaction(&tx, [2; 32]), Ok(10));
        assert!(set.get(&input).is_none());
        assert_eq!(set.get(&outpoint(2, 0)).unwrap().output.value, 70);
        assert_eq!(set.get(&outpoint(2, 1)).unwrap().output.value, 20);
        assert_eq!(set.total_value(), Ok(90));
    }

    #[test]
    fn rejects_double_spend_of_already_consumed_output() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![output(90)]);
        assert_eq!(set.apply_transaction(&tx, [2; 32]), Ok(10));
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [3; 32]),
            Err(UtxoError::MissingInput(input))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_duplicate_input_within_transaction() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input, input], vec![output(100)]);
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::DuplicateInput(input))
        );
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn rejects_missing_second_input_without_partial_spend() {
        let (mut set, input) = funded_set();
        let missing = outpoint(9, 0);
        let tx = spend(vec![input, missing], vec![output(100)]);
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::MissingInput(missing))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_outputs_exceeding_inputs_without_mutation() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![output(101)]);
        let before = set.clone();
        assert!(matches!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::Value(
                TransactionError::OutputsExceedInputs { .. }
            ))
        ));
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_output_collision_without_mutation() {
        let (mut set, input) = funded_set();
        set.insert_trusted(outpoint(2, 0), output(5)).unwrap();
        let tx = spend(vec![input], vec![output(90)]);
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::OutputAlreadyExists(outpoint(2, 0)))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_coinbase_shaped_empty_input_transaction() {
        let (mut set, _) = funded_set();
        let tx = spend(vec![], vec![output(50)]);
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::EmptyInputs)
        );
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_empty_outputs() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![]);
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::EmptyOutputs)
        );
        assert_eq!(set, before);
    }

    #[test]
    fn trusted_insert_rejects_existing_outpoint() {
        let (mut set, input) = funded_set();
        assert_eq!(
            set.insert_trusted(input, output(1)),
            Err(UtxoError::OutputAlreadyExists(input))
        );
    }
    #[test]
    fn transaction_undo_restores_exact_previous_state() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let tx = spend(vec![input], vec![output(75)]);
        let (fee, undo) = set.apply_transaction_with_undo(&tx, [2; 32]).unwrap();
        assert_eq!(fee, 25);
        assert_ne!(set, before);
        set.disconnect_transactions(&BlockUndo {
            transactions: vec![undo],
            coinbase_created: vec![],
        })
        .unwrap();
        assert_eq!(set, before);
    }

    #[test]
    fn batch_can_spend_output_created_earlier_in_same_batch() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let first = spend(vec![input], vec![output(90)]);
        let second = spend(vec![outpoint(2, 0)], vec![output(80)]);
        let (fees, undo) = set
            .apply_transactions(&[(&first, [2; 32]), (&second, [3; 32])])
            .unwrap();
        assert_eq!(fees, 20);
        assert_eq!(set.get(&outpoint(3, 0)).unwrap().output.value, 80);
        set.disconnect_transactions(&undo).unwrap();
        assert_eq!(set, before);
    }

    #[test]
    fn failed_batch_does_not_mutate_state() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let valid = spend(vec![input], vec![output(90)]);
        let invalid = spend(vec![outpoint(99, 0)], vec![output(1)]);
        assert_eq!(
            set.apply_transactions(&[(&valid, [2; 32]), (&invalid, [3; 32])]),
            Err(UtxoError::MissingInput(outpoint(99, 0)))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn block_connects_transactions_and_coinbase_then_disconnects_exactly() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let tx = spend(vec![input], vec![output(90)]);
        let coinbase_outputs = vec![output(5 * 100_000_000 + 10)];
        let (fees, undo) = set
            .apply_block([4; 32], &coinbase_outputs, &[(&tx, [2; 32])], 0)
            .unwrap();
        assert_eq!(fees, 10);
        assert_eq!(set.get(&outpoint(4, 0)).unwrap().output.value, 500_000_010);
        set.disconnect_transactions(&undo).unwrap();
        assert_eq!(set, before);
    }

    #[test]
    fn block_rejects_overclaimed_coinbase_without_mutation() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let tx = spend(vec![input], vec![output(90)]);
        let error = set.apply_block([4; 32], &[output(500_000_011)], &[(&tx, [2; 32])], 0);
        assert!(matches!(
            error,
            Err(UtxoError::Reward(RewardError::RewardExceedsMaximum { .. }))
        ));
        assert_eq!(set, before);
    }

    #[test]
    fn block_coinbase_outputs_cannot_be_spent_in_same_block() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let tx = spend(vec![outpoint(4, 0)], vec![output(1)]);
        let result = set.apply_block([4; 32], &[output(5 * 100_000_000)], &[(&tx, [2; 32])], 0);
        assert_eq!(result, Err(UtxoError::MissingInput(outpoint(4, 0))));
        assert_eq!(set, before);
        assert!(set.get(&input).is_some());
    }

    #[test]
    fn block_rejects_coinbase_outpoint_collision_without_mutation() {
        let (mut set, input) = funded_set();
        set.insert_trusted(outpoint(4, 0), output(1)).unwrap();
        let before = set.clone();
        let tx = spend(vec![input], vec![output(90)]);
        assert_eq!(
            set.apply_block([4; 32], &[output(5 * 100_000_000)], &[(&tx, [2; 32])], 0),
            Err(UtxoError::OutputAlreadyExists(outpoint(4, 0)))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn invalid_undo_does_not_mutate_state() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![output(90)]);
        let (_, undo) = set.apply_transaction_with_undo(&tx, [2; 32]).unwrap();
        let before = set.clone();
        let mut invalid = undo;
        invalid.created[0] = outpoint(88, 0);
        assert_eq!(
            set.disconnect_transactions(&BlockUndo {
                transactions: vec![invalid],
                coinbase_created: vec![]
            }),
            Err(UtxoError::UndoMismatch(outpoint(88, 0)))
        );
        assert_eq!(set, before);
    }
}
