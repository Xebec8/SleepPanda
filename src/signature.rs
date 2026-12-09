//! Ed25519 verification primitive for SleepPanda transaction authentication.
//!
//! This module verifies raw messages only. It deliberately does not define
//! transaction IDs, key hashes, address encodings, or signature preimages.
//! Those are consensus decisions and must be specified separately.

use ed25519_dalek::{Signature, VerifyingKey};

/// Fixed sizes for the Ed25519 wire representation.
pub const ED25519_PUBLIC_KEY_LENGTH: usize = 32;
pub const ED25519_SIGNATURE_LENGTH: usize = 64;

/// Failure reasons returned by the strict Ed25519 verifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureError {
    InvalidPublicKeyLength,
    InvalidSignatureLength,
    InvalidPublicKey,
    InvalidSignature,
}

/// Verify an Ed25519 signature over the exact message bytes supplied.
///
/// Uses strict verification, including rejection of non-canonical signatures
/// and weak public keys. Callers must construct a domain-separated,
/// unambiguous signing message according to the finalized protocol. This
/// function performs no implicit hashing or message serialization.
pub fn verify_ed25519(
    public_key_bytes: &[u8],
    message: &[u8],
    signature_bytes: &[u8],
) -> Result<(), SignatureError> {
    let public_key_array: &[u8; ED25519_PUBLIC_KEY_LENGTH] = public_key_bytes
        .try_into()
        .map_err(|_| SignatureError::InvalidPublicKeyLength)?;
    let signature_array: &[u8; ED25519_SIGNATURE_LENGTH] = signature_bytes
        .try_into()
        .map_err(|_| SignatureError::InvalidSignatureLength)?;

    let public_key =
        VerifyingKey::from_bytes(public_key_array).map_err(|_| SignatureError::InvalidPublicKey)?;
    let signature = Signature::from_bytes(signature_array);

    public_key
        .verify_strict(message, &signature)
        .map_err(|_| SignatureError::InvalidSignature)
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 8032, section 7.1, test vector 1 (empty message).
    const PUBLIC_KEY: [u8; 32] = [
        0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7,
        0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07, 0x3a,
        0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25,
        0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07, 0x51, 0x1a,
    ];
    const SIGNATURE: [u8; 64] = [
        0xe5, 0x56, 0x43, 0x00, 0xc3, 0x60, 0xac, 0x72,
        0x90, 0x86, 0xe2, 0xcc, 0x80, 0x6e, 0x82, 0x8a,
        0x84, 0x87, 0x7f, 0x1e, 0xb8, 0xe5, 0xd9, 0x74,
        0xd8, 0x73, 0xe0, 0x65, 0x22, 0x49, 0x01, 0x55,
        0x5f, 0xb8, 0x82, 0x15, 0x90, 0xa3, 0x3b, 0xac,
        0xc6, 0x1e, 0x39, 0x70, 0x1c, 0xf9, 0xb4, 0x6b,
        0xd2, 0x5b, 0xf5, 0xf0, 0x59, 0x5b, 0xbe, 0x24,
        0x65, 0x51, 0x41, 0x43, 0x8e, 0x7a, 0x10, 0x0b,
    ];

    #[test]
    fn verifies_rfc8032_known_answer_vector() {
        assert_eq!(verify_ed25519(&PUBLIC_KEY, b"", &SIGNATURE), Ok(()));
    }

    #[test]
    fn rejects_modified_message() {
        assert_eq!(
            verify_ed25519(&PUBLIC_KEY, b"not empty", &SIGNATURE),
            Err(SignatureError::InvalidSignature)
        );
    }

    #[test]
    fn rejects_wrong_key_and_malformed_lengths() {
        assert_eq!(
            verify_ed25519(&[0xff; 32], b"", &SIGNATURE),
            Err(SignatureError::InvalidPublicKey)
        );
        assert_eq!(
            verify_ed25519(&PUBLIC_KEY[..31], b"", &SIGNATURE),
            Err(SignatureError::InvalidPublicKeyLength)
        );
        assert_eq!(
            verify_ed25519(&PUBLIC_KEY, b"", &SIGNATURE[..63]),
            Err(SignatureError::InvalidSignatureLength)
        );
    }
}
