//! Overflow-checked cumulative proof-of-work accounting.
//!
//! Per-block work follows the approved rule floor(2^256 / (target + 1)).
//! Values use five little-endian u64 limbs so cumulative work can grow beyond
//! 256 bits. Targets are fixed-width big-endian values at the public boundary.

use crate::block_index::{BlockIndexError, BranchBlockIndex};

/// Unsigned 320-bit work value, little-endian limbs.
pub type Work320 = [u64; 5];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainWorkError {
    ZeroTarget,
    TargetAbovePowLimit,
    ArithmeticOverflow,
    Index(BlockIndexError),
}

fn target_limbs(target: &[u8; 32]) -> [u64; 5] {
    [
        u64::from_be_bytes(target[24..32].try_into().expect("fixed target slice")),
        u64::from_be_bytes(target[16..24].try_into().expect("fixed target slice")),
        u64::from_be_bytes(target[8..16].try_into().expect("fixed target slice")),
        u64::from_be_bytes(target[0..8].try_into().expect("fixed target slice")),
        0,
    ]
}

fn cmp(a: &Work320, b: &Work320) -> core::cmp::Ordering {
    for i in (0..5).rev() {
        match a[i].cmp(&b[i]) {
            core::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    core::cmp::Ordering::Equal
}

fn sub_assign(a: &mut Work320, b: &Work320) {
    let mut borrow = 0u128;
    for i in 0..5 {
        let lhs = a[i] as u128;
        let rhs = b[i] as u128 + borrow;
        a[i] = lhs.wrapping_sub(rhs) as u64;
        borrow = u128::from(lhs < rhs);
    }
}

fn shift_left_one(value: &mut Work320) -> bool {
    let mut carry = 0u64;
    for limb in value.iter_mut() {
        let next = *limb >> 63;
        *limb = (*limb << 1) | carry;
        carry = next;
    }
    carry != 0
}

fn bit(value: &Work320, position: usize) -> bool {
    ((value[position / 64] >> (position % 64)) & 1) != 0
}

/// Return floor(2^256 / (target + 1)). Zero target is invalid for consensus.
pub fn block_work(target: &[u8; 32]) -> Result<Work320, ChainWorkError> {
    if target.iter().all(|byte| *byte == 0) {
        return Err(ChainWorkError::ZeroTarget);
    }
    let mut denominator = target_limbs(target);
    let mut carry = 1u128;
    for limb in denominator.iter_mut() {
        let value = *limb as u128 + carry;
        *limb = value as u64;
        carry = value >> 64;
    }
    let numerator = [0, 0, 0, 0, 1];
    let mut remainder = [0u64; 5];
    let mut quotient = [0u64; 5];
    for position in (0..=256).rev() {
        let overflow = shift_left_one(&mut remainder);
        if bit(&numerator, position) {
            remainder[0] |= 1;
        }
        if overflow || cmp(&remainder, &denominator) != core::cmp::Ordering::Less {
            sub_assign(&mut remainder, &denominator);
            quotient[position / 64] |= 1u64 << (position % 64);
        }
    }
    if quotient[4] != 0 {
        return Err(ChainWorkError::ArithmeticOverflow);
    }
    Ok(quotient)
}

/// Add two cumulative-work values, rejecting overflow.
pub fn checked_add_work(a: Work320, b: Work320) -> Result<Work320, ChainWorkError> {
    let mut out = [0u64; 5];
    let mut carry = 0u128;
    for i in 0..5 {
        let value = a[i] as u128 + b[i] as u128 + carry;
        out[i] = value as u64;
        carry = value >> 64;
    }
    if carry != 0 {
        Err(ChainWorkError::ArithmeticOverflow)
    } else {
        Ok(out)
    }
}

/// Calculate total work from genesis through an exact indexed tip.
/// The index is assumed to contain only blocks already accepted by consensus.
pub fn cumulative_work_for_tip(
    index: &BranchBlockIndex,
    tip_hash: &[u8; 32],
    pow_limit: &[u8; 32],
) -> Result<Work320, ChainWorkError> {
    if pow_limit.iter().all(|byte| *byte == 0) {
        return Err(ChainWorkError::ZeroTarget);
    }
    let mut current = *index
        .get(tip_hash)
        .ok_or(ChainWorkError::Index(BlockIndexError::UnknownParent))?;
    let mut total = [0u64; 5];
    loop {
        if current.target > *pow_limit {
            return Err(ChainWorkError::TargetAbovePowLimit);
        }
        total = checked_add_work(total, block_work(&current.target)?)?;
        if current.height == 0 {
            if current.parent_hash != [0; 32] {
                return Err(ChainWorkError::Index(BlockIndexError::InvalidGenesis));
            }
            return Ok(total);
        }
        current = *index
            .get(&current.parent_hash)
            .ok_or(ChainWorkError::Index(BlockIndexError::MissingAncestor))?;
    }
}

/// Select the greatest-work indexed leaf against the currently active tip.
///
/// The active tip is retained unless a leaf has strictly greater work. Among
/// competing non-active leaves with equal work, deterministic hash ordering
/// selects the first leaf; this is a local selection policy, not a consensus
/// tie-break. The index is assumed to contain only fully validated blocks.
pub fn select_best_work_tip(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    pow_limit: &[u8; 32],
) -> Result<[u8; 32], ChainWorkError> {
    let active_work = cumulative_work_for_tip(index, active_tip, pow_limit)?;
    let mut best_tip = *active_tip;
    let mut best_work = active_work;

    for candidate_tip in index.leaf_hashes() {
        if candidate_tip == *active_tip {
            continue;
        }
        let candidate_work = cumulative_work_for_tip(index, &candidate_tip, pow_limit)?;
        match cmp(&candidate_work, &best_work) {
            core::cmp::Ordering::Greater => {
                best_tip = candidate_tip;
                best_work = candidate_work;
            }
            core::cmp::Ordering::Equal if best_tip != *active_tip && candidate_tip < best_tip => {
                best_tip = candidate_tip;
            }
            _ => {}
        }
    }
    Ok(best_tip)
}

/// Return target tip only when it has strictly more cumulative work.
/// Equal work keeps the active tip, preventing local tie oscillation.
pub fn select_greater_work_tip(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    candidate_tip: &[u8; 32],
    pow_limit: &[u8; 32],
) -> Result<[u8; 32], ChainWorkError> {
    let active = cumulative_work_for_tip(index, active_tip, pow_limit)?;
    let candidate = cumulative_work_for_tip(index, candidate_tip, pow_limit)?;
    Ok(
        if cmp(&candidate, &active) == core::cmp::Ordering::Greater {
            *candidate_tip
        } else {
            *active_tip
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_index::IndexedBlock;

    fn block(hash: u8, parent: u8, height: u64, target: [u8; 32]) -> IndexedBlock {
        IndexedBlock {
            hash: [hash; 32],
            parent_hash: if height == 0 { [0; 32] } else { [parent; 32] },
            height,
            timestamp: height * 60,
            target,
            cumulative_subsidy_issued: 0,
        }
    }

    #[test]
    fn block_work_matches_easy_and_harder_targets() {
        assert_eq!(block_work(&[0xff; 32]).unwrap(), [1, 0, 0, 0, 0]);
        assert_eq!(block_work(&[0x7f; 32]).unwrap(), [2, 0, 0, 0, 0]);
        let mut one = [0; 32];
        one[31] = 1;
        assert_eq!(block_work(&one).unwrap(), [0, 0, 0, 1u64 << 63, 0]);
    }

    #[test]
    fn block_work_handles_targets_at_quotient_boundaries() {
        // target = 2^255 gives floor(2^256 / (target + 1)) = 1.
        let mut half_range = [0; 32];
        half_range[0] = 0x80;
        assert_eq!(block_work(&half_range).unwrap(), [1, 0, 0, 0, 0]);

        // The repeated 0x01 target yields exactly 254 work units.
        assert_eq!(block_work(&[0x01; 32]).unwrap(), [254, 0, 0, 0, 0]);

        // target 0x3f repeated is below one quarter of the 256-bit range.
        assert_eq!(block_work(&[0x3f; 32]).unwrap(), [4, 0, 0, 0, 0]);
    }

    #[test]
    fn rejects_zero_target() {
        assert_eq!(block_work(&[0; 32]), Err(ChainWorkError::ZeroTarget));
    }

    #[test]
    fn cumulative_work_is_branch_specific_and_selects_greater_work() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, [0xff; 32])).unwrap();
        index
            .insert_validated_child(block(2, 1, 1, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(3, 2, 2, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(4, 1, 1, [0xff; 32]))
            .unwrap();
        let limit = [0xff; 32];
        assert_eq!(
            cumulative_work_for_tip(&index, &[3; 32], &limit).unwrap(),
            [3, 0, 0, 0, 0]
        );
        assert_eq!(
            cumulative_work_for_tip(&index, &[4; 32], &limit).unwrap(),
            [2, 0, 0, 0, 0]
        );
        // The candidate branch has less work and cannot replace the active branch.
        assert_eq!(
            select_greater_work_tip(&index, &[3; 32], &[4; 32], &limit).unwrap(),
            [3; 32]
        );
    }

    #[test]
    fn candidate_with_more_work_is_selected_even_when_shorter() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, [0xff; 32])).unwrap();
        index
            .insert_validated_child(block(2, 1, 1, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(3, 2, 2, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(4, 1, 1, [0x3f; 32]))
            .unwrap();
        assert_eq!(
            select_greater_work_tip(&index, &[3; 32], &[4; 32], &[0xff; 32]).unwrap(),
            [4; 32]
        );
    }

    #[test]
    fn best_work_tip_scans_all_leaves_and_retains_active_on_equal_work() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, [0xff; 32])).unwrap();
        index
            .insert_validated_child(block(2, 1, 1, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(3, 2, 2, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(4, 1, 1, [0x3f; 32]))
            .unwrap();
        index
            .insert_validated_child(block(5, 1, 1, [0x3f; 32]))
            .unwrap();
        let limit = [0xff; 32];
        assert_eq!(
            select_best_work_tip(&index, &[3; 32], &limit).unwrap(),
            [4; 32]
        );
        // Active branch 4 has 5 work units; candidate 5 ties it, so retain 4.
        assert_eq!(
            select_best_work_tip(&index, &[4; 32], &limit).unwrap(),
            [4; 32]
        );
    }

    #[test]
    fn checked_sum_detects_320_bit_overflow() {
        let max = [u64::MAX; 5];
        assert_eq!(
            checked_add_work(max, [1, 0, 0, 0, 0]),
            Err(ChainWorkError::ArithmeticOverflow)
        );
    }
}
