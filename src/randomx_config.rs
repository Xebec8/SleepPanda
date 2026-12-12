//! Consensus-facing configuration for evaluating RandomX v2.
//!
//! These constants pin the current *candidate* implementation and input
//! contract. The native RandomX library is linked by the build script, but
//! this candidate profile is not yet a frozen network-consensus parameter set.
//! Changing the profile after launch would require a consensus upgrade.

use crate::pow::Hash256;

/// Upstream RandomX candidate release.
pub const RANDOMX_CANDIDATE_VERSION: &str = "v2.0.1";
/// Exact upstream source commit for the candidate release.
pub const RANDOMX_CANDIDATE_COMMIT: &str = "aaafe71322df6602c21a5c72937ac284724ae561";
/// RandomX accepts keys of at most 60 bytes.
pub const RANDOMX_MAX_KEY_BYTES: usize = 60;
/// SleepPanda key material is the 32-byte hash of the scheduled key block.
pub const SLEEPPANDA_RANDOMX_KEY_BYTES: usize = 32;
/// SleepPanda hashes the canonical serialized block header.
pub const SLEEPPANDA_RANDOMX_INPUT_BYTES: usize = 116;

/// A fixed-width RandomX key derived from a validated key-block hash.
///
/// Construction from arbitrary miner-provided key bytes is intentionally not
/// exposed. The caller must obtain this hash from the candidate's ancestor
/// chain using `randomx_schedule::key_block_height`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RandomXKey(Hash256);

impl RandomXKey {
    /// Wrap the hash of the already-validated key block.
    pub const fn from_key_block_hash(hash: Hash256) -> Self {
        Self(hash)
    }

    /// Return the exact 32 key bytes passed to RandomX.
    pub const fn as_bytes(&self) -> &Hash256 {
        &self.0
    }
}

impl AsRef<[u8]> for RandomXKey {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_revision_is_pinned_to_full_commit() {
        assert_eq!(RANDOMX_CANDIDATE_VERSION, "v2.0.1");
        assert_eq!(RANDOMX_CANDIDATE_COMMIT.len(), 40);
    }

    #[test]
    fn key_is_exactly_a_block_hash() {
        let hash = [0x5a; 32];
        let key = RandomXKey::from_key_block_hash(hash);
        assert_eq!(key.as_bytes(), &hash);
        assert_eq!(key.as_ref().len(), SLEEPPANDA_RANDOMX_KEY_BYTES);
        assert!(key.as_ref().len() <= RANDOMX_MAX_KEY_BYTES);
    }

    #[test]
    fn header_input_size_matches_canonical_header() {
        assert_eq!(
            SLEEPPANDA_RANDOMX_INPUT_BYTES,
            crate::header::BLOCK_HEADER_SIZE
        );
    }
}
