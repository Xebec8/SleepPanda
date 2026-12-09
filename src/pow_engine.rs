//! A boundary between SleepPanda consensus and a proof-of-work engine.
//!
//! The trait keeps consensus validation independent of the implementation
//! language or library used by the hash engine. The native RandomX engine is
//! available as a prototype; mock engines remain useful for unit tests.

use crate::header::BlockHeader;
use crate::pow::{hash_meets_target, Hash256};

/// Calculates a proof-of-work digest for a key and canonical input blob.
pub trait PowEngine {
    /// Engine-specific error type.
    type Error;

    /// Return the consensus-defined 32-byte digest, or an explicit failure.
    ///
    /// Implementations must be deterministic across supported platforms.
    /// The key is selected from validated chain history, never miner input.
    fn hash(&self, key: &[u8], input: &[u8]) -> Result<Hash256, Self::Error>;
}

/// Result of checking a block header's proof of work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowCheck {
    /// Digest returned by the configured engine.
    pub digest: Hash256,
    /// Whether the digest is at or below the supplied target.
    pub meets_target: bool,
}

/// Hash and validate a header using its canonical serialized bytes.
///
/// This function does not decide which key or target belongs to a block.
/// The caller must derive both from validated parent-chain state and
/// separately reject a header whose target differs from the expected target.
pub fn check_header_pow<E: PowEngine>(
    engine: &E,
    key: &[u8],
    header: &BlockHeader,
    pow_limit: &Hash256,
) -> Result<PowCheck, E::Error> {
    let blob = header.serialize();
    let digest = engine.hash(key, &blob)?;
    Ok(PowCheck {
        digest,
        meets_target: hash_meets_target(&digest, &header.target, pow_limit),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    struct FixedDigest(Hash256);

    impl PowEngine for FixedDigest {
        type Error = Infallible;

        fn hash(&self, _key: &[u8], input: &[u8]) -> Result<Hash256, Self::Error> {
            assert_eq!(input.len(), crate::header::BLOCK_HEADER_SIZE);
            Ok(self.0)
        }
    }

    fn header(target: Hash256) -> BlockHeader {
        BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [2; 32],
            timestamp: 1_700_000_000,
            target,
            nonce: 42,
        }
    }

    #[test]
    fn accepts_digest_at_target() {
        let target = [0x40; 32];
        let result = check_header_pow(
            &FixedDigest(target),
            &[7; 32],
            &header(target),
            &[0xff; 32],
        )
        .unwrap();
        assert!(result.meets_target);
        assert_eq!(result.digest, target);
    }

    #[test]
    fn rejects_digest_above_target() {
        let result = check_header_pow(
            &FixedDigest([0x41; 32]),
            &[7; 32],
            &header([0x40; 32]),
            &[0xff; 32],
        )
        .unwrap();
        assert!(!result.meets_target);
    }

    #[test]
    fn rejects_target_above_network_limit() {
        let result = check_header_pow(
            &FixedDigest([0x10; 32]),
            &[7; 32],
            &header([0x80; 32]),
            &[0x7f; 32],
        )
        .unwrap();
        assert!(!result.meets_target);
    }
}
