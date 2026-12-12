//! Branch-aware timestamp consensus checks for candidate block headers.
//!
//! The candidate timestamp must be strictly greater than the median of up to
//! the previous eleven timestamps on its exact parent branch, and no more
//! than two hours ahead of the node's adjusted clock.

use crate::block_index::{BlockIndexError, BranchBlockIndex};

/// Number of previous branch timestamps included in median-time-past.
pub const MEDIAN_TIME_PAST_WINDOW: u64 = 11;
/// Maximum permitted lead over the node's adjusted clock.
pub const MAX_FUTURE_BLOCK_TIME_SECONDS: u64 = 2 * 60 * 60;

/// Errors from candidate timestamp validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimestampValidationError {
    UnknownParent,
    CandidateHeightMismatch,
    HeightOverflow,
    MissingAncestor,
    MedianTimePastViolation {
        timestamp: u64,
        median_time_past: u64,
    },
    TooFarInFuture {
        timestamp: u64,
        maximum_allowed: u64,
    },
    BlockIndex(BlockIndexError),
}

impl From<BlockIndexError> for TimestampValidationError {
    fn from(error: BlockIndexError) -> Self {
        match error {
            BlockIndexError::UnknownParent => Self::UnknownParent,
            BlockIndexError::HeightOverflow => Self::HeightOverflow,
            BlockIndexError::MissingAncestor => Self::MissingAncestor,
            other => Self::BlockIndex(other),
        }
    }
}

/// Calculate median-time-past from the previous 1–11 blocks on the exact
/// candidate-parent branch. Genesis has no predecessor and is not validated
/// through this function; its timestamp is fixed by network configuration.
pub fn median_time_past(
    index: &BranchBlockIndex,
    parent_hash: &[u8; 32],
    candidate_height: u64,
) -> Result<u64, TimestampValidationError> {
    let parent = index
        .get(parent_hash)
        .ok_or(TimestampValidationError::UnknownParent)?;
    let expected_height = parent
        .height
        .checked_add(1)
        .ok_or(TimestampValidationError::HeightOverflow)?;
    if candidate_height != expected_height {
        return Err(TimestampValidationError::CandidateHeightMismatch);
    }

    let count = MEDIAN_TIME_PAST_WINDOW.min(parent.height + 1);
    let start_height = parent.height + 1 - count;
    let mut timestamps = Vec::with_capacity(count as usize);
    for height in start_height..=parent.height {
        let ancestor = index.ancestor_at_height(parent_hash, height)?;
        timestamps.push(ancestor.timestamp);
    }
    timestamps.sort_unstable();
    Ok(timestamps[timestamps.len() / 2])
}

/// Validate the candidate timestamp against branch median-time-past and the
/// caller-supplied adjusted node clock. Peer-provided timestamps and clocks
/// are never used as the local time reference.
pub fn validate_candidate_timestamp(
    index: &BranchBlockIndex,
    parent_hash: &[u8; 32],
    candidate_height: u64,
    candidate_timestamp: u64,
    adjusted_time: u64,
) -> Result<(), TimestampValidationError> {
    let median = median_time_past(index, parent_hash, candidate_height)?;
    if candidate_timestamp <= median {
        return Err(TimestampValidationError::MedianTimePastViolation {
            timestamp: candidate_timestamp,
            median_time_past: median,
        });
    }
    let maximum_allowed = adjusted_time.saturating_add(MAX_FUTURE_BLOCK_TIME_SECONDS);
    if candidate_timestamp > maximum_allowed {
        return Err(TimestampValidationError::TooFarInFuture {
            timestamp: candidate_timestamp,
            maximum_allowed,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_index::IndexedBlock;

    fn add(index: &mut BranchBlockIndex, hash: u8, parent: u8, height: u64, timestamp: u64) {
        let block = IndexedBlock {
            hash: [hash; 32],
            parent_hash: if height == 0 { [0; 32] } else { [parent; 32] },
            height,
            timestamp,
            target: [0x7f; 32],
            cumulative_subsidy_issued: 0,
        };
        if height == 0 {
            index.insert_genesis(block).unwrap();
        } else {
            index.insert_validated_child(block).unwrap();
        }
    }

    fn linear() -> BranchBlockIndex {
        let mut index = BranchBlockIndex::new();
        add(&mut index, 1, 0, 0, 1_000);
        for height in 1..=12 {
            add(
                &mut index,
                (height + 1) as u8,
                height as u8,
                height,
                1_000 + height * 60,
            );
        }
        index
    }

    #[test]
    fn median_uses_last_eleven_ancestors_on_candidate_branch() {
        let index = linear();
        // Parent height 11 includes heights 1..=11; the middle timestamp is height 6.
        assert_eq!(median_time_past(&index, &[12; 32], 12), Ok(1_360));
    }

    #[test]
    fn candidate_must_be_strictly_greater_than_median() {
        let index = linear();
        assert_eq!(
            validate_candidate_timestamp(&index, &[12; 32], 12, 1_360, 1_360),
            Err(TimestampValidationError::MedianTimePastViolation {
                timestamp: 1_360,
                median_time_past: 1_360,
            })
        );
        assert_eq!(
            validate_candidate_timestamp(&index, &[12; 32], 12, 1_361, 1_361),
            Ok(())
        );
    }

    #[test]
    fn rejects_timestamp_more_than_two_hours_ahead() {
        let index = linear();
        assert_eq!(
            validate_candidate_timestamp(&index, &[12; 32], 12, 10_000, 1_000),
            Err(TimestampValidationError::TooFarInFuture {
                timestamp: 10_000,
                maximum_allowed: 8_200,
            })
        );
    }

    #[test]
    fn future_limit_saturates_without_overflow() {
        let index = linear();
        assert_eq!(
            validate_candidate_timestamp(&index, &[12; 32], 12, u64::MAX, u64::MAX),
            Ok(())
        );
    }

    #[test]
    fn rejects_candidate_height_not_parent_plus_one() {
        let index = linear();
        assert_eq!(
            median_time_past(&index, &[12; 32], 13),
            Err(TimestampValidationError::CandidateHeightMismatch)
        );
    }

    #[test]
    fn median_is_branch_specific_across_competing_forks() {
        let mut index = BranchBlockIndex::new();
        add(&mut index, 1, 0, 0, 100);
        add(&mut index, 2, 1, 1, 200);
        add(&mut index, 3, 1, 1, 900);
        assert_eq!(median_time_past(&index, &[2; 32], 2), Ok(200));
        assert_eq!(median_time_past(&index, &[3; 32], 2), Ok(900));
    }
}
