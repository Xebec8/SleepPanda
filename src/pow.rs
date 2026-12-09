//! Algorithm-independent 256-bit proof-of-work target checks.
//!
//! Hashes and targets are represented as 32-byte big-endian unsigned integers.
//! This module does not calculate a proof-of-work hash; it only validates the
//! target and compares a supplied digest against it.

/// A 256-bit value encoded as 32 big-endian bytes.
pub type Hash256 = [u8; 32];

/// Returns true when the value is exactly zero.
pub fn is_zero(value: &Hash256) -> bool {
    value.iter().all(|byte| *byte == 0)
}

/// Returns true when target is nonzero and no greater than the network limit.
pub fn is_valid_target(target: &Hash256, pow_limit: &Hash256) -> bool {
    !is_zero(target) && !is_zero(pow_limit) && target <= pow_limit
}

/// Checks digest <= target after validating target against the network limit.
///
/// Lexicographic byte ordering is numeric ordering for fixed-width,
/// big-endian unsigned integers.
pub fn hash_meets_target(
    digest: &Hash256,
    target: &Hash256,
    pow_limit: &Hash256,
) -> bool {
    is_valid_target(target, pow_limit) && digest <= target
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Hash256 = [0xff; 32];

    #[test]
    fn accepts_digest_below_target() {
        let digest = [0x10; 32];
        let target = [0x20; 32];
        assert!(hash_meets_target(&digest, &target, &LIMIT));
    }

    #[test]
    fn accepts_digest_equal_to_target() {
        let digest = [0x20; 32];
        let target = [0x20; 32];
        assert!(hash_meets_target(&digest, &target, &LIMIT));
    }

    #[test]
    fn rejects_digest_above_target() {
        let digest = [0x21; 32];
        let target = [0x20; 32];
        assert!(!hash_meets_target(&digest, &target, &LIMIT));
    }

    #[test]
    fn rejects_zero_target() {
        let zero = [0; 32];
        assert!(!is_valid_target(&zero, &LIMIT));
        assert!(!hash_meets_target(&zero, &zero, &LIMIT));
    }

    #[test]
    fn rejects_target_above_network_limit() {
        let limit = [0x7f; 32];
        let target = [0x80; 32];
        assert!(!is_valid_target(&target, &limit));
    }

    #[test]
    fn compares_big_endian_values_from_most_significant_byte() {
        let mut lower = [0; 32];
        let mut higher = [0; 32];
        lower[0] = 1;
        higher[0] = 2;
        assert!(hash_meets_target(&lower, &higher, &LIMIT));
        assert!(!hash_meets_target(&higher, &lower, &LIMIT));
    }
}
