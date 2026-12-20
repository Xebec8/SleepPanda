//! Canonical transaction data model for the UTXO prototype.
//!
//! This is a wire-format starting point, not a complete transaction validator:
//! signatures, scripts, UTXO lookup, duplicate-input checks, consensus size
//! limits, and coinbase rules remain separate validation work. Canonical
//! TxId/AuthId hashing is implemented separately in `transaction_hash`.

/// A reference to one previously created transaction output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutPoint {
    /// Canonical 32-byte transaction identifier (derived by `transaction_hash`).
    pub transaction_id: [u8; 32],
    /// Zero-based output index in the referenced transaction.
    pub output_index: u32,
}

/// A spend of a previous UTXO.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxInput {
    pub previous_output: OutPoint,
    /// Unlocking data; canonical encoding and hashing are defined separately
    /// from the v1 Ed25519 authorization validator.
    pub unlocking_data: Vec<u8>,
    pub sequence: u32,
}

/// A newly created UTXO.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxOutput {
    /// Value in atomic units (1 SPND = 100,000,000 units).
    pub value: u64,
    /// Locking script bytes; v1 authorization validation is defined separately.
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
    TruncatedEncoding,
    TrailingEncodingBytes,
    EncodedTransactionTooLarge,
    InvalidEncodingLimits,
    InputCountLimitExceeded,
    OutputCountLimitExceeded,
    LockingScriptLimitExceeded,
    UnlockingDataLimitExceeded,
}

impl Transaction {
    /// Decode one canonical full transaction, enforcing caller-supplied limits.
    /// This does not perform signature or contextual consensus validation.
    pub fn deserialize(
        bytes: &[u8],
        limits: crate::transaction_hash::TransactionEncodingLimits,
    ) -> Result<Self, TransactionError> {
        if limits.max_encoded_bytes == 0
            || limits.max_inputs == 0
            || limits.max_outputs == 0
            || limits.max_locking_script_bytes == 0
            || limits.max_unlocking_data_bytes == 0
        {
            return Err(TransactionError::InvalidEncodingLimits);
        }
        if bytes.len() > limits.max_encoded_bytes {
            return Err(TransactionError::EncodedTransactionTooLarge);
        }
        let mut cursor = 0usize;
        let version = read_u32(bytes, &mut cursor)?;
        let input_count = read_u32(bytes, &mut cursor)? as usize;
        if input_count > limits.max_inputs {
            return Err(TransactionError::InputCountLimitExceeded);
        }
        // An input needs at least 44 bytes (outpoint, empty script length,
        // sequence). Bound the reservation by the bytes actually available.
        if input_count > (bytes.len() - cursor) / 44 {
            return Err(TransactionError::TruncatedEncoding);
        }
        let mut inputs = Vec::with_capacity(input_count);
        for _ in 0..input_count {
            let transaction_id = read_array_32(bytes, &mut cursor)?;
            let output_index = read_u32(bytes, &mut cursor)?;
            let script_len = read_u32(bytes, &mut cursor)? as usize;
            if script_len > limits.max_unlocking_data_bytes {
                return Err(TransactionError::UnlockingDataLimitExceeded);
            }
            let unlocking_data = read_bytes(bytes, &mut cursor, script_len)?.to_vec();
            let sequence = read_u32(bytes, &mut cursor)?;
            inputs.push(TxInput {
                previous_output: OutPoint {
                    transaction_id,
                    output_index,
                },
                unlocking_data,
                sequence,
            });
        }
        let output_count = read_u32(bytes, &mut cursor)? as usize;
        if output_count > limits.max_outputs {
            return Err(TransactionError::OutputCountLimitExceeded);
        }
        // Preserve the final four-byte lock-time field when bounding outputs.
        let remaining = bytes.len() - cursor;
        if remaining < 4 || output_count > (remaining - 4) / 12 {
            return Err(TransactionError::TruncatedEncoding);
        }
        let mut outputs = Vec::with_capacity(output_count);
        for _ in 0..output_count {
            let value = read_u64(bytes, &mut cursor)?;
            let script_len = read_u32(bytes, &mut cursor)? as usize;
            if script_len > limits.max_locking_script_bytes {
                return Err(TransactionError::LockingScriptLimitExceeded);
            }
            let locking_script = read_bytes(bytes, &mut cursor, script_len)?.to_vec();
            outputs.push(TxOutput {
                value,
                locking_script,
            });
        }
        let lock_time = read_u32(bytes, &mut cursor)?;
        if cursor != bytes.len() {
            return Err(TransactionError::TrailingEncodingBytes);
        }
        Ok(Self {
            version,
            inputs,
            outputs,
            lock_time,
        })
    }

    /// Serialize deterministically. All integers and lengths are little-endian.
    ///
    /// Layout: version, input count, inputs, output count, outputs, lock time.
    /// Counts and script lengths are u32. Hashing this byte sequence is
    /// intentionally deferred until SleepPanda's transaction hash is selected.
    pub fn serialize(&self) -> Result<Vec<u8>, TransactionError> {
        self.serialize_with_max_bytes(usize::MAX)
    }

    /// Serialize without allowing the output buffer to exceed a caller limit.
    pub fn serialize_with_max_bytes(
        &self,
        max_encoded_bytes: usize,
    ) -> Result<Vec<u8>, TransactionError> {
        let input_count =
            u32::try_from(self.inputs.len()).map_err(|_| TransactionError::TooManyInputs)?;
        let output_count =
            u32::try_from(self.outputs.len()).map_err(|_| TransactionError::TooManyOutputs)?;

        let mut bytes = Vec::new();
        append_bounded(&mut bytes, &self.version.to_le_bytes(), max_encoded_bytes)?;
        append_bounded(&mut bytes, &input_count.to_le_bytes(), max_encoded_bytes)?;

        for input in &self.inputs {
            let script_len = u32::try_from(input.unlocking_data.len())
                .map_err(|_| TransactionError::ScriptTooLarge)?;
            append_bounded(
                &mut bytes,
                &input.previous_output.transaction_id,
                max_encoded_bytes,
            )?;
            append_bounded(
                &mut bytes,
                &input.previous_output.output_index.to_le_bytes(),
                max_encoded_bytes,
            )?;
            append_bounded(&mut bytes, &script_len.to_le_bytes(), max_encoded_bytes)?;
            append_bounded(&mut bytes, &input.unlocking_data, max_encoded_bytes)?;
            append_bounded(&mut bytes, &input.sequence.to_le_bytes(), max_encoded_bytes)?;
        }

        append_bounded(&mut bytes, &output_count.to_le_bytes(), max_encoded_bytes)?;
        for output in &self.outputs {
            let script_len = u32::try_from(output.locking_script.len())
                .map_err(|_| TransactionError::ScriptTooLarge)?;
            append_bounded(&mut bytes, &output.value.to_le_bytes(), max_encoded_bytes)?;
            append_bounded(&mut bytes, &script_len.to_le_bytes(), max_encoded_bytes)?;
            append_bounded(&mut bytes, &output.locking_script, max_encoded_bytes)?;
        }

        append_bounded(&mut bytes, &self.lock_time.to_le_bytes(), max_encoded_bytes)?;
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

    fn decode_limits() -> crate::transaction_hash::TransactionEncodingLimits {
        crate::transaction_hash::TransactionEncodingLimits {
            max_encoded_bytes: 1024,
            max_inputs: 10,
            max_outputs: 10,
            max_locking_script_bytes: 100,
            max_unlocking_data_bytes: 100,
        }
    }

    #[test]
    fn bounded_transaction_serialization_accepts_exact_limit_and_rejects_one_byte_less() {
        let transaction = sample();
        let encoded = transaction.serialize().unwrap();
        assert_eq!(
            transaction.serialize_with_max_bytes(encoded.len()).unwrap(),
            encoded
        );
        assert_eq!(
            transaction.serialize_with_max_bytes(encoded.len() - 1),
            Err(TransactionError::EncodedTransactionTooLarge)
        );
    }

    #[test]
    fn canonical_transaction_decoder_round_trips_full_encoding() {
        let tx = sample();
        let encoded = tx.serialize().unwrap();
        assert_eq!(Transaction::deserialize(&encoded, decode_limits()), Ok(tx));
    }

    #[test]
    fn transaction_decoder_rejects_truncation_and_trailing_bytes() {
        let encoded = sample().serialize().unwrap();
        assert_eq!(
            Transaction::deserialize(&encoded[..encoded.len() - 1], decode_limits()),
            Err(TransactionError::TruncatedEncoding)
        );
        let mut trailing = encoded;
        trailing.push(0);
        assert_eq!(
            Transaction::deserialize(&trailing, decode_limits()),
            Err(TransactionError::TrailingEncodingBytes)
        );
    }

    #[test]
    fn transaction_decoder_rejects_impossible_input_count_before_allocation() {
        let mut encoded = 1u32.to_le_bytes().to_vec();
        encoded.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut limits = decode_limits();
        limits.max_inputs = u32::MAX as usize;
        assert_eq!(
            Transaction::deserialize(&encoded, limits),
            Err(TransactionError::TruncatedEncoding)
        );
    }

    #[test]
    fn transaction_decoder_rejects_impossible_output_count_before_allocation() {
        let mut encoded = 1u32.to_le_bytes().to_vec();
        encoded.extend_from_slice(&0u32.to_le_bytes());
        encoded.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut limits = decode_limits();
        limits.max_outputs = u32::MAX as usize;
        assert_eq!(
            Transaction::deserialize(&encoded, limits),
            Err(TransactionError::TruncatedEncoding)
        );
    }

    #[test]
    fn transaction_decoder_enforces_count_and_script_limits() {
        let encoded = sample().serialize().unwrap();
        let mut limits = decode_limits();
        limits.max_inputs = 0;
        assert_eq!(
            Transaction::deserialize(&encoded, limits),
            Err(TransactionError::InvalidEncodingLimits)
        );
        let mut limits = decode_limits();
        limits.max_unlocking_data_bytes = 1;
        assert_eq!(
            Transaction::deserialize(&encoded, limits),
            Err(TransactionError::UnlockingDataLimitExceeded)
        );
        let mut limits = decode_limits();
        limits.max_encoded_bytes = encoded.len() - 1;
        assert_eq!(
            Transaction::deserialize(&encoded, limits),
            Err(TransactionError::EncodedTransactionTooLarge)
        );
    }
}

fn read_bytes<'a>(
    bytes: &'a [u8],
    cursor: &mut usize,
    length: usize,
) -> Result<&'a [u8], TransactionError> {
    let end = cursor
        .checked_add(length)
        .ok_or(TransactionError::TruncatedEncoding)?;
    if end > bytes.len() {
        return Err(TransactionError::TruncatedEncoding);
    }
    let value = &bytes[*cursor..end];
    *cursor = end;
    Ok(value)
}
fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, TransactionError> {
    Ok(u32::from_le_bytes(
        read_bytes(bytes, cursor, 4)?
            .try_into()
            .expect("four-byte field"),
    ))
}
fn read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, TransactionError> {
    Ok(u64::from_le_bytes(
        read_bytes(bytes, cursor, 8)?
            .try_into()
            .expect("eight-byte field"),
    ))
}
fn read_array_32(bytes: &[u8], cursor: &mut usize) -> Result<[u8; 32], TransactionError> {
    Ok(read_bytes(bytes, cursor, 32)?
        .try_into()
        .expect("32-byte field"))
}

fn append_bounded(
    bytes: &mut Vec<u8>,
    field: &[u8],
    max_encoded_bytes: usize,
) -> Result<(), TransactionError> {
    let new_len = bytes
        .len()
        .checked_add(field.len())
        .ok_or(TransactionError::EncodedTransactionTooLarge)?;
    if new_len > max_encoded_bytes {
        return Err(TransactionError::EncodedTransactionTooLarge);
    }
    bytes.extend_from_slice(field);
    Ok(())
}
