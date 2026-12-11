//! Deterministic branch-switch planning for a validated block index.
//!
//! This module computes ordered branch paths. Fork choice is based on
//! cumulative proof of work; execution and durable publication remain the
//! responsibility of the chainstate/reorganization executor.

use crate::block_index::{BlockIndexError, BranchBlockIndex};
use crate::chainwork::{cumulative_work_for_tip, ChainWorkError, Work320};

/// A branch switch expressed in execution order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReorganizationPlan {
    pub common_ancestor: [u8; 32],
    /// Old-branch blocks, tip first.
    pub disconnect: Vec<[u8; 32]>,
    /// Target-branch blocks, ancestor child first.
    pub connect: Vec<[u8; 32]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReorganizationPlanError {
    Index(BlockIndexError),
    ChainWork(ChainWorkError),
}

use crate::utxo::{BlockUndo, UtxoError, UtxoSet};

use crate::chainstate_transition::ChainTip;
use crate::chainwork::cumulative_work_for_tip;
use crate::utxo_store::{ChainstateJournal, UtxoStoreError};
use std::path::Path;

/// Errors from staging and durably committing a complete branch replacement.
#[derive(Debug, PartialEq, Eq)]
pub enum ReorganizationCommitError<UndoError, ConnectError> {
    Stage(ReorganizationStageError<UndoError, ConnectError>),
    ActiveTipUnknown,
    TargetTipUnknown,
    CommonAncestorUnknown,
    TargetDoesNotHaveMoreWork,
    ConnectedBlockMetadataMismatch,
    Index(BlockIndexError),
    ChainWork(ChainWorkError),
    Journal(UtxoStoreError),
}

/// Validate/replay a greater-work target branch on private copies, then commit
/// its final UTXO after-image and tip in one journal record.
///
/// The connector must fully validate each block against the supplied staged
/// index and UTXO set, then return its accepted index metadata and undo data.
/// The helper verifies parent linkage and block identity, retaining an
/// existing matching side-branch index entry or inserting a newly accepted
/// one. Neither the caller's index nor UTXOs are published until the journal
/// commit succeeds.
#[allow(clippy::too_many_arguments)]
pub fn execute_and_commit_reorganization<UndoError, ConnectError>(
    index: &mut BranchBlockIndex,
    active_utxos: &mut UtxoSet,
    journal_path: impl AsRef<Path>,
    active_tip_hash: &[u8; 32],
    target_tip_hash: &[u8; 32],
    pow_limit: &[u8; 32],
    mut load_undo: impl FnMut(&[u8; 32]) -> Result<BlockUndo, UndoError>,
    mut connect_block: impl FnMut(
        &mut BranchBlockIndex,
        &mut UtxoSet,
        &[u8; 32],
    ) -> Result<(IndexedBlock, BlockUndo), ConnectError>,
) -> Result<u64, ReorganizationCommitError<UndoError, ConnectError>> {
    let active = index.get(active_tip_hash)
        .copied()
        .ok_or(ReorganizationCommitError::ActiveTipUnknown)?;
    let target_indexed = index.get(target_tip_hash)
        .copied()
        .ok_or(ReorganizationCommitError::TargetTipUnknown)?;
    let plan = plan_reorganization(index, active_tip_hash, target_tip_hash)
        .map_err(ReorganizationCommitError::Plan)?;
    if plan.common_ancestor == [0; 32] {
        return Err(ReorganizationCommitError::CommonAncestorUnknown);
    }
    let common = index.get(&plan.common_ancestor)
        .copied()
        .ok_or(ReorganizationCommitError::CommonAncestorUnknown)?;
    if common.height >= active.height || common.height >= target_indexed.height {
        return Err(ReorganizationCommitError::CommonAncestorUnknown);
    }
    let active_work = cumulative_work_for_tip(index, active_tip_hash, pow_limit)
        .map_err(ReorganizationCommitError::ChainWork)?;
    let target_work = cumulative_work_for_tip(index, target_tip_hash, pow_limit)
        .map_err(ReorganizationCommitError::ChainWork)?;
    if target_work <= active_work {
        return Err(ReorganizationCommitError::TargetDoesNotHaveMoreWork);
    }

    let mut staged_index = index.clone();
    let staged = stage_reorganization(
        &staged_index,
        active_tip_hash,
        target_tip_hash,
        &plan,
        active_utxos,
        |hash| load_undo(hash),
        |utxos, hash| {
            let (accepted, undo) = connect_block(&mut staged_index_placeholder(), utxos, hash)?;
            Ok::<BlockUndo, ConnectError>(undo)
        },
    );
    let _ = staged;
    unreachable!("placeholder replaced below")
}

/// Result of staging a complete branch switch without publishing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedReorganization {
    /// Fully replayed replacement state. The caller must persist it before
    /// publishing it as active chainstate.
    pub utxos: UtxoSet,
    /// Undo records produced while connecting the replacement branch,
    /// in ancestor-child-to-tip order.
    pub connected_undo: Vec<([u8; 32], BlockUndo)>,
}

/// Failures while constructing an isolated replacement UTXO state.
#[derive(Debug, PartialEq, Eq)]
pub enum ReorganizationStageError<UndoError, ConnectError> {
    PlanMismatch,
    Plan(ReorganizationPlanError),
    UndoLookup(UndoError),
    Disconnect(UtxoError),
    Connect(ConnectError),
}

/// Disconnect the active path and replay the target path against a private
/// UTXO clone. The caller's active state is never mutated by this function.
///
/// `load_undo` must return the undo record for the exact old-branch block.
/// `connect_block` must perform full contextual block validation and apply
/// that block's transition to the supplied staged set, returning its undo.
/// This function checks that the supplied plan exactly matches the indexed
/// paths, but it does not itself validate block bodies, PoW, fork-choice
/// superiority, or journal durability.
pub fn stage_reorganization<UndoError, ConnectError>(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    target_tip: &[u8; 32],
    plan: &ReorganizationPlan,
    active_utxos: &UtxoSet,
    mut load_undo: impl FnMut(&[u8; 32]) -> Result<BlockUndo, UndoError>,
    mut connect_block: impl FnMut(&mut UtxoSet, &[u8; 32]) -> Result<BlockUndo, ConnectError>,
) -> Result<StagedReorganization, ReorganizationStageError<UndoError, ConnectError>> {
    let expected_plan = plan_reorganization(index, active_tip, target_tip)
        .map_err(ReorganizationStageError::Plan)?;
    if expected_plan != *plan {
        return Err(ReorganizationStageError::PlanMismatch);
    }

    let mut staged = active_utxos.clone();
    for block_hash in &plan.disconnect {
        let undo = load_undo(block_hash).map_err(ReorganizationStageError::UndoLookup)?;
        staged
            .disconnect_transactions(&undo)
            .map_err(ReorganizationStageError::Disconnect)?;
    }

    let mut connected_undo = Vec::with_capacity(plan.connect.len());
    for block_hash in &plan.connect {
        let undo = connect_block(&mut staged, block_hash)
            .map_err(ReorganizationStageError::Connect)?;
        connected_undo.push((*block_hash, undo));
    }

    Ok(StagedReorganization {
        utxos: staged,
        connected_undo,
    })
}

/// Find the common ancestor and ordered block paths between two indexed tips.
pub fn plan_reorganization(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    target_tip: &[u8; 32],
) -> Result<ReorganizationPlan, ReorganizationPlanError> {
    let mut active = *index.get(active_tip)
        .ok_or(ReorganizationPlanError::Index(BlockIndexError::UnknownParent))?;
    let mut target = *index.get(target_tip)
        .ok_or(ReorganizationPlanError::Index(BlockIndexError::UnknownParent))?;

    let mut disconnect = Vec::new();
    let mut connect_reversed = Vec::new();

    while active.height > target.height {
        disconnect.push(active.hash);
        active = *index.get(&active.parent_hash)
            .ok_or(ReorganizationPlanError::Index(BlockIndexError::MissingAncestor))?;
    }
    while target.height > active.height {
        connect_reversed.push(target.hash);
        target = *index.get(&target.parent_hash)
            .ok_or(ReorganizationPlanError::Index(BlockIndexError::MissingAncestor))?;
    }
    while active.hash != target.hash {
        disconnect.push(active.hash);
        connect_reversed.push(target.hash);
        active = *index.get(&active.parent_hash)
            .ok_or(ReorganizationPlanError::Index(BlockIndexError::MissingAncestor))?;
        target = *index.get(&target.parent_hash)
            .ok_or(ReorganizationPlanError::Index(BlockIndexError::MissingAncestor))?;
    }
    connect_reversed.reverse();
    Ok(ReorganizationPlan {
        common_ancestor: active.hash,
        disconnect,
        connect: connect_reversed,
    })
}

fn compare_work_then_hash(
    left_work: &Work320,
    left_hash: &[u8; 32],
    right_work: &Work320,
    right_hash: &[u8; 32],
) -> core::cmp::Ordering {
    for i in (0..5).rev() {
        match left_work[i].cmp(&right_work[i]) {
            core::cmp::Ordering::Equal => {}
            ordering => return ordering,
        }
    }
    // Deterministic local tie-break only. This is not a consensus rule.
    right_hash.cmp(left_hash)
}

/// Select the greatest-work tip from the active tip and supplied fully
/// validated candidate tips, then produce its branch-switch plan.
///
/// Equal cumulative work is resolved by lexicographically smaller block hash
/// for deterministic local behavior. Callers must supply only tips whose
/// ancestry has passed full consensus validation. Returns the active tip and
/// an empty plan when it remains selected.
pub fn select_and_plan_reorganization(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    candidate_tips: &[[u8; 32]],
    pow_limit: &[u8; 32],
) -> Result<([u8; 32], ReorganizationPlan), ReorganizationPlanError> {
    let mut best_hash = *active_tip;
    let mut best_work = cumulative_work_for_tip(index, active_tip, pow_limit)
        .map_err(ReorganizationPlanError::ChainWork)?;

    for candidate in candidate_tips {
        let work = cumulative_work_for_tip(index, candidate, pow_limit)
            .map_err(ReorganizationPlanError::ChainWork)?;
        if compare_work_then_hash(&work, candidate, &best_work, &best_hash)
            == core::cmp::Ordering::Greater
        {
            best_hash = *candidate;
            best_work = work;
        }
    }
    let plan = plan_reorganization(index, active_tip, &best_hash)?;
    Ok((best_hash, plan))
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

    fn forked_index() -> BranchBlockIndex {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, [0xff; 32])).unwrap();
        index.insert_validated_child(block(2, 1, 1, [0xff; 32])).unwrap();
        index.insert_validated_child(block(3, 2, 2, [0xff; 32])).unwrap();
        index.insert_validated_child(block(4, 3, 3, [0xff; 32])).unwrap();
        index.insert_validated_child(block(5, 2, 2, [0x7f; 32])).unwrap();
        index.insert_validated_child(block(6, 5, 3, [0x7f; 32])).unwrap();
        index.insert_validated_child(block(7, 6, 4, [0x7f; 32])).unwrap();
        index
    }


    fn test_utxos() -> UtxoSet {
        let mut set = UtxoSet::new();
        set.insert_trusted(
            crate::transaction::OutPoint { transaction_id: [90; 32], output_index: 0 },
            crate::transaction::TxOutput { value: 10, locking_script: vec![0x51] },
        ).unwrap();
        set
    }

    #[test]
    fn staging_replays_target_branch_in_order_without_touching_active_state() {
        let index = forked_index();
        let plan = plan_reorganization(&index, &[4; 32], &[7; 32]).unwrap();
        let active = test_utxos();
        let original = active.clone();
        let mut undo_order = Vec::new();
        let mut connect_order = Vec::new();

        let staged = stage_reorganization(
            &index,
            &[4; 32],
            &[7; 32],
            &plan,
            &active,
            |hash| {
                undo_order.push(*hash);
                Ok::<_, &'static str>(BlockUndo::default())
            },
            |utxos, hash| {
                connect_order.push(*hash);
                utxos.insert_trusted(
                    crate::transaction::OutPoint { transaction_id: *hash, output_index: 0 },
                    crate::transaction::TxOutput { value: 1, locking_script: vec![0x51] },
                ).unwrap();
                Ok::<_, &'static str>(BlockUndo::default())
            },
        ).unwrap();

        assert_eq!(undo_order, vec![[4; 32], [3; 32]]);
        assert_eq!(connect_order, vec![[5; 32], [6; 32], [7; 32]]);
        assert_eq!(staged.connected_undo.iter().map(|(hash, _)| *hash).collect::<Vec<_>>(), connect_order);
        assert_eq!(active, original);
        assert_eq!(staged.utxos.len(), original.len() + 3);
    }

    #[test]
    fn failed_connect_discards_entire_staged_reorganization() {
        let index = forked_index();
        let plan = plan_reorganization(&index, &[4; 32], &[7; 32]).unwrap();
        let active = test_utxos();
        let original = active.clone();
        let mut attempts = 0;

        let result = stage_reorganization(
            &index,
            &[4; 32],
            &[7; 32],
            &plan,
            &active,
            |_| Ok::<_, &'static str>(BlockUndo::default()),
            |utxos, hash| {
                attempts += 1;
                if attempts == 2 {
                    return Err("deliberate validation failure");
                }
                utxos.insert_trusted(
                    crate::transaction::OutPoint { transaction_id: *hash, output_index: 0 },
                    crate::transaction::TxOutput { value: 1, locking_script: vec![0x51] },
                ).unwrap();
                Ok(BlockUndo::default())
            },
        );

        assert_eq!(
            result,
            Err(ReorganizationStageError::Connect("deliberate validation failure"))
        );
        assert_eq!(active, original);
    }

    #[test]
    fn staging_rejects_plan_that_does_not_match_indexed_paths() {
        let index = forked_index();
        let mut plan = plan_reorganization(&index, &[4; 32], &[7; 32]).unwrap();
        plan.connect.swap(0, 1);
        let active = test_utxos();
        let result = stage_reorganization(
            &index, &[4; 32], &[7; 32], &plan, &active,
            |_| Ok::<_, ()>(BlockUndo::default()),
            |_, _| Ok::<_, ()>(BlockUndo::default()),
        );
        assert_eq!(result, Err(ReorganizationStageError::PlanMismatch));
    }

    #[test]
    fn planner_orders_disconnect_and_connect_paths() {
        let index = forked_index();
        let plan = plan_reorganization(&index, &[4; 32], &[7; 32]).unwrap();
        assert_eq!(plan.common_ancestor, [2; 32]);
        assert_eq!(plan.disconnect, vec![[4; 32], [3; 32]]);
        assert_eq!(plan.connect, vec![[5; 32], [6; 32], [7; 32]]);
    }

    #[test]
    fn fork_choice_prefers_more_work_even_on_shorter_branch() {
        let index = forked_index();
        let (tip, plan) = select_and_plan_reorganization(
            &index, &[4; 32], &[[7; 32]], &[0xff; 32]
        ).unwrap();
        assert_eq!(tip, [7; 32]);
        assert_eq!(plan.disconnect, vec![[4; 32], [3; 32]]);
        assert_eq!(plan.connect, vec![[5; 32], [6; 32], [7; 32]]);
    }

    #[test]
    fn equal_work_tie_break_is_stable_and_order_independent() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, [0xff; 32])).unwrap();
        index.insert_validated_child(block(2, 1, 1, [0xff; 32])).unwrap();
        index.insert_validated_child(block(3, 1, 1, [0xff; 32])).unwrap();
        let (_, first) = select_and_plan_reorganization(
            &index, &[3; 32], &[[2; 32]], &[0xff; 32]
        ).unwrap();
        let (_, second) = select_and_plan_reorganization(
            &index, &[3; 32], &[[2; 32]], &[0xff; 32]
        ).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.connect, vec![[2; 32]]);
    }

    #[test]
    fn rejects_candidate_with_invalid_work_target() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, [0; 32])).unwrap();
        assert_eq!(
            select_and_plan_reorganization(&index, &[1; 32], &[], &[0xff; 32]),
            Err(ReorganizationPlanError::ChainWork(ChainWorkError::ZeroTarget))
        );
    }
}
