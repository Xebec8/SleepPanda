//! Validation for the proposed v1 single-key Ed25519 UTXO spend template.
//!
//! This is an opt-in validation primitive, not yet wired into block or mempool
//! consensus. Callers must use the network's consensus-assigned network ID and
//! must not mutate chainstate unless this function and all other transaction
//! checks succeed.

use std::collections::BTreeSet;

use crate::signature::{verify_ed25519, SignatureError, ED25519_PUBLIC_KEY_LENGTH, ED25519_SIGNATURE_LENGTH};
use crate::signing::{build_signing_preimage, SigningMessageError, NETWORK_ID_LENGTH};
use crate::transaction::{OutPoint, Transaction};
use crate::utxo::UtxoSet;

/// Exact 16-byte prefix for the v1 single-key locking condition.
pub const SINGLE_KEY_LOCK_TAG: &[u8; 16] = b"SPND/Ed25519/v1\0";
/// Exact locking-condition size: tag followed by a raw Ed25519 public key.
pub const SINGLE_KEY_LOCKING_SCRIPT_LENGTH: usize = SINGLE_KEY_LOCK_TAG.len() + ED25519_PUBLIC_KEY_LENGTH;

/// Errors while validating input authorizations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpendAuthorizationError {
    EmptyInputs,
    DuplicateInput(OutPoint),
    MissingInput(OutPoint),
    UnsupportedLockingScript(OutPoint),
    InvalidUnlockingDataLength(OutPoint),
    SigningMessage(SigningMessageError),
    Signature(SignatureError),
}

impl From<SigningMessageError> for SpendAuthorizationError {
    fn from(error: SigningMessageError) -> Self {
        Self::SigningMessage(error)
    }
}

/// Verify every input against its resolved previous output without changing state.
///
/// The previous output is always loaded from UTXOs, never from the spending
/// transaction. Every previous output must use the exact v1 locking template:
/// 16-byte tag plus 32-byte public key. Each input must contain exactly one
/// 64-byte Ed25519 signature. Duplicate and missing outpoints are rejected.
///
/// This function does not check output structure, fees, transaction IDs,
/// maturity, lock time, or block context. Callers must perform those checks
/// too, and call a UTXO state transition only after all validation succeeds.
pub fn validate_input_authorizations(
    transaction: &Transaction,
    utxos: &UtxoSet,
    network_id: &[u8; NETWORK_ID_LENGTH],
) -> Result<(), SpendAuthorizationError> {
    if transaction.inputs.is_empty() {
        return Err(SpendAuthorizationError::EmptyInputs);
    }

    let mut seen = BTreeSet::new();
    for (input_index, input) in transaction.inputs.iter().enumerate() {
        let outpoint = input.previous_output;
        if !seen.insert(outpoint) {
            return Err(SpendAuthorizationError::DuplicateInput(outpoint));
        }

        let previous_output = &utxos
            .get(&outpoint)
            .ok_or(SpendAuthorizationError::MissingInput(outpoint))?
            .output;
        let locking_script = &previous_output.locking_script;
        if locking_script.len() != SINGLE_KEY_LOCKING_SCRIPT_LENGTH
            || !locking_script.starts_with(SINGLE_KEY_LOCK_TAG)
        {
            return Err(SpendAuthorizationError::UnsupportedLockingScript(outpoint));
        }

        if input.unlocking_data.len() != ED25519_SIGNATURE_LENGTH {
            return Err(SpendAuthorizationError::InvalidUnlockingDataLength(outpoint));
        }

        let public_key = &locking_script[SINGLE_KEY_LOCK_TAG.len()..];
        debug_assert_eq!(public_key.len(), ED25519_PUBLIC_KEY_LENGTH);
        let preimage =
            build_signing_preimage(transaction, input_index, previous_output, network_id)?;
        verify_ed25519(public_key, &preimage, &input.unlocking_data)
            .map_err(SpendAuthorizationError::Signature)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::{TxInput, TxOutput};
    use ed25519_dalek::{Signer, SigningKey};

    const NETWORK_ID: [u8; NETWORK_ID_LENGTH] = [0x42; NETWORK_ID_LENGTH];

    fn outpoint(byte: u8) -> OutPoint {
        OutPoint {
            transaction_id: [byte; 32],
            output_index: 0,
        }
    }

    fn locking_script(public_key: &[u8; ED25519_PUBLIC_KEY_LENGTH]) -> Vec<u8> {
        let mut script = SINGLE_KEY_LOCK_TAG.to_vec();
        script.extend_from_slice(public_key);
        script
    }

    fn setup_transaction() -> (Transaction, UtxoSet, SigningKey) {
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let public_key = signing_key.verifying_key().to_bytes();
        let previous = TxOutput {
            value: 10_000,
            locking_script: locking_script(&public_key),
        };
        let point = outpoint(0x11);
        let mut utxos = UtxoSet::new();
        utxos.insert_trusted(point, previous).unwrap();

        let transaction = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: point,
                unlocking_data: vec![0; ED25519_SIGNATURE_LENGTH],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 9_000,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        };
        (transaction, utxos, signing_key)
    }

    fn sign_transaction(
        transaction: &mut Transaction,
        utxos: &UtxoSet,
        signing_key: &SigningKey,
    ) {
        let previous = &utxos.get(&transaction.inputs[0].previous_output).unwrap().output;
        let preimage =
            build_signing_preimage(transaction, 0, previous, &NETWORK_ID).unwrap();
        transaction.inputs[0].unlocking_data = signing_key.sign(&preimage).to_bytes().to_vec();
    }

    #[test]
    fn accepts_valid_single_key_spend() {
        let (mut transaction, utxos, signing_key) = setup_transaction();
        sign_transaction(&mut transaction, &utxos, &signing_key);
        assert_eq!(
            validate_input_authorizations(&transaction, &utxos, &NETWORK_ID),
            Ok(())
        );
    }

    #[test]
    fn rejects_signature_for_another_network() {
        let (mut transaction, utxos, signing_key) = setup_transaction();
        sign_transaction(&mut transaction, &utxos, &signing_key);
        assert_eq!(
            validate_input_authorizations(&transaction, &utxos, &[0x43; NETWORK_ID_LENGTH]),
            Err(SpendAuthorizationError::Signature(SignatureError::InvalidSignature))
        );
    }

    #[test]
    fn rejects_modified_transaction_effect() {
        let (mut transaction, utxos, signing_key) = setup_transaction();
        sign_transaction(&mut transaction, &utxos, &signing_key);
        transaction.outputs[0].value -= 1;
        assert_eq!(
            validate_input_authorizations(&transaction, &utxos, &NETWORK_ID),
            Err(SpendAuthorizationError::Signature(SignatureError::InvalidSignature))
        );
    }

    #[test]
    fn rejects_wrong_unlocking_length() {
        let (mut transaction, utxos, _) = setup_transaction();
        transaction.inputs[0].unlocking_data.pop();
        assert!(matches!(
            validate_input_authorizations(&transaction, &utxos, &NETWORK_ID),
            Err(SpendAuthorizationError::InvalidUnlockingDataLength(_))
        ));
    }

    #[test]
    fn rejects_unknown_or_noncanonical_locking_script() {
        let (mut transaction, mut utxos, signing_key) = setup_transaction();
        let mut malformed = locking_script(&signing_key.verifying_key().to_bytes());
        malformed.push(0);
        utxos.insert_trusted(
            outpoint(0x22),
            TxOutput {
                value: 10_000,
                locking_script: malformed,
            },
        ).unwrap();
        transaction.inputs[0].previous_output = outpoint(0x22);
        assert!(matches!(
            validate_input_authorizations(&transaction, &utxos, &NETWORK_ID),
            Err(SpendAuthorizationError::UnsupportedLockingScript(_))
        ));
    }

    #[test]
    fn rejects_missing_and_duplicate_inputs() {
        let (mut transaction, utxos, signing_key) = setup_transaction();
        transaction.inputs[0].previous_output = outpoint(0x99);
        assert!(matches!(
            validate_input_authorizations(&transaction, &utxos, &NETWORK_ID),
            Err(SpendAuthorizationError::MissingInput(_))
        ));

        let (mut transaction, utxos, signing_key) = setup_transaction();
        transaction.inputs.push(transaction.inputs[0].clone());
        sign_transaction(&mut transaction, &utxos, &signing_key);
        assert!(matches!(
            validate_input_authorizations(&transaction, &utxos, &NETWORK_ID),
            Err(SpendAuthorizationError::DuplicateInput(_))
        ));
    }
}
