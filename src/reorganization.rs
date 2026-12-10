//! Deterministic branch-switch planning for a validated block index.
//!
//! This module does not choose the winning tip. It computes the exact ordered
//! disconnect/connect paths once a separate fork-choice policy has selected a
//! target tip. The caller must execute the plan against persisted undo data and
//! commit it through a reorganization-aware journal before publishing the tip.

use crate::block_index::{BlockIndexError, BranchBlockIndex};

/// A branch switch expressed in execution order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReorganizationPlan {
    /// Highest shared block between the active and target branches.
    pub common_ancestor: [u8; 32],
    /// Old-branch blocks, tip first; disconnect in this order.
    pub disconnect: Vec<[u8; 32]>,
    /// Target-branch blocks, ancestor child first; connect in this order.
    pub connect: Vec<[u8; 32]>,
}

/// Errors while deriving a branch-switch plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReorganizationPlanError {
    Index(BlockIndexError),
}

/// Find the common ancestor and ordered block paths between two indexed tips.
///
/// Both tips must already be in the index. This function is pure: it does not
/// mutate the index, UTXO set, journal, or active-tip selection. It deliberately
/// makes no claim that the target tip has greater cumulative work.
pub fn plan_reorganization(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    target_tip: &[u8; 32],
) -> Result<ReorganizationPlan, ReorganizationPlanError> {
    let mut active = *index
        .get(active_tip)
        .ok_or(ReorganizationPlanError::Index(BlockIndexError::UnknownParent))?;
    let mut target = *index
        .get(target_tip)
        .ok_or(ReorganizationPlanError::Index(BlockIndexError::UnknownParent))?;

    let mut disconnect = Vec::new();
    let mut connect_reversed = Vec::new();

    while active.height > target.height {
        disconnect.push(active.hash);
        active = *index
            .get(&active.parent_hash)
            .ok_or(ReorganizationPlanError::Index(BlockIndexError::MissingAncestor))?;
    }
    while target.height > active.height {
        connect_reversed.push(target.hash);
        target = *index
            .get(&target.parent_hash)
            .ok_or(ReorganizationPlanError::Index(BlockIndexError::MissingAncestor))?;
    }
    while active.hash != target.hash {
        disconnect.push(active.hash);
        connect_reversed.push(target.hash);
        active = *index
            .get(&active.parent_hash)
            .ok_or(ReorganizationPlanError::Index(BlockIndexError::MissingAncestor))?;
        target = *index
            .get(&target.parent_hash)
            .ok_or(ReorganizationPlanError::Index(BlockIndexError::MissingAncestor))?;
    }

    connect_reversed.reverse();
    Ok(ReorganizationPlan {
        common_ancestor: active.hash,
        disconnect,
        connect: connect_reversed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_index::IndexedBlock;

    fn block(hash: u8, parent: u8, height: u64) -> IndexedBlock {
        IndexedBlock {
            hash: [hash; 32],
            parent_hash: if height == 0 { [0; 32] } else { [parent; 32] },
            height,
            timestamp: height * 60,
            target: [0x7f; 32],
            cumulative_subsidy_issued: height as u128 * 5,
        }
    }

    fn forked_index() -> BranchBlockIndex {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0)).unwrap();
        index.insert_validated_child(block(2, 1, 1)).unwrap();
        index.insert_validated_child(block(3, 2, 2)).unwrap();
        index.insert_validated_child(block(4, 3, 3)).unwrap();
        index.insert_validated_child(block(5, 2, 2)).unwrap();
        index.insert_validated_child(block(6, 5, 3)).unwrap();
        index.insert_validated_child(block(7, 6, 4)).unwrap();
        index
    }

    #[test]
    fn plans_disconnect_and_connect_in_execution_order() {
        let index = forked_index();
        let plan = plan_reorganization(&index, &[4; 32], &[7; 32]).unwrap();
        assert_eq!(plan.common_ancestor, [2; 32]);
        assert_eq!(plan.disconnect, vec![[4; 32], [3; 32]]);
        assert_eq!(plan.connect, vec![[5; 32], [6; 32], [7; 32]]);
    }

    #[test]
    fn same_tip_is_an_empty_plan() {
        let index = forked_index();
        let plan = plan_reorganization(&index, &[4; 32], &[4; 32]).unwrap();
        assert_eq!(plan.common_ancestor, [4; 32]);
        assert!(plan.disconnect.is_empty());
        assert!(plan.connect.is_empty());
    }

    #[test]
    fn handles_target_branch_that_is_an_ancestor() {
        let index = forked_index();
        let plan = plan_reorganization(&index, &[7; 32], &[2; 32]).unwrap();
        assert_eq!(plan.common_ancestor, [2; 32]);
        assert_eq!(plan.disconnect, vec![[7; 32], [6; 32], [5; 32]]);
        assert!(plan.connect.is_empty());
    }

    #[test]
    fn rejects_unknown_tips() {
        let index = forked_index();
        assert_eq!(
            plan_reorganization(&index, &[99; 32], &[7; 32]),
            Err(ReorganizationPlanError::Index(BlockIndexError::UnknownParent))
        );
    }
}
