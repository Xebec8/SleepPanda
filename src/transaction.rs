//! Canonical transaction data model for the UTXO prototype.
//!
//! This is a wire-format starting point, not a complete transaction validator:
//! signatures, scripts, UTXO lookup, duplicate-input checks, size limits,
//! coinbase rules, and transaction-ID hashing remain separate work.

/// A reference to one previously created transaction output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutPoint {
    /// Transaction identifier bytes (hash algorithm is not yet finalized).
    pub transaction_id: [u8; 32],
    /// Zero-based output index in the referenced transaction.
    pub output_index: u32,
}

/// A spend of a previous UTXO.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxInput {
    pub previous_output: OutPoint,
    /// Unlocking data; its script semantics are not yet implemented.
    pub unlocking_data: Vec<u8>,
    pub sequence: u32,
}

/// A newly created UTXO.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxOutput {
    /// Value in atomic units (1 SPND = 100,000,000 units).
    pub value: u64,
    /// Locking script bytes; script execution is not yet implemented.
    pub locking_script: Vec<u8>,
}

/// UTXO transaction. The first version uses explicit little-endian lengths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transaction {
    pub version: u32,
    pub inputs: Vec<TxInput>,
    pub outputs: Vec<TxOutput>,
    pub lock_time: u32,
}

/// Errors encountered while serializing or calculating transaction values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionError {
    TooManyInputs,
    TooManyOutputs,
    ScriptTooLarge,
    InputCountMismatch,
    InputValueOverflow,
    OutputValueOverflow,
    OutputsExceedInputs { inputs: u64, outputs: u64 },
}

impl Transaction {
    /// Serialize deterministically. All integers and lengths are little-endian.
    ///
    /// Layout: version, input count, inputs, output count, outputs, lock time.
    /// Counts and script lengths are u32. Hashing this byte sequence is
    /// intentionally deferred until SleepPanda's transaction hash is selected.
    pub fn serialize(&self) -> Result<Vec<u8>, TransactionError> {
        let input_count =
            u32::try_from(self.inputs.len()).map_err(|_| TransactionError::TooManyInputs)?;
        let output_count =
            u32::try_from(self.outputs.len()).map_err(|_| TransactionError::TooManyOutputs)?;

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&self.version.to_le_bytes());
        bytes.extend_from_slice(&input_count.to_le_bytes());

        for input in &self.inputs {
            let script_len = u32::try_from(input.unlocking_data.len())
                .map_err(|_| TransactionError::ScriptTooLarge)?;
            bytes.extend_from_slice(&input.previous_output.transaction_id);
            bytes.extend_from_slice(&input.previous_output.output_index.to_le_bytes());
            bytes.extend_from_slice(&script_len.to_le_bytes());
            bytes.extend_from_slice(&input.unlocking_data);
            bytes.extend_from_slice(&input.sequence.to_le_bytes());
        }

        bytes.extend_from_slice(&output_count.to_le_bytes());
        for output in &self.outputs {
            let script_len = u32::try_from(output.locking_script.len())
                .map_err(|_| TransactionError::ScriptTooLarge)?;
            bytes.extend_from_slice(&output.value.to_le_bytes());
            bytes.extend_from_slice(&script_len.to_le_bytes());
            bytes.extend_from_slice(&output.locking_script);
        }

        bytes.extend_from_slice(&self.lock_time.to_le_bytes());
        Ok(bytes)
    }

    /// Calculate the fee from independently resolved UTXO input values.
    ///
    /// The supplied values must correspond one-for-one and in order with
    /// inputs, after the caller has verified that each UTXO exists and is
    /// spendable. This method does not validate signatures or scripts.
    pub fn fee_from_input_values(&self, input_values: &[u64]) -> Result<u64, TransactionError> {
        if input_values.len() != self.inputs.len() {
            return Err(TransactionError::InputCountMismatch);
        }
        let inputs = input_values.iter().try_fold(0u64, |sum, value| {
            sum.checked_add(*value)
                .ok_or(TransactionError::InputValueOverflow)
        })?;
        let outputs = self.outputs.iter().try_fold(0u64, |sum, output| {
            sum.checked_add(output.value)
                .ok_or(TransactionError::OutputValueOverflow)
        })?;
        inputs
            .checked_sub(outputs)
            .ok_or(TransactionError::OutputsExceedInputs { inputs, outputs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Transaction {
        Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: OutPoint {
                    transaction_id: [0x11; 32],
                    output_index: 2,
                },
                unlocking_data: vec![0xaa, 0xbb],
                sequence: 0xffff_fffe,
            }],
            outputs: vec![TxOutput {
                value: 123_456_789,
                locking_script: vec![0x51],
            }],
            lock_time: 42,
        }
    }

    #[test]
    fn serialization_is_deterministic_and_little_endian() {
        let tx = sample();
        let bytes = tx.serialize().unwrap();
        assert_eq!(&bytes[0..4], &1u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &1u32.to_le_bytes());
        assert_eq!(&bytes[8..40], &[0x11; 32]);
        assert_eq!(&bytes[40..44], &2u32.to_le_bytes());
        assert_eq!(&bytes[44..48], &2u32.to_le_bytes());
        assert_eq!(&bytes[48..50], &[0xaa, 0xbb]);
        assert_eq!(&bytes[50..54], &0xffff_fffeu32.to_le_bytes());
        assert_eq!(&bytes[54..58], &1u32.to_le_bytes());
        assert_eq!(&bytes[58..66], &123_456_789u64.to_le_bytes());
        assert_eq!(&bytes[66..70], &1u32.to_le_bytes());
        assert_eq!(&bytes[70..71], &[0x51]);
        assert_eq!(&bytes[71..75], &42u32.to_le_bytes());
        assert_eq!(tx.serialize().unwrap(), bytes);
    }

    #[test]
    fn calculates_fee_from_resolved_inputs() {
        let tx = sample();
        assert_eq!(tx.fee_from_input_values(&[200_000_000]), Ok(76_543_211));
    }

    #[test]
    fn rejects_outputs_greater_than_inputs() {
        let tx = sample();
        assert_eq!(
            tx.fee_from_input_values(&[1]),
            Err(TransactionError::OutputsExceedInputs {
                inputs: 1,
                outputs: 123_456_789,
            })
        );
    }

    #[test]
    fn detects_input_sum_overflow() {
        let mut tx = sample();
        tx.inputs.push(tx.inputs[0].clone());
        assert_eq!(
            tx.fee_from_input_values(&[u64::MAX, 1]),
            Err(TransactionError::InputValueOverflow)
        );
    }

    #[test]
    fn detects_output_sum_overflow() {
        let mut tx = sample();
        tx.outputs = vec![
            TxOutput {
                value: u64::MAX,
                locking_script: vec![],
            },
            TxOutput {
                value: 1,
                locking_script: vec![],
            },
        ];
        assert_eq!(
            tx.fee_from_input_values(&[u64::MAX]),
            Err(TransactionError::OutputValueOverflow)
        );
    }

    #[test]
    fn rejects_mismatched_resolved_input_count() {
        assert_eq!(
            sample().fee_from_input_values(&[]),
            Err(TransactionError::InputCountMismatch)
        );
    }
}
