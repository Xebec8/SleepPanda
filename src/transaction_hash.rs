//! Canonical transaction identifiers and public-key hashes for the approved v1 suite.
//!
//! These functions are deterministic primitives, not a complete transaction
//! consensus validator. Callers must supply protocol-approved encoding limits
//! and perform all contextual transaction checks separately.

use sha2::{Digest, Sha256};

use crate::signature::ED25519_PUBLIC_KEY_LENGTH;
use crate::transaction::{Transaction, TransactionError};

pub const TXID_DOMAIN: &[u8] = b"SleepPanda/TxId/v1\0";
pub const AUTHID_DOMAIN: &[u8] = b"SleepPanda/AuthId/v1\0";
pub const PUBLIC_KEY_HASH_DOMAIN: &[u8] = b"SleepPanda/PubKeyHash/v1\0";

/// Resource limits supplied by the caller's network policy.
/// These are deliberately not hard-coded consensus parameters yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransactionEncodingLimits {
    pub max_encoded_bytes: usize,
    pub max_inputs: usize,
    pub max_outputs: usize,
    pub max_locking_script_bytes: usize,
    pub max_unlocking_data_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionHashError {
    TooManyInputs,
    TooManyOutputs,
    ScriptTooLarge,
    UnlockingDataTooLarge,
    EncodedTransactionTooLarge,
    InvalidPublicKeyLength,
    Serialization(TransactionError),
}

impl From<TransactionError> for TransactionHashError {
    fn from(error: TransactionError) -> Self {
        Self::Serialization(error)
    }
}

fn append(bytes: &mut Vec<u8>, field: &[u8], max_size: usize) -> Result<(), TransactionHashError> {
    let new_len = bytes
        .len()
        .checked_add(field.len())
        .ok_or(TransactionHashError::EncodedTransactionTooLarge)?;
    if new_len > max_size {
        return Err(TransactionHashError::EncodedTransactionTooLarge);
    }
    bytes.extend_from_slice(field);
    Ok(())
}

fn canonical_transaction(
    transaction: &Transaction,
    limits: TransactionEncodingLimits,
    include_unlocking_data: bool,
) -> Result<Vec<u8>, TransactionHashError> {
    if transaction.inputs.len() > limits.max_inputs {
        return Err(TransactionHashError::TooManyInputs);
    }
    if transaction.outputs.len() > limits.max_outputs {
        return Err(TransactionHashError::TooManyOutputs);
    }

    let input_count =
        u32::try_from(transaction.inputs.len()).map_err(|_| TransactionHashError::TooManyInputs)?;
    let output_count = u32::try_from(transaction.outputs.len())
        .map_err(|_| TransactionHashError::TooManyOutputs)?;

    let mut bytes = Vec::new();
    append(
        &mut bytes,
        &transaction.version.to_le_bytes(),
        limits.max_encoded_bytes,
    )?;
    append(
        &mut bytes,
        &input_count.to_le_bytes(),
        limits.max_encoded_bytes,
    )?;

    for input in &transaction.inputs {
        if include_unlocking_data && input.unlocking_data.len() > limits.max_unlocking_data_bytes {
            return Err(TransactionHashError::UnlockingDataTooLarge);
        }
        append(
            &mut bytes,
            &input.previous_output.transaction_id,
            limits.max_encoded_bytes,
        )?;
        append(
            &mut bytes,
            &input.previous_output.output_index.to_le_bytes(),
            limits.max_encoded_bytes,
        )?;
        if include_unlocking_data {
            let len = u32::try_from(input.unlocking_data.len())
                .map_err(|_| TransactionHashError::UnlockingDataTooLarge)?;
            append(&mut bytes, &len.to_le_bytes(), limits.max_encoded_bytes)?;
            append(&mut bytes, &input.unlocking_data, limits.max_encoded_bytes)?;
        }
        append(
            &mut bytes,
            &input.sequence.to_le_bytes(),
            limits.max_encoded_bytes,
        )?;
    }

    append(
        &mut bytes,
        &output_count.to_le_bytes(),
        limits.max_encoded_bytes,
    )?;
    for output in &transaction.outputs {
        if output.locking_script.len() > limits.max_locking_script_bytes {
            return Err(TransactionHashError::ScriptTooLarge);
        }
        let len = u32::try_from(output.locking_script.len())
            .map_err(|_| TransactionHashError::ScriptTooLarge)?;
        append(
            &mut bytes,
            &output.value.to_le_bytes(),
            limits.max_encoded_bytes,
        )?;
        append(&mut bytes, &len.to_le_bytes(), limits.max_encoded_bytes)?;
        append(&mut bytes, &output.locking_script, limits.max_encoded_bytes)?;
    }

    append(
        &mut bytes,
        &transaction.lock_time.to_le_bytes(),
        limits.max_encoded_bytes,
    )?;
    Ok(bytes)
}

/// Canonical unsigned encoding: unlocking-data lengths and bytes are omitted.
pub fn serialize_unsigned_transaction(
    transaction: &Transaction,
    limits: TransactionEncodingLimits,
) -> Result<Vec<u8>, TransactionHashError> {
    canonical_transaction(transaction, limits, false)
}

/// Canonical full encoding, including each input's unlocking data.
pub fn serialize_full_transaction(
    transaction: &Transaction,
    limits: TransactionEncodingLimits,
) -> Result<Vec<u8>, TransactionHashError> {
    canonical_transaction(transaction, limits, true)
}

fn tagged_sha256(domain: &[u8], payload: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(payload);
    hasher.finalize().into()
}

pub fn transaction_id(
    transaction: &Transaction,
    limits: TransactionEncodingLimits,
) -> Result<[u8; 32], TransactionHashError> {
    let encoded = serialize_unsigned_transaction(transaction, limits)?;
    Ok(tagged_sha256(TXID_DOMAIN, &encoded))
}

pub fn authentication_id(
    transaction: &Transaction,
    limits: TransactionEncodingLimits,
) -> Result<[u8; 32], TransactionHashError> {
    let encoded = serialize_full_transaction(transaction, limits)?;
    Ok(tagged_sha256(AUTHID_DOMAIN, &encoded))
}

pub fn public_key_hash(public_key: &[u8]) -> Result<[u8; 32], TransactionHashError> {
    if public_key.len() != ED25519_PUBLIC_KEY_LENGTH {
        return Err(TransactionHashError::InvalidPublicKeyLength);
    }
    Ok(tagged_sha256(PUBLIC_KEY_HASH_DOMAIN, public_key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::{OutPoint, TxInput, TxOutput};

    const LIMITS: TransactionEncodingLimits = TransactionEncodingLimits {
        max_encoded_bytes: 1_000,
        max_inputs: 10,
        max_outputs: 10,
        max_locking_script_bytes: 100,
        max_unlocking_data_bytes: 100,
    };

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

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn canonical_unsigned_encoding_excludes_unlocking_data() {
        let mut tx = sample();
        let expected = serialize_unsigned_transaction(&tx, LIMITS).unwrap();
        tx.inputs[0].unlocking_data = vec![0x01, 0x02, 0x03, 0x04];
        assert_eq!(
            serialize_unsigned_transaction(&tx, LIMITS).unwrap(),
            expected
        );
        assert_eq!(expected.len(), 88 - TXID_DOMAIN.len());
    }

    #[test]
    fn canonical_full_encoding_includes_unlocking_data() {
        let tx = sample();
        let full = serialize_full_transaction(&tx, LIMITS).unwrap();
        assert_eq!(&full[44..48], &2u32.to_le_bytes());
        assert_eq!(&full[48..50], &[0xaa, 0xbb]);
        assert_eq!(full.len(), tx.serialize().unwrap().len());
        assert_eq!(full, tx.serialize().unwrap());
    }

    #[test]
    fn independent_sha256_known_answer_vectors_match() {
        let tx = sample();
        assert_eq!(
            hex(&transaction_id(&tx, LIMITS).unwrap()),
            "72bc1361bdc4d836e2ccf3bd04ce36d02f0149ef232af2502195e1a4dc0aab9a"
        );
        assert_eq!(
            hex(&authentication_id(&tx, LIMITS).unwrap()),
            "8ee13512623f542c8370bbed5ca80875e46ba5217e9ddee7a866c854c46243e5"
        );
        assert_eq!(
            hex(&public_key_hash(&[0x42; 32]).unwrap()),
            "645332a7292e5072bbf6a3a06a6ab9ad91c841f63b24c527de3c28550502cd4f"
        );
    }

    #[test]
    fn approved_genesis_coinbase_serialization_and_txid_match_profile_vector() {
        let genesis = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: OutPoint {
                    transaction_id: [0; 32],
                    output_index: u32::MAX,
                },
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 0,
                locking_script: vec![0x6a],
            }],
            lock_time: 0,
        };
        let expected = "01000000010000000000000000000000000000000000000000000000000000000000000000000000ffffffff00000000ffffffff010000000000000000000000010000006a00000000";
        assert_eq!(
            hex(&serialize_full_transaction(&genesis, LIMITS).unwrap()),
            expected
        );
        assert_eq!(
            hex(&transaction_id(&genesis, LIMITS).unwrap()),
            "8250667ee4386f8fdab1c4aeb2042bcae03a76834c5fc51d858b6a812a5aed3e"
        );
    }

    #[test]
    fn changing_unlocking_data_changes_authid_but_not_txid() {
        let mut tx = sample();
        let original_txid = transaction_id(&tx, LIMITS).unwrap();
        let original_authid = authentication_id(&tx, LIMITS).unwrap();
        tx.inputs[0].unlocking_data[0] ^= 0xff;
        assert_eq!(transaction_id(&tx, LIMITS).unwrap(), original_txid);
        assert_ne!(authentication_id(&tx, LIMITS).unwrap(), original_authid);
    }

    #[test]
    fn enforces_each_caller_supplied_encoding_limit() {
        let tx = sample();
        let mut limits = LIMITS;
        limits.max_encoded_bytes = 10;
        assert_eq!(
            serialize_unsigned_transaction(&tx, limits),
            Err(TransactionHashError::EncodedTransactionTooLarge)
        );
        let mut limits = LIMITS;
        limits.max_inputs = 0;
        assert_eq!(
            serialize_unsigned_transaction(&tx, limits),
            Err(TransactionHashError::TooManyInputs)
        );
        let mut limits = LIMITS;
        limits.max_unlocking_data_bytes = 1;
        assert_eq!(
            serialize_full_transaction(&tx, limits),
            Err(TransactionHashError::UnlockingDataTooLarge)
        );
        let mut limits = LIMITS;
        limits.max_locking_script_bytes = 0;
        assert_eq!(
            serialize_unsigned_transaction(&tx, limits),
            Err(TransactionHashError::ScriptTooLarge)
        );
    }

    #[test]
    fn public_key_hash_rejects_non_32_byte_keys() {
        assert_eq!(
            public_key_hash(&[0x42; 31]),
            Err(TransactionHashError::InvalidPublicKeyLength)
        );
    }
}
