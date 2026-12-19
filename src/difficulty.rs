//! Branch-aware v1 periodic difficulty retarget arithmetic.
//!
//! This module isolates target arithmetic from block parsing and proof-of-work
//! hashing. It is a testable 256-bit integer primitive with branch-aware
//! timestamp selection helpers, not yet a complete block-validation pipeline.
//! The approved v1 boundary is Option A: candidate heights divisible by 2,016,
//! with branch-local sampling and nondecreasing timestamps across the sampled
//! span. Compact target encoding is not part of
//! the fixed-width v1 header. Candidate timestamp validity is implemented
//! separately in `timestamp.rs`.

/// Approved v1 retarget interval, measured in candidate blocks.
pub const RETARGET_INTERVAL: u64 = 2_016;
/// Approved v1 target spacing.
pub const TARGET_SPACING_SECONDS: u64 = 60;
/// Approved v1 denominator (2,016 × 60 seconds).
pub const TARGET_TIMESPAN_SECONDS: u64 = RETARGET_INTERVAL * TARGET_SPACING_SECONDS;
/// Maximum adjustment factor in either direction.
pub const MAX_TIMESPAN_FACTOR: u64 = 4;

/// Unsigned 256-bit integer represented as four little-endian 64-bit limbs.
pub type U256 = [u64; 4];

use crate::block_index::{BlockIndexError, BranchBlockIndex};
use crate::header::{BlockHeader, HeaderTargetError};
use crate::pow::{is_valid_target, Hash256};

/// Errors returned by parameterized difficulty arithmetic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DifficultyError {
    ZeroTargetTimespan,
    ZeroAdjustmentFactor,
    ZeroRetargetInterval,
    ZeroPreviousTarget,
    PreviousTargetAbovePowLimit,
    ZeroPowLimit,
    CalculatedTargetIsZero,
}

/// Clamp elapsed time using caller-supplied bounds. This keeps arithmetic
/// reusable without silently freezing network-specific consensus parameters.
pub fn clamp_timespan_with_params(
    actual_seconds: u64,
    target_timespan: u64,
    max_factor: u64,
) -> Result<u64, DifficultyError> {
    if target_timespan == 0 {
        return Err(DifficultyError::ZeroTargetTimespan);
    }
    if max_factor == 0 {
        return Err(DifficultyError::ZeroAdjustmentFactor);
    }
    // Keep the lower bound positive even when integer division would round
    // a very small configured timespan down to zero.
    let min = (target_timespan / max_factor).max(1);
    let max = target_timespan.saturating_mul(max_factor);
    Ok(actual_seconds.clamp(min, max))
}

/// Clamp using the current one-minute-block proposal constants.
pub fn clamp_timespan(actual_seconds: u64) -> u64 {
    clamp_timespan_with_params(actual_seconds, TARGET_TIMESPAN_SECONDS, MAX_TIMESPAN_FACTOR)
        .expect("proposal constants are nonzero")
}

/// Compute old_target * clamped_elapsed / target_timespan, capped at pow_limit.
///
/// Limbs are little-endian. Arithmetic is integer-only and deterministic.
/// Rejects zero targets and previous targets above the configured proof-of-work
/// limit before doing arithmetic.
pub fn retarget(old_target: U256, actual_seconds: u64, pow_limit: U256) -> U256 {
    retarget_with_params(
        old_target,
        actual_seconds,
        pow_limit,
        TARGET_TIMESPAN_SECONDS,
        MAX_TIMESPAN_FACTOR,
    )
    .expect("proposal constants are nonzero")
}

/// Calculate a target using explicit timespan and adjustment parameters.
///
/// This function does not select timestamps or define when retargets occur.
/// Those decisions remain with the consensus layer. The caller must supply a
/// nonzero target timespan and adjustment factor.
pub fn retarget_with_params(
    old_target: U256,
    actual_seconds: u64,
    pow_limit: U256,
    target_timespan: u64,
    max_factor: u64,
) -> Result<U256, DifficultyError> {
    if pow_limit == [0; 4] {
        return Err(DifficultyError::ZeroPowLimit);
    }
    if old_target == [0; 4] {
        return Err(DifficultyError::ZeroPreviousTarget);
    }
    if greater_than(old_target, pow_limit) {
        return Err(DifficultyError::PreviousTargetAbovePowLimit);
    }
    let elapsed = clamp_timespan_with_params(actual_seconds, target_timespan, max_factor)?;
    let divisor = target_timespan as u128;

    // Five limbs preserve the possible 258-bit intermediate (target * 4).
    let mut product = [0u64; 5];
    let mut carry = 0u128;
    for i in 0..4 {
        let value = (old_target[i] as u128) * (elapsed as u128) + carry;
        product[i] = value as u64;
        carry = value >> 64;
    }
    product[4] = carry as u64;

    // Long division from most-significant limb to least-significant limb.
    let mut quotient = [0u64; 5];
    let mut remainder = 0u128;
    for i in (0..5).rev() {
        let value = (remainder << 64) | (product[i] as u128);
        quotient[i] = (value / divisor) as u64;
        remainder = value % divisor;
    }

    if quotient[4] != 0 {
        return Ok(pow_limit);
    }

    let candidate = [quotient[0], quotient[1], quotient[2], quotient[3]];
    if candidate == [0; 4] {
        return Err(DifficultyError::CalculatedTargetIsZero);
    }
    if greater_than(candidate, pow_limit) {
        Ok(pow_limit)
    } else {
        Ok(candidate)
    }
}

/// Return the first sampled height for a Bitcoin-style periodic retarget.
///
/// A candidate at an exact interval boundary samples its parent and the
/// ancestor at `candidate_height - interval`; other heights are not retarget
/// boundaries. For example, interval 2,016 means candidate height 2,016 uses
/// parent height 2,015 and start height 0.
pub fn retarget_start_height(
    candidate_height: u64,
    interval: u64,
) -> Result<Option<u64>, DifficultyError> {
    if interval == 0 {
        return Err(DifficultyError::ZeroRetargetInterval);
    }
    if candidate_height == 0 || candidate_height % interval != 0 {
        return Ok(None);
    }
    Ok(Some(candidate_height - interval))
}

/// Errors when deriving a retarget from a particular validated branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchRetargetError {
    BlockIndex(BlockIndexError),
    Difficulty(DifficultyError),
    InvalidParentTarget,
    ParentTargetAbovePowLimit,
    InvalidPowLimit,
    HeaderTarget(HeaderTargetError),
}

/// Resolve the timestamp window from the supplied parent branch and calculate
/// its next target. The caller supplies start_height explicitly so this helper
/// does not silently choose network retarget boundary semantics.
pub fn retarget_for_branch(
    index: &BranchBlockIndex,
    parent_hash: &[u8; 32],
    start_height: u64,
    old_target: U256,
    pow_limit: U256,
    target_timespan: u64,
    max_factor: u64,
) -> Result<U256, BranchRetargetError> {
    let span = index
        .timestamp_span(parent_hash, start_height)
        .map_err(BranchRetargetError::BlockIndex)?;
    retarget_with_params(
        old_target,
        span.elapsed_seconds,
        pow_limit,
        target_timespan,
        max_factor,
    )
    .map_err(BranchRetargetError::Difficulty)
}

/// Derive a retarget only at the configured periodic boundary, using the
/// candidate's exact parent branch. `Ok(None)` means no retarget is due.
pub fn retarget_for_candidate_branch(
    index: &BranchBlockIndex,
    parent_hash: &[u8; 32],
    candidate_height: u64,
    interval: u64,
    old_target: U256,
    pow_limit: U256,
    target_timespan: u64,
    max_factor: u64,
) -> Result<Option<U256>, BranchRetargetError> {
    let parent = index
        .get(parent_hash)
        .ok_or(BranchRetargetError::BlockIndex(
            BlockIndexError::UnknownParent,
        ))?;
    if parent.height.checked_add(1) != Some(candidate_height) {
        return Err(BranchRetargetError::BlockIndex(
            BlockIndexError::CandidateHeightMismatch,
        ));
    }
    let Some(start_height) = retarget_start_height(candidate_height, interval)
        .map_err(BranchRetargetError::Difficulty)?
    else {
        return Ok(None);
    };
    retarget_for_branch(
        index,
        parent_hash,
        start_height,
        old_target,
        pow_limit,
        target_timespan,
        max_factor,
    )
    .map(Some)
}

/// Convert a fixed-width big-endian target into the little-endian limb
/// representation used by the arithmetic in this module.
pub fn target_to_u256(target: &Hash256) -> U256 {
    [
        u64::from_be_bytes(target[24..32].try_into().expect("fixed target slice")),
        u64::from_be_bytes(target[16..24].try_into().expect("fixed target slice")),
        u64::from_be_bytes(target[8..16].try_into().expect("fixed target slice")),
        u64::from_be_bytes(target[0..8].try_into().expect("fixed target slice")),
    ]
}

/// Convert the arithmetic representation into canonical 32-byte big-endian.
pub fn u256_to_target(value: U256) -> Hash256 {
    let mut target = [0u8; 32];
    target[0..8].copy_from_slice(&value[3].to_be_bytes());
    target[8..16].copy_from_slice(&value[2].to_be_bytes());
    target[16..24].copy_from_slice(&value[1].to_be_bytes());
    target[24..32].copy_from_slice(&value[0].to_be_bytes());
    target
}

/// Calculate the target a candidate must carry, using the target stored in
/// its exact parent block and the timestamp history on that same branch.
/// The block index must contain only blocks accepted by the full validator.
pub fn expected_target_for_candidate_branch(
    index: &BranchBlockIndex,
    parent_hash: &[u8; 32],
    candidate_height: u64,
    interval: u64,
    pow_limit: &Hash256,
    target_timespan: u64,
    max_factor: u64,
) -> Result<Hash256, BranchRetargetError> {
    let parent = index
        .get(parent_hash)
        .ok_or(BranchRetargetError::BlockIndex(
            BlockIndexError::UnknownParent,
        ))?;
    if *pow_limit == [0; 32] {
        return Err(BranchRetargetError::InvalidPowLimit);
    }
    if parent.target == [0; 32] {
        return Err(BranchRetargetError::InvalidParentTarget);
    }
    if !is_valid_target(&parent.target, pow_limit) {
        return Err(BranchRetargetError::ParentTargetAbovePowLimit);
    }

    let old_target = target_to_u256(&parent.target);
    let pow_limit_value = target_to_u256(pow_limit);
    let next = retarget_for_candidate_branch(
        index,
        parent_hash,
        candidate_height,
        interval,
        old_target,
        pow_limit_value,
        target_timespan,
        max_factor,
    )
    .map_err(|error| error)?;
    Ok(next.map(u256_to_target).unwrap_or(parent.target))
}

/// Enforce that a candidate header carries exactly the target derived from
/// its validated parent branch. This does not validate the remaining header
/// fields, timestamp policy, transactions, or proof-of-work digest.
pub fn validate_candidate_header_target(
    index: &BranchBlockIndex,
    header: &BlockHeader,
    candidate_height: u64,
    interval: u64,
    pow_limit: &Hash256,
    target_timespan: u64,
    max_factor: u64,
) -> Result<(), BranchRetargetError> {
    let expected = expected_target_for_candidate_branch(
        index,
        &header.previous_block_hash,
        candidate_height,
        interval,
        pow_limit,
        target_timespan,
        max_factor,
    )?;
    header
        .validate_expected_target(&expected, pow_limit)
        .map_err(BranchRetargetError::HeaderTarget)
}

fn greater_than(a: U256, b: U256) -> bool {
    for i in (0..4).rev() {
        if a[i] > b[i] {
            return true;
        }
        if a[i] < b[i] {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: U256 = [u64::MAX; 4];

    #[test]
    fn big_endian_target_conversions_round_trip_across_all_limbs() {
        let target = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x10, 0x32, 0x54, 0x76, 0x98, 0xba,
            0xdc, 0xfe, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc,
            0xdd, 0xee, 0xff, 0x00,
        ];
        assert_eq!(u256_to_target(target_to_u256(&target)), target);
    }

    #[test]
    fn expected_candidate_target_uses_parent_target_and_exact_branch() {
        use crate::block_index::{BranchBlockIndex, IndexedBlock};

        let mut index = BranchBlockIndex::new();
        let target = [0x20; 32];
        index
            .insert_genesis(IndexedBlock {
                hash: [1; 32],
                parent_hash: [0; 32],
                height: 0,
                timestamp: 1_000,
                target,
                cumulative_subsidy_issued: 0,
            })
            .unwrap();
        index
            .insert_validated_child(IndexedBlock {
                hash: [2; 32],
                parent_hash: [1; 32],
                height: 1,
                timestamp: 1_060,
                target,
                cumulative_subsidy_issued: 0,
            })
            .unwrap();

        // Height 2 is not a boundary for interval 3: inherit parent target.
        assert_eq!(
            expected_target_for_candidate_branch(&index, &[2; 32], 2, 3, &[0x40; 32], 120, 4),
            Ok(target)
        );
    }

    #[test]
    fn candidate_header_target_is_checked_against_parent_branch_result() {
        use crate::block_index::{BranchBlockIndex, IndexedBlock};

        let mut index = BranchBlockIndex::new();
        let target = [0x20; 32];
        index
            .insert_genesis(IndexedBlock {
                hash: [1; 32],
                parent_hash: [0; 32],
                height: 0,
                timestamp: 1_000,
                target,
                cumulative_subsidy_issued: 0,
            })
            .unwrap();
        index
            .insert_validated_child(IndexedBlock {
                hash: [2; 32],
                parent_hash: [1; 32],
                height: 1,
                timestamp: 1_060,
                target,
                cumulative_subsidy_issued: 0,
            })
            .unwrap();

        let mut header = BlockHeader {
            version: 1,
            previous_block_hash: [2; 32],
            transaction_merkle_root: [3; 32],
            timestamp: 1_120,
            target,
            nonce: 0,
        };
        assert_eq!(
            validate_candidate_header_target(&index, &header, 2, 3, &[0x40; 32], 120, 4),
            Ok(())
        );
        header.target = [0x21; 32];
        assert_eq!(
            validate_candidate_header_target(&index, &header, 2, 3, &[0x40; 32], 120, 4),
            Err(BranchRetargetError::HeaderTarget(
                HeaderTargetError::UnexpectedTarget
            ))
        );
    }

    #[test]
    fn branch_retarget_uses_timestamp_history_from_exact_parent() {
        use crate::block_index::{BranchBlockIndex, IndexedBlock};

        let mut index = BranchBlockIndex::new();
        let make = |hash, parent, height, timestamp| IndexedBlock {
            hash: [hash; 32],
            parent_hash: [parent; 32],
            height,
            timestamp,
            target: [0x7f; 32],
            cumulative_subsidy_issued: 0,
        };
        index
            .insert_genesis(IndexedBlock {
                parent_hash: [0; 32],
                ..make(1, 0, 0, 1_000)
            })
            .unwrap();
        index.insert_validated_child(make(2, 1, 1, 1_060)).unwrap();
        index.insert_validated_child(make(3, 2, 2, 1_120)).unwrap();
        index.insert_validated_child(make(4, 2, 2, 1_180)).unwrap();

        assert_eq!(
            retarget_for_branch(&index, &[3; 32], 0, [1_000, 0, 0, 0], LIMIT, 120, 4),
            Ok([1_000, 0, 0, 0])
        );
        assert_eq!(
            retarget_for_branch(&index, &[4; 32], 0, [1_000, 0, 0, 0], LIMIT, 120, 4),
            Ok([1_500, 0, 0, 0])
        );
    }

    #[test]
    fn bitcoin_style_boundary_heights_are_explicit() {
        assert_eq!(retarget_start_height(2_015, 2_016), Ok(None));
        assert_eq!(retarget_start_height(2_016, 2_016), Ok(Some(0)));
        assert_eq!(retarget_start_height(4_032, 2_016), Ok(Some(2_016)));
        assert_eq!(retarget_start_height(0, 2_016), Ok(None));
        assert_eq!(
            retarget_start_height(2_016, 0),
            Err(DifficultyError::ZeroRetargetInterval)
        );
    }

    #[test]
    fn candidate_retarget_runs_only_at_boundary_and_uses_parent_fork() {
        use crate::block_index::{BranchBlockIndex, IndexedBlock};

        let mut index = BranchBlockIndex::new();
        let make = |hash, parent, height, timestamp| IndexedBlock {
            hash: [hash; 32],
            parent_hash: [parent; 32],
            height,
            timestamp,
            target: [0x7f; 32],
            cumulative_subsidy_issued: 0,
        };
        index
            .insert_genesis(IndexedBlock {
                parent_hash: [0; 32],
                ..make(1, 0, 0, 1_000)
            })
            .unwrap();
        index.insert_validated_child(make(2, 1, 1, 1_060)).unwrap();
        index.insert_validated_child(make(3, 2, 2, 1_120)).unwrap();
        index.insert_validated_child(make(4, 2, 2, 1_180)).unwrap();

        // Candidate height 2 is not a boundary for interval 3.
        assert_eq!(
            retarget_for_candidate_branch(&index, &[2; 32], 2, 3, [1_000, 0, 0, 0], LIMIT, 120, 4),
            Ok(None)
        );
        // Candidate height 3 samples genesis through its exact parent.
        assert_eq!(
            retarget_for_candidate_branch(&index, &[3; 32], 3, 3, [1_000, 0, 0, 0], LIMIT, 120, 4),
            Ok(Some([1_000, 0, 0, 0]))
        );
        assert_eq!(
            retarget_for_candidate_branch(&index, &[4; 32], 3, 3, [1_000, 0, 0, 0], LIMIT, 120, 4),
            Ok(Some([1_500, 0, 0, 0]))
        );
        assert_eq!(
            retarget_for_candidate_branch(&index, &[3; 32], 4, 3, [1_000, 0, 0, 0], LIMIT, 120, 4),
            Err(BranchRetargetError::BlockIndex(
                crate::block_index::BlockIndexError::CandidateHeightMismatch
            ))
        );
    }

    #[test]
    fn production_interval_boundary_uses_exact_2016_block_parent_branch() {
        use crate::block_index::{BranchBlockIndex, IndexedBlock};

        fn hash_id(id: u64) -> [u8; 32] {
            let mut hash = [0; 32];
            hash[..8].copy_from_slice(&id.to_le_bytes());
            hash
        }
        let mut index = BranchBlockIndex::new();
        index
            .insert_genesis(IndexedBlock {
                hash: hash_id(1),
                parent_hash: [0; 32],
                height: 0,
                timestamp: 1_000_000,
                target: [0x7f; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();

        let mut main_parent = hash_id(1);
        let mut fork_parent = hash_id(1);
        let mut main_tip = main_parent;
        let mut fork_tip = fork_parent;
        for height in 1..RETARGET_INTERVAL {
            let main_hash = hash_id(10_000 + height);
            index
                .insert_validated_child(IndexedBlock {
                    hash: main_hash,
                    parent_hash: main_parent,
                    height,
                    timestamp: 1_000_000 + height * 60,
                    target: [0x7f; 32],
                    cumulative_subsidy_issued: 0,
                })
                .unwrap();
            main_parent = main_hash;
            main_tip = main_hash;

            if height >= 1_000 {
                let fork_hash = hash_id(100_000 + height);
                index
                    .insert_validated_child(IndexedBlock {
                        hash: fork_hash,
                        parent_hash: fork_parent,
                        height,
                        timestamp: 1_000_000 + 1_000 * 60 + (height - 1_000) * 61,
                        target: [0x7f; 32],
                        cumulative_subsidy_issued: 0,
                    })
                    .unwrap();
                fork_parent = fork_hash;
                fork_tip = fork_hash;
            } else {
                fork_parent = main_hash;
                fork_tip = main_hash;
            }
        }

        let main_result = retarget_for_candidate_branch(
            &index,
            &main_tip,
            RETARGET_INTERVAL,
            RETARGET_INTERVAL,
            [1_000_000, 0, 0, 0],
            LIMIT,
            TARGET_TIMESPAN_SECONDS,
            MAX_TIMESPAN_FACTOR,
        )
        .unwrap()
        .unwrap();
        let fork_result = retarget_for_candidate_branch(
            &index,
            &fork_tip,
            RETARGET_INTERVAL,
            RETARGET_INTERVAL,
            [1_000_000, 0, 0, 0],
            LIMIT,
            TARGET_TIMESPAN_SECONDS,
            MAX_TIMESPAN_FACTOR,
        )
        .unwrap()
        .unwrap();

        assert_eq!(main_result, [999_503, 0, 0, 0]);
        assert_eq!(fork_result, [1_007_895, 0, 0, 0]);
    }

    #[test]
    fn expected_boundary_target_uses_exact_parent_fork_and_its_committed_target() {
        use crate::block_index::{BranchBlockIndex, IndexedBlock};

        let mut index = BranchBlockIndex::new();
        let make = |hash, parent, height, timestamp, target| IndexedBlock {
            hash: [hash; 32],
            parent_hash: [parent; 32],
            height,
            timestamp,
            target,
            cumulative_subsidy_issued: 0,
        };
        index
            .insert_genesis(make(1, 0, 0, 1_000, [0x20; 32]))
            .unwrap();
        index
            .insert_validated_child(make(2, 1, 1, 1_060, [0x20; 32]))
            .unwrap();
        index
            .insert_validated_child(make(3, 2, 2, 1_120, [0x20; 32]))
            .unwrap();
        index
            .insert_validated_child(make(4, 1, 1, 1_090, [0x30; 32]))
            .unwrap();
        index
            .insert_validated_child(make(5, 4, 2, 1_180, [0x30; 32]))
            .unwrap();

        let pow_limit = [0x40; 32];
        let main_expected =
            expected_target_for_candidate_branch(&index, &[3; 32], 3, 3, &pow_limit, 120, 4)
                .unwrap();
        let fork_expected =
            expected_target_for_candidate_branch(&index, &[5; 32], 3, 3, &pow_limit, 120, 4)
                .unwrap();

        assert_eq!(main_expected, [0x20; 32]);
        assert_eq!(
            fork_expected,
            u256_to_target(
                retarget_with_params(
                    target_to_u256(&[0x30; 32]),
                    180,
                    target_to_u256(&pow_limit),
                    120,
                    4
                )
                .unwrap()
            )
        );
        assert_ne!(main_expected, fork_expected);
    }

    #[test]
    fn boundary_header_must_carry_retargeted_parent_branch_target() {
        use crate::block_index::{BranchBlockIndex, IndexedBlock};

        let mut index = BranchBlockIndex::new();
        let make = |hash, parent, height, timestamp| IndexedBlock {
            hash: [hash; 32],
            parent_hash: [parent; 32],
            height,
            timestamp,
            target: [0x20; 32],
            cumulative_subsidy_issued: 0,
        };
        index.insert_genesis(make(1, 0, 0, 1_000)).unwrap();
        index.insert_validated_child(make(2, 1, 1, 1_060)).unwrap();
        index.insert_validated_child(make(3, 2, 2, 1_180)).unwrap();

        let pow_limit = [0x60; 32];
        let expected =
            expected_target_for_candidate_branch(&index, &[3; 32], 3, 3, &pow_limit, 120, 4)
                .unwrap();
        assert_ne!(expected, [0x20; 32]);

        let mut header = BlockHeader {
            version: 1,
            previous_block_hash: [3; 32],
            transaction_merkle_root: [4; 32],
            timestamp: 1_240,
            target: [0x20; 32],
            nonce: 0,
        };
        assert_eq!(
            validate_candidate_header_target(&index, &header, 3, 3, &pow_limit, 120, 4),
            Err(BranchRetargetError::HeaderTarget(
                HeaderTargetError::UnexpectedTarget
            ))
        );

        header.target = expected;
        assert_eq!(
            validate_candidate_header_target(&index, &header, 3, 3, &pow_limit, 120, 4),
            Ok(())
        );
    }

    #[test]
    fn parameterized_retarget_uses_explicit_network_parameters() {
        assert_eq!(
            retarget_with_params([1_000, 0, 0, 0], 30, LIMIT, 120, 4),
            Ok([250, 0, 0, 0])
        );
        assert_eq!(
            retarget_with_params([1_000, 0, 0, 0], 240, LIMIT, 120, 4),
            Ok([2_000, 0, 0, 0])
        );
    }

    #[test]
    fn tiny_target_timespan_never_clamps_elapsed_time_to_zero() {
        assert_eq!(clamp_timespan_with_params(0, 1, 4), Ok(1));
        assert_eq!(
            retarget_with_params([100, 0, 0, 0], 0, LIMIT, 1, 4),
            Ok([100, 0, 0, 0])
        );
    }

    #[test]
    fn parameterized_retarget_rejects_zero_parameters() {
        assert_eq!(
            retarget_with_params([1, 0, 0, 0], 60, LIMIT, 0, 4),
            Err(DifficultyError::ZeroTargetTimespan)
        );
        assert_eq!(
            retarget_with_params([1, 0, 0, 0], 60, LIMIT, 120, 0),
            Err(DifficultyError::ZeroAdjustmentFactor)
        );
    }

    #[test]
    fn retarget_rejects_invalid_previous_targets_and_limits() {
        assert_eq!(
            retarget_with_params([0; 4], 120, LIMIT, 120, 4),
            Err(DifficultyError::ZeroPreviousTarget)
        );
        assert_eq!(
            retarget_with_params([1, 0, 0, 0], 120, [0; 4], 120, 4),
            Err(DifficultyError::ZeroPowLimit)
        );
        assert_eq!(
            retarget_with_params([2, 0, 0, 0], 120, [1, 0, 0, 0], 120, 4),
            Err(DifficultyError::PreviousTargetAbovePowLimit)
        );
    }

    #[test]
    fn retarget_rejects_positive_inputs_that_round_result_down_to_zero() {
        assert_eq!(
            retarget_with_params([1, 0, 0, 0], 1, LIMIT, 120, 4),
            Err(DifficultyError::CalculatedTargetIsZero)
        );
    }

    #[test]
    fn retarget_handles_full_width_values_without_intermediate_overflow() {
        let previous = [u64::MAX; 4];
        let limit = [u64::MAX; 4];
        assert_eq!(
            retarget_with_params(previous, 480, limit, 120, 4),
            Ok(limit)
        );
        assert_eq!(
            retarget_with_params(previous, 30, limit, 120, 4),
            Ok([u64::MAX, u64::MAX, u64::MAX, u64::MAX / 4])
        );
    }

    #[test]
    fn retarget_clamp_is_stable_at_and_beyond_both_edges() {
        let old_target = [1_000, 0, 0, 0];

        // With a 120-second timespan and factor four, the permitted range
        // is 30..=480 seconds. Values outside it clamp to the same edges.
        for elapsed in [0, 1, 29, 30] {
            assert_eq!(
                retarget_with_params(old_target, elapsed, LIMIT, 120, 4),
                Ok([250, 0, 0, 0]),
                "lower clamp failed for elapsed={elapsed}"
            );
        }
        for elapsed in [480, 481, u64::MAX] {
            assert_eq!(
                retarget_with_params(old_target, elapsed, LIMIT, 120, 4),
                Ok([4_000, 0, 0, 0]),
                "upper clamp failed for elapsed={elapsed}"
            );
        }
    }

    #[test]
    fn constants_match_one_minute_blocks() {
        assert_eq!(TARGET_TIMESPAN_SECONDS, 120_960);
        assert_eq!(clamp_timespan(0), 30_240);
        assert_eq!(clamp_timespan(u64::MAX), 483_840);
    }

    #[test]
    fn unchanged_hash_rate_keeps_target() {
        assert_eq!(retarget([1_000, 0, 0, 0], 120_960, LIMIT), [1_000, 0, 0, 0]);
    }

    #[test]
    fn faster_blocks_make_target_harder() {
        assert_eq!(retarget([1_000, 0, 0, 0], 60_480, LIMIT), [500, 0, 0, 0]);
    }

    #[test]
    fn slower_blocks_make_target_easier() {
        assert_eq!(retarget([1_000, 0, 0, 0], 241_920, LIMIT), [2_000, 0, 0, 0]);
    }

    #[test]
    fn adjustment_is_clamped_to_quarter_and_four_times() {
        assert_eq!(retarget([1_000, 0, 0, 0], 0, LIMIT), [250, 0, 0, 0]);
        assert_eq!(
            retarget([1_000, 0, 0, 0], u64::MAX, LIMIT),
            [4_000, 0, 0, 0]
        );
    }

    #[test]
    fn result_never_exceeds_pow_limit() {
        let tiny_limit = [1_500, 0, 0, 0];
        assert_eq!(retarget([1_000, 0, 0, 0], 241_920, tiny_limit), tiny_limit);
    }

    #[test]
    fn multiplication_and_division_work_across_limbs() {
        let target = [0, 1, 0, 0];
        assert_eq!(retarget(target, 241_920, LIMIT), [0, 2, 0, 0]);
    }
}
