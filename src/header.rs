//! Canonical serialization for the SleepPanda v1 block header.
//!
//! This implements the 116-byte encoding specified in docs/consensus-v1-spec.md.
//! It does not calculate a block hash or validate consensus fields such as
//! the expected difficulty target, timestamp, or proof of work.

use crate::pow::{is_zero, Hash256};

/// Serialized size of the v1 block header.
pub const BLOCK_HEADER_SIZE: usize = 116;

/// Version-1 block header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockHeader {
    /// Header format version, little-endian in serialized form.
    pub version: u32,
    /// Parent block identifier, stored as raw digest bytes.
    pub previous_block_hash: Hash256,
    /// Merkle root of the block's transactions, stored as raw digest bytes.
    pub transaction_merkle_root: Hash256,
    /// Unix timestamp in seconds.
    pub timestamp: u64,
    /// Unsigned 256-bit target in big-endian byte order.
    pub target: Hash256,
    /// Mining nonce.
    pub nonce: u64,
}

/// Errors returned when decoding a serialized block header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderDecodeError {
    /// Input did not contain exactly BLOCK_HEADER_SIZE bytes.
    InvalidLength,
}

/// Errors returned when validating a header's encoded target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderTargetError {
    ZeroNetworkPowLimit,
    ZeroTarget,
    TargetAboveNetworkPowLimit,
    UnexpectedTarget,
}

impl BlockHeader {
    /// Validate the header's big-endian target against the configured network
    /// proof-of-work limit. This checks target encoding and range only; it does
    /// not establish that this is the expected target for the candidate height.
    pub fn validate_target(&self, pow_limit: &Hash256) -> Result<(), HeaderTargetError> {
        if is_zero(pow_limit) {
            return Err(HeaderTargetError::ZeroNetworkPowLimit);
        }
        if is_zero(&self.target) {
            return Err(HeaderTargetError::ZeroTarget);
        }
        if self.target > *pow_limit {
            return Err(HeaderTargetError::TargetAboveNetworkPowLimit);
        }
        Ok(())
    }

    /// Validate the encoded target against the independently calculated
    /// consensus target for this candidate. The expected target must be
    /// derived from validated parent-chain history by the caller.
    pub fn validate_expected_target(
        &self,
        expected_target: &Hash256,
        pow_limit: &Hash256,
    ) -> Result<(), HeaderTargetError> {
        self.validate_target(pow_limit)?;
        if !crate::pow::is_valid_target(expected_target, pow_limit) {
            return Err(if is_zero(expected_target) {
                HeaderTargetError::ZeroTarget
            } else {
                HeaderTargetError::TargetAboveNetworkPowLimit
            });
        }
        if self.target != *expected_target {
            return Err(HeaderTargetError::UnexpectedTarget);
        }
        Ok(())
    }

    /// Serialize this header into the canonical 116-byte representation.
    pub fn serialize(&self) -> [u8; BLOCK_HEADER_SIZE] {
        let mut bytes = [0u8; BLOCK_HEADER_SIZE];

        bytes[0..4].copy_from_slice(&self.version.to_le_bytes());
        bytes[4..36].copy_from_slice(&self.previous_block_hash);
        bytes[36..68].copy_from_slice(&self.transaction_merkle_root);
        bytes[68..76].copy_from_slice(&self.timestamp.to_le_bytes());
        bytes[76..108].copy_from_slice(&self.target);
        bytes[108..116].copy_from_slice(&self.nonce.to_le_bytes());

        bytes
    }

    /// Decode exactly one canonical 116-byte header.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, HeaderDecodeError> {
        if bytes.len() != BLOCK_HEADER_SIZE {
            return Err(HeaderDecodeError::InvalidLength);
        }

        let mut previous_block_hash = [0u8; 32];
        previous_block_hash.copy_from_slice(&bytes[4..36]);

        let mut transaction_merkle_root = [0u8; 32];
        transaction_merkle_root.copy_from_slice(&bytes[36..68]);

        let mut target = [0u8; 32];
        target.copy_from_slice(&bytes[76..108]);

        Ok(Self {
            version: u32::from_le_bytes(bytes[0..4].try_into().expect("fixed header slice")),
            previous_block_hash,
            transaction_merkle_root,
            timestamp: u64::from_le_bytes(bytes[68..76].try_into().expect("fixed header slice")),
            target,
            nonce: u64::from_le_bytes(bytes[108..116].try_into().expect("fixed header slice")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_header() -> BlockHeader {
        BlockHeader {
            version: 0x1234_5678,
            previous_block_hash: [0x11; 32],
            transaction_merkle_root: [0x22; 32],
            timestamp: 0x0102_0304_0506_0708,
            target: [0x33; 32],
            nonce: 0x1112_1314_1516_1718,
        }
    }

    #[test]
    fn validates_header_target_against_network_limit() {
        let header = sample_header();
        assert_eq!(header.validate_target(&[0x44; 32]), Ok(()));
        assert_eq!(
            header.validate_target(&[0x22; 32]),
            Err(HeaderTargetError::TargetAboveNetworkPowLimit)
        );
    }

    #[test]
    fn rejects_miner_selected_target_different_from_expected_target() {
        let header = sample_header();
        assert_eq!(
            header.validate_expected_target(&[0x33; 32], &[0x44; 32]),
            Ok(())
        );
        assert_eq!(
            header.validate_expected_target(&[0x34; 32], &[0x44; 32]),
            Err(HeaderTargetError::UnexpectedTarget)
        );
    }

    #[test]
    fn rejects_zero_header_target_and_zero_network_limit() {
        let mut header = sample_header();
        header.target = [0; 32];
        assert_eq!(
            header.validate_target(&[0xff; 32]),
            Err(HeaderTargetError::ZeroTarget)
        );
        header.target = [1; 32];
        assert_eq!(
            header.validate_target(&[0; 32]),
            Err(HeaderTargetError::ZeroNetworkPowLimit)
        );
    }

    #[test]
    fn serialized_header_is_exactly_116_bytes() {
        assert_eq!(sample_header().serialize().len(), BLOCK_HEADER_SIZE);
    }

    #[test]
    fn serialization_matches_independent_116_byte_known_answer_vector() {
        // Vector generated independently from the field table in
        // docs/consensus-v1-spec.md, using the sample values above.
        let expected_hex = concat!(
            "78563412",
            "1111111111111111111111111111111111111111111111111111111111111111",
            "2222222222222222222222222222222222222222222222222222222222222222",
            "0807060504030201",
            "3333333333333333333333333333333333333333333333333333333333333333",
            "1817161514131211"
        );
        let expected: Vec<u8> = expected_hex
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| {
                let byte = std::str::from_utf8(pair).unwrap();
                u8::from_str_radix(byte, 16).unwrap()
            })
            .collect();

        assert_eq!(expected.len(), BLOCK_HEADER_SIZE);
        assert_eq!(sample_header().serialize().as_slice(), expected.as_slice());
        assert_eq!(BlockHeader::deserialize(&expected), Ok(sample_header()));
    }

    #[test]
    fn serialization_uses_the_specified_field_offsets() {
        let bytes = sample_header().serialize();

        assert_eq!(&bytes[0..4], &[0x78, 0x56, 0x34, 0x12]);
        assert_eq!(&bytes[4..36], &[0x11; 32]);
        assert_eq!(&bytes[36..68], &[0x22; 32]);
        assert_eq!(
            &bytes[68..76],
            &[0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]
        );
        assert_eq!(&bytes[76..108], &[0x33; 32]);
        assert_eq!(
            &bytes[108..116],
            &[0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11]
        );
    }

    #[test]
    fn serialization_round_trips() {
        let header = sample_header();
        let encoded = header.serialize();
        assert_eq!(BlockHeader::deserialize(&encoded), Ok(header));
    }

    #[test]
    fn rejects_truncated_header() {
        let bytes = [0u8; BLOCK_HEADER_SIZE - 1];
        assert_eq!(
            BlockHeader::deserialize(&bytes),
            Err(HeaderDecodeError::InvalidLength)
        );
    }

    #[test]
    fn rejects_oversized_header() {
        let bytes = [0u8; BLOCK_HEADER_SIZE + 1];
        assert_eq!(
            BlockHeader::deserialize(&bytes),
            Err(HeaderDecodeError::InvalidLength)
        );
    }
}
