//! Deterministic in-memory UTXO state transition prototype.
//!
//! This module only manages output existence and value conservation. Callers
//! MUST validate transaction structure, signatures/locking scripts, maturity,
//! lock-time rules, and chain context before applying a transaction. The
//! transaction identifier is supplied by the caller because SleepPanda's
//! transaction-ID hash has not yet been finalized. This is not persistent
//! storage and does not implement block-level rollback or reorganization.

use std::collections::{BTreeMap, BTreeSet};

use crate::transaction::{OutPoint, Transaction, TransactionError, TxOutput};

/// An output currently available to be spent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Utxo {
    pub output: TxOutput,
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
}

impl From<TransactionError> for UtxoError {
    fn from(error: TransactionError) -> Self {
        Self::Value(error)
    }
}

impl UtxoSet {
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
    /// The supplied transaction_id must be the canonical identifier computed
    /// by the caller. All inputs must already exist in this set. This method
    /// checks duplicate/missing inputs, output collisions, and value
    /// conservation, but does NOT validate signatures, scripts, coinbase
    /// maturity, or transaction IDs. The caller must perform those consensus
    /// checks first.
    pub fn apply_transaction(
        &mut self,
        transaction: &Transaction,
        transaction_id: [u8; 32],
    ) -> Result<u64, UtxoError> {
        if transaction.inputs.is_empty() {
            return Err(UtxoError::EmptyInputs);
        }
        if transaction.outputs.is_empty() {
            return Err(UtxoError::EmptyOutputs);
        }
        u32::try_from(transaction.outputs.len()).map_err(|_| UtxoError::TooManyOutputs)?;

        let mut seen = BTreeSet::new();
        let mut input_values = Vec::with_capacity(transaction.inputs.len());
        for input in &transaction.inputs {
            let outpoint = input.previous_output;
            if !seen.insert(outpoint) {
                return Err(UtxoError::DuplicateInput(outpoint));
            }
            let utxo = self
                .entries
                .get(&outpoint)
                .ok_or(UtxoError::MissingInput(outpoint))?;
            input_values.push(utxo.output.value);
        }

        // Compute the fee before mutating any state.
        let fee = transaction.fee_from_input_values(&input_values)?;

        // Preflight every new outpoint against the original state, including
        // inputs that this transaction is about to consume.
        for (index, _) in transaction.outputs.iter().enumerate() {
            let outpoint = OutPoint {
                transaction_id,
                output_index: index as u32,
            };
            if self.entries.contains_key(&outpoint) {
                return Err(UtxoError::OutputAlreadyExists(outpoint));
            }
        }

        // Stage the transition on a clone so failures cannot leave the live
        // state half-updated.
        let mut staged = self.entries.clone();
        for input in &transaction.inputs {
            staged.remove(&input.previous_output);
        }
        for (index, output) in transaction.outputs.iter().enumerate() {
            let outpoint = OutPoint {
                transaction_id,
                output_index: index as u32,
            };
            staged.insert(outpoint, Utxo { output: output.clone() });
        }
        self.entries = staged;

        Ok(fee)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::TxInput;

    fn outpoint(byte: u8, index: u32) -> OutPoint {
        OutPoint { transaction_id: [byte; 32], output_index: index }
    }

    fn spend(inputs: Vec<OutPoint>, outputs: Vec<TxOutput>) -> Transaction {
        Transaction {
            version: 1,
            inputs: inputs.into_iter().map(|previous_output| TxInput {
                previous_output,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }).collect(),
            outputs,
            lock_time: 0,
        }
    }

    fn output(value: u64) -> TxOutput {
        TxOutput { value, locking_script: vec![0x51] }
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
        assert_eq!(set.apply_transaction(&tx, [3; 32]), Err(UtxoError::MissingInput(input)));
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_duplicate_input_within_transaction() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input, input], vec![output(100)]);
        assert_eq!(set.apply_transaction(&tx, [2; 32]), Err(UtxoError::DuplicateInput(input)));
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn rejects_missing_second_input_without_partial_spend() {
        let (mut set, input) = funded_set();
        let missing = outpoint(9, 0);
        let tx = spend(vec![input, missing], vec![output(100)]);
        let before = set.clone();
        assert_eq!(set.apply_transaction(&tx, [2; 32]), Err(UtxoError::MissingInput(missing)));
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_outputs_exceeding_inputs_without_mutation() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![output(101)]);
        let before = set.clone();
        assert!(matches!(set.apply_transaction(&tx, [2; 32]), Err(UtxoError::Value(TransactionError::OutputsExceedInputs { .. }))));
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_output_collision_without_mutation() {
        let (mut set, input) = funded_set();
        set.insert_trusted(outpoint(2, 0), output(5)).unwrap();
        let tx = spend(vec![input], vec![output(90)]);
        let before = set.clone();
        assert_eq!(set.apply_transaction(&tx, [2; 32]), Err(UtxoError::OutputAlreadyExists(outpoint(2, 0))));
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_coinbase_shaped_empty_input_transaction() {
        let (mut set, _) = funded_set();
        let tx = spend(vec![], vec![output(50)]);
        let before = set.clone();
        assert_eq!(set.apply_transaction(&tx, [2; 32]), Err(UtxoError::EmptyInputs));
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_empty_outputs() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![]);
        let before = set.clone();
        assert_eq!(set.apply_transaction(&tx, [2; 32]), Err(UtxoError::EmptyOutputs));
        assert_eq!(set, before);
    }

    #[test]
    fn trusted_insert_rejects_existing_outpoint() {
        let (mut set, input) = funded_set();
        assert_eq!(set.insert_trusted(input, output(1)), Err(UtxoError::OutputAlreadyExists(input)));
    }
}
