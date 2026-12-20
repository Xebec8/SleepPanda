//! Deterministic Ed25519 transaction signing-message construction.
//!
//! This implements the currently approved proposal, but does not by itself
//! validate UTXO existence, spendability, scripts, or transaction consensus.
//! Callers must supply the previous output resolved from trusted chainstate.

use crate::transaction::{Transaction, TxOutput};

/// Domain separator for SleepPanda transaction signatures, including NUL.
pub const TRANSACTION_SIGNATURE_DOMAIN: &[u8] = b"SleepPanda/TxSig/v1\0";
/// Sighash mode committing to every input and every output.
pub const SIGHASH_ALL: u8 = 0x01;
/// Network identifier length in bytes.
pub const NETWORK_ID_LENGTH: usize = 16;

/// Errors while constructing a signing preimage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigningMessageError {
    InputIndexOutOfRange,
    TooManyInputs,
    TooManyOutputs,
    ScriptTooLarge,
}

/// Construct the exact signing preimage for one transaction input.
///
/// The 16-byte network identifier must be a stable, protocol-assigned value.
/// `previous_output` must be looked up from validated chainstate using the
/// outpoint at `input_index`; it must not be trusted from transaction data.
///
/// Encoding follows `docs/signing-message-proposal.md`: domain tag, network
/// identifier, transaction version, all outpoints and sequences, all outputs,
/// lock time, input index, referenced previous output value/script, and the
/// ALL sighash byte. All integers and lengths are little-endian. Unlocking
/// data is deliberately excluded. No hashing is performed here.
pub fn build_signing_preimage(
    transaction: &Transaction,
    input_index: usize,
    previous_output: &TxOutput,
    network_id: &[u8; NETWORK_ID_LENGTH],
) -> Result<Vec<u8>, SigningMessageError> {
    if input_index >= transaction.inputs.len() {
        return Err(SigningMessageError::InputIndexOutOfRange);
    }

    let input_count =
        u32::try_from(transaction.inputs.len()).map_err(|_| SigningMessageError::TooManyInputs)?;
    let output_count = u32::try_from(transaction.outputs.len())
        .map_err(|_| SigningMessageError::TooManyOutputs)?;
    let previous_script_len = u32::try_from(previous_output.locking_script.len())
        .map_err(|_| SigningMessageError::ScriptTooLarge)?;

    let mut bytes = Vec::new();
    bytes.extend_from_slice(TRANSACTION_SIGNATURE_DOMAIN);
    bytes.extend_from_slice(network_id);
    bytes.extend_from_slice(&transaction.version.to_le_bytes());
    bytes.extend_from_slice(&input_count.to_le_bytes());

    for input in &transaction.inputs {
        bytes.extend_from_slice(&input.previous_output.transaction_id);
        bytes.extend_from_slice(&input.previous_output.output_index.to_le_bytes());
        bytes.extend_from_slice(&input.sequence.to_le_bytes());
    }

    bytes.extend_from_slice(&output_count.to_le_bytes());
    for output in &transaction.outputs {
        let script_len = u32::try_from(output.locking_script.len())
            .map_err(|_| SigningMessageError::ScriptTooLarge)?;
        bytes.extend_from_slice(&output.value.to_le_bytes());
        bytes.extend_from_slice(&script_len.to_le_bytes());
        bytes.extend_from_slice(&output.locking_script);
    }

    bytes.extend_from_slice(&transaction.lock_time.to_le_bytes());
    let input_index =
        u32::try_from(input_index).map_err(|_| SigningMessageError::InputIndexOutOfRange)?;
    bytes.extend_from_slice(&input_index.to_le_bytes());
    bytes.extend_from_slice(&previous_output.value.to_le_bytes());
    bytes.extend_from_slice(&previous_script_len.to_le_bytes());
    bytes.extend_from_slice(&previous_output.locking_script);
    bytes.push(SIGHASH_ALL);

    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::{OutPoint, TxInput};

    fn sample_transaction(unlocking_data: Vec<u8>) -> Transaction {
        Transaction {
            version: 2,
            inputs: vec![
                TxInput {
                    previous_output: OutPoint {
                        transaction_id: [0x11; 32],
                        output_index: 3,
                    },
                    unlocking_data,
                    sequence: 0xffff_fffe,
                },
                TxInput {
                    previous_output: OutPoint {
                        transaction_id: [0x22; 32],
                        output_index: 7,
                    },
                    unlocking_data: vec![0xcc],
                    sequence: 0xffff_fffd,
                },
            ],
            outputs: vec![
                TxOutput {
                    value: 1000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 2000,
                    locking_script: vec![0x52, 0x53],
                },
            ],
            lock_time: 42,
        }
    }

    fn previous_output() -> TxOutput {
        TxOutput {
            value: 5000,
            locking_script: vec![0xa1, 0xa2, 0xa3],
        }
    }

    #[test]
    fn emits_expected_prefix_and_field_encoding() {
        let tx = sample_transaction(vec![0xde, 0xad]);
        let network = [0x99; NETWORK_ID_LENGTH];
        let bytes = build_signing_preimage(&tx, 1, &previous_output(), &network).unwrap();

        assert!(bytes.starts_with(TRANSACTION_SIGNATURE_DOMAIN));
        let mut cursor = TRANSACTION_SIGNATURE_DOMAIN.len();
        assert_eq!(&bytes[cursor..cursor + NETWORK_ID_LENGTH], &network);
        cursor += NETWORK_ID_LENGTH;
        assert_eq!(&bytes[cursor..cursor + 4], &2u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 4], &2u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 32], &[0x11; 32]);
        cursor += 32;
        assert_eq!(&bytes[cursor..cursor + 4], &3u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 4], &0xffff_fffeu32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 32], &[0x22; 32]);
        cursor += 32;
        assert_eq!(&bytes[cursor..cursor + 4], &7u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 4], &0xffff_fffd_u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 4], &2u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 8], &1000u64.to_le_bytes());
        cursor += 8;
        assert_eq!(&bytes[cursor..cursor + 4], &1u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor], &0x51);
        cursor += 1;
        assert_eq!(&bytes[cursor..cursor + 8], &2000u64.to_le_bytes());
        cursor += 8;
        assert_eq!(&bytes[cursor..cursor + 4], &2u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 2], &[0x52, 0x53]);
        cursor += 2;
        assert_eq!(&bytes[cursor..cursor + 4], &42u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 4], &1u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 8], &5000u64.to_le_bytes());
        cursor += 8;
        assert_eq!(&bytes[cursor..cursor + 4], &3u32.to_le_bytes());
        cursor += 4;
        assert_eq!(&bytes[cursor..cursor + 3], &[0xa1, 0xa2, 0xa3]);
        cursor += 3;
        assert_eq!(bytes[cursor], SIGHASH_ALL);
        cursor += 1;
        assert_eq!(cursor, bytes.len());
    }

    #[test]
    fn published_ed25519_signing_known_answer_vector_matches() {
        use ed25519_dalek::{Signer, SigningKey};

        let transaction = sample_transaction(vec![0xde, 0xad]);
        let previous = previous_output();
        let network = [0x99; NETWORK_ID_LENGTH];
        let preimage = build_signing_preimage(&transaction, 1, &previous, &network).unwrap();
        let seed = [
            0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec,
            0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03,
            0x1c, 0xae, 0x7f, 0x60,
        ];
        let signing_key = SigningKey::from_bytes(&seed);
        let signature = signing_key.sign(&preimage);
        let public_key = signing_key.verifying_key().to_bytes();

        fn hex(bytes: &[u8]) -> String {
            bytes.iter().map(|byte| format!("{byte:02x}")).collect()
        }

        assert_eq!(hex(&preimage), "536c65657050616e64612f54785369672f763100999999999999999999999999999999990200000002000000111111111111111111111111111111111111111111111111111111111111111103000000feffffff222222222222222222222222222222222222222222222222222222222222222207000000fdffffff02000000e8030000000000000100000051d0070000000000000200000052532a00000001000000881300000000000003000000a1a2a301");
        assert_eq!(
            hex(&public_key),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert_eq!(hex(&signature.to_bytes()), "927282640f37d5867d574a78b590dec8f1a51e8daaced55b188a14e9d331a0936d7754d3d26931d8ecf8cfb59ffeef12250301cf52d0438d4edabe9101701106");
    }

    #[test]
    fn unlocking_data_does_not_change_signing_preimage() {
        let network = [0x01; NETWORK_ID_LENGTH];
        let previous = previous_output();
        let first = build_signing_preimage(&sample_transaction(vec![0xaa]), 0, &previous, &network)
            .unwrap();
        let second = build_signing_preimage(
            &sample_transaction(vec![0xbb, 0xcc, 0xdd]),
            0,
            &previous,
            &network,
        )
        .unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn network_and_previous_output_context_are_committed() {
        let tx = sample_transaction(vec![]);
        let previous = previous_output();
        let base = build_signing_preimage(&tx, 0, &previous, &[0x01; NETWORK_ID_LENGTH]).unwrap();
        let other_network =
            build_signing_preimage(&tx, 0, &previous, &[0x02; NETWORK_ID_LENGTH]).unwrap();
        let other_value = build_signing_preimage(
            &tx,
            0,
            &TxOutput {
                value: previous.value + 1,
                ..previous.clone()
            },
            &[0x01; NETWORK_ID_LENGTH],
        )
        .unwrap();
        let other_script = build_signing_preimage(
            &tx,
            0,
            &TxOutput {
                locking_script: vec![0xff],
                ..previous
            },
            &[0x01; NETWORK_ID_LENGTH],
        )
        .unwrap();
        assert_ne!(base, other_network);
        assert_ne!(base, other_value);
        assert_ne!(base, other_script);
    }

    #[test]
    fn rejects_input_index_out_of_range() {
        assert_eq!(
            build_signing_preimage(
                &sample_transaction(vec![]),
                2,
                &previous_output(),
                &[0; NETWORK_ID_LENGTH]
            ),
            Err(SigningMessageError::InputIndexOutOfRange)
        );
    }

    #[test]
    fn commits_to_transaction_effect_fields() {
        let base_tx = sample_transaction(vec![]);
        let previous = previous_output();
        let network = [0x77; NETWORK_ID_LENGTH];
        let base = build_signing_preimage(&base_tx, 0, &previous, &network).unwrap();

        let mut changed = base_tx.clone();
        changed.outputs[0].value += 1;
        assert_ne!(
            base,
            build_signing_preimage(&changed, 0, &previous, &network).unwrap()
        );

        let mut changed = base_tx.clone();
        changed.inputs[0].sequence -= 1;
        assert_ne!(
            base,
            build_signing_preimage(&changed, 0, &previous, &network).unwrap()
        );

        let mut changed = base_tx;
        changed.lock_time += 1;
        assert_ne!(
            base,
            build_signing_preimage(&changed, 0, &previous, &network).unwrap()
        );
    }
}
