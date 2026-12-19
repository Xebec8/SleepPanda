//! Approved v1 RandomX key-block selection schedule for SleepPanda.
//!
//! This module only selects the ancestor block whose identifier is used as
//! the RandomX key. It does not calculate a RandomX hash. The schedule is
//! normative for v1; independent epoch-boundary and fork vectors remain
//! required before network launch.

/// Number of blocks between RandomX key epochs.
pub const RANDOMX_KEY_EPOCH_BLOCKS: u64 = 2_048;

/// Number of blocks a new key epoch waits before activation.
pub const RANDOMX_KEY_EPOCH_LAG: u64 = 64;

/// Return the ancestor height whose block identifier supplies the key for
/// a candidate block at `candidate_height`.
///
/// Heights are zero-based. The genesis block (height 0) supplies the key
/// until the first delayed epoch activates. For heights at or above the lag,
/// the active key block is the greatest epoch boundary no greater than
/// `candidate_height - RANDOMX_KEY_EPOCH_LAG`.
///
/// The caller must retrieve this block from the candidate's parent chain,
/// not from an unrelated active-chain view or miner-provided data.
pub const fn key_block_height(candidate_height: u64) -> u64 {
    if candidate_height < RANDOMX_KEY_EPOCH_LAG {
        0
    } else {
        ((candidate_height - RANDOMX_KEY_EPOCH_LAG) / RANDOMX_KEY_EPOCH_BLOCKS)
            * RANDOMX_KEY_EPOCH_BLOCKS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genesis_key_is_used_before_first_epoch_delay() {
        assert_eq!(key_block_height(0), 0);
        assert_eq!(key_block_height(63), 0);
        assert_eq!(key_block_height(64), 0);
    }

    #[test]
    fn first_epoch_activates_after_full_delay() {
        assert_eq!(key_block_height(2_110), 0);
        assert_eq!(key_block_height(2_111), 0);
        assert_eq!(key_block_height(2_112), 2_048);
    }

    #[test]
    fn second_epoch_activates_after_its_delay() {
        assert_eq!(key_block_height(4_159), 2_048);
        assert_eq!(key_block_height(4_160), 4_096);
    }

    #[test]
    fn key_block_is_always_an_earlier_or_equal_height() {
        for height in [
            0,
            1,
            63,
            64,
            2_047,
            2_048,
            2_111,
            2_112,
            4_159,
            4_160,
            u64::MAX,
        ] {
            assert!(key_block_height(height) <= height);
        }
    }

    #[test]
    fn epoch_boundaries_are_monotonic() {
        let mut previous = 0;
        for height in 0..20_000 {
            let selected = key_block_height(height);
            assert!(selected >= previous);
            previous = selected;
        }
    }
}
