//! Deterministic branch-switch planning for a validated block index.
//!
//! This module computes ordered branch paths. Fork choice is based on
//! cumulative proof of work; execution and durable publication remain the
//! responsibility of the chainstate/reorganization executor.

use crate::block_index::{BlockIndexError, BranchBlockIndex, IndexedBlock};
use crate::chainstate_transition::ChainTip;
use crate::chainwork::{cumulative_work_for_tip, ChainWorkError, Work320};
use crate::utxo_store::{ChainstateJournal, UtxoStoreError};
use std::path::Path;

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
        let undo =
            connect_block(&mut staged, block_hash).map_err(ReorganizationStageError::Connect)?;
        connected_undo.push((*block_hash, undo));
    }

    Ok(StagedReorganization {
        utxos: staged,
        connected_undo,
    })
}

/// Stage result that also retains the validated branch index snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedStagedReorganization {
    pub index: BranchBlockIndex,
    pub utxos: UtxoSet,
    pub connected_undo: Vec<([u8; 32], BlockUndo)>,
}

/// Stage a greater-work reorganization while binding every connector result
/// to the exact metadata already present in the validated branch index.
///
/// The connector is expected to run full block validation against the
/// provided branch index and staged UTXO set, returning the accepted block
/// metadata and its undo. This wrapper rejects any discrepancy in hash,
/// parent, height, timestamp, target, or cumulative subsidy. It does not
/// independently validate the block body or proof of work.
pub fn stage_indexed_greater_work_reorganization<UndoError, ConnectError>(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    target_tip: &[u8; 32],
    pow_limit: &[u8; 32],
    active_utxos: &UtxoSet,
    mut load_undo: impl FnMut(&[u8; 32]) -> Result<BlockUndo, UndoError>,
    mut connect_block: impl FnMut(
        &BranchBlockIndex,
        &mut UtxoSet,
        &[u8; 32],
    ) -> Result<(IndexedBlock, BlockUndo), ConnectError>,
) -> Result<IndexedStagedReorganization, ReorganizationStageError<UndoError, ConnectError>> {
    let active_work = cumulative_work_for_tip(index, active_tip, pow_limit).map_err(|error| {
        ReorganizationStageError::Plan(ReorganizationPlanError::ChainWork(error))
    })?;
    let target_work = cumulative_work_for_tip(index, target_tip, pow_limit).map_err(|error| {
        ReorganizationStageError::Plan(ReorganizationPlanError::ChainWork(error))
    })?;
    if target_work <= active_work {
        return Err(ReorganizationStageError::PlanMismatch);
    }

    let plan = plan_reorganization(index, active_tip, target_tip)
        .map_err(ReorganizationStageError::Plan)?;
    let mut staged_utxos = active_utxos.clone();
    for hash in &plan.disconnect {
        let undo = load_undo(hash).map_err(ReorganizationStageError::UndoLookup)?;
        staged_utxos
            .disconnect_transactions(&undo)
            .map_err(ReorganizationStageError::Disconnect)?;
    }

    let mut connected_undo = Vec::with_capacity(plan.connect.len());
    for hash in &plan.connect {
        let expected = *index
            .get(hash)
            .ok_or(ReorganizationStageError::PlanMismatch)?;
        let (accepted, undo) = connect_block(index, &mut staged_utxos, hash)
            .map_err(ReorganizationStageError::Connect)?;
        if accepted != expected {
            return Err(ReorganizationStageError::PlanMismatch);
        }
        connected_undo.push((*hash, undo));
    }

    Ok(IndexedStagedReorganization {
        index: index.clone(),
        utxos: staged_utxos,
        connected_undo,
    })
}

/// Stage a branch replacement only when its target has strictly greater
/// cumulative proof of work than the active tip.
///
/// This is deliberately a staging operation: it does not persist the result
/// or publish a new active tip. The caller must commit the returned after-image
/// with the journal's single-record reorganization API.
pub fn stage_greater_work_reorganization<UndoError, ConnectError>(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    target_tip: &[u8; 32],
    pow_limit: &[u8; 32],
    active_utxos: &UtxoSet,
    load_undo: impl FnMut(&[u8; 32]) -> Result<BlockUndo, UndoError>,
    connect_block: impl FnMut(&mut UtxoSet, &[u8; 32]) -> Result<BlockUndo, ConnectError>,
) -> Result<StagedReorganization, ReorganizationStageError<UndoError, ConnectError>> {
    let active_work = cumulative_work_for_tip(index, active_tip, pow_limit).map_err(|error| {
        ReorganizationStageError::Plan(ReorganizationPlanError::ChainWork(error))
    })?;
    let target_work = cumulative_work_for_tip(index, target_tip, pow_limit).map_err(|error| {
        ReorganizationStageError::Plan(ReorganizationPlanError::ChainWork(error))
    })?;
    if target_work <= active_work {
        return Err(ReorganizationStageError::PlanMismatch);
    }
    let plan = plan_reorganization(index, active_tip, target_tip)
        .map_err(ReorganizationStageError::Plan)?;
    stage_reorganization(
        index,
        active_tip,
        target_tip,
        &plan,
        active_utxos,
        load_undo,
        connect_block,
    )
}

/// Find the common ancestor and ordered block paths between two indexed tips.
pub fn plan_reorganization(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    target_tip: &[u8; 32],
) -> Result<ReorganizationPlan, ReorganizationPlanError> {
    let mut active = *index.get(active_tip).ok_or(ReorganizationPlanError::Index(
        BlockIndexError::UnknownParent,
    ))?;
    let mut target = *index.get(target_tip).ok_or(ReorganizationPlanError::Index(
        BlockIndexError::UnknownParent,
    ))?;

    let mut disconnect = Vec::new();
    let mut connect_reversed = Vec::new();

    while active.height > target.height {
        disconnect.push(active.hash);
        active = *index
            .get(&active.parent_hash)
            .ok_or(ReorganizationPlanError::Index(
                BlockIndexError::MissingAncestor,
            ))?;
    }
    while target.height > active.height {
        connect_reversed.push(target.hash);
        target = *index
            .get(&target.parent_hash)
            .ok_or(ReorganizationPlanError::Index(
                BlockIndexError::MissingAncestor,
            ))?;
    }
    while active.hash != target.hash {
        disconnect.push(active.hash);
        connect_reversed.push(target.hash);
        active = *index
            .get(&active.parent_hash)
            .ok_or(ReorganizationPlanError::Index(
                BlockIndexError::MissingAncestor,
            ))?;
        target = *index
            .get(&target.parent_hash)
            .ok_or(ReorganizationPlanError::Index(
                BlockIndexError::MissingAncestor,
            ))?;
    }
    connect_reversed.reverse();
    Ok(ReorganizationPlan {
        common_ancestor: active.hash,
        disconnect,
        connect: connect_reversed,
    })
}

/// Errors while staging and durably committing a greater-work branch switch.
#[derive(Debug)]
pub enum ReorganizationCommitError<UndoError, ConnectError> {
    Stage(ReorganizationStageError<UndoError, ConnectError>),
    MissingIndexedTip,
    MissingResultingUndo,
    Journal(UtxoStoreError),
}

/// Stage a greater-work replacement branch and commit its final UTXO after-image
/// and active tip in one journal record.
///
/// The caller's UTXO set is updated only after the journal append has been
/// synced. The branch index must already contain only fully validated blocks,
/// including every block on the target path. The connector must independently
/// validate each block body against the supplied staged UTXO state and return
/// metadata derived from that validation, not copied blindly from the index.
///
/// An I/O error during sync can leave durable commit status uncertain; restart
/// recovery remains authoritative.
pub(crate) fn stage_and_commit_indexed_reorganization<UndoError, ConnectError>(
    index: &BranchBlockIndex,
    active_tip_hash: &[u8; 32],
    target_tip_hash: &[u8; 32],
    pow_limit: &[u8; 32],
    active_utxos: &mut UtxoSet,
    journal_path: impl AsRef<Path>,
    load_undo: impl FnMut(&[u8; 32]) -> Result<BlockUndo, UndoError>,
    connect_block: impl FnMut(
        &BranchBlockIndex,
        &mut UtxoSet,
        &[u8; 32],
    ) -> Result<(IndexedBlock, BlockUndo), ConnectError>,
) -> Result<(IndexedStagedReorganization, u64), ReorganizationCommitError<UndoError, ConnectError>>
{
    let active = index
        .get(active_tip_hash)
        .ok_or(ReorganizationCommitError::MissingIndexedTip)?;
    let target = index
        .get(target_tip_hash)
        .ok_or(ReorganizationCommitError::MissingIndexedTip)?;
    let plan = plan_reorganization(index, active_tip_hash, target_tip_hash)
        .map_err(|error| ReorganizationCommitError::Stage(ReorganizationStageError::Plan(error)))?;
    let common = index
        .get(&plan.common_ancestor)
        .ok_or(ReorganizationCommitError::MissingIndexedTip)?;
    let staged = stage_indexed_greater_work_reorganization(
        index,
        active_tip_hash,
        target_tip_hash,
        pow_limit,
        active_utxos,
        load_undo,
        connect_block,
    )
    .map_err(ReorganizationCommitError::Stage)?;

    let (undo_hash, _) = staged
        .connected_undo
        .last()
        .ok_or(ReorganizationCommitError::MissingResultingUndo)?;
    if undo_hash != target_tip_hash {
        return Err(ReorganizationCommitError::MissingResultingUndo);
    }
    let reorganization_undos: Vec<(ChainTip, [u8; 32], BlockUndo)> = staged
        .connected_undo
        .iter()
        .map(|(hash, undo)| {
            let block = staged
                .index
                .get(hash)
                .ok_or(ReorganizationCommitError::MissingIndexedTip)?;
            Ok((
                ChainTip {
                    height: block.height,
                    hash: block.hash,
                    cumulative_subsidy_issued: block.cumulative_subsidy_issued,
                },
                block.parent_hash,
                undo.clone(),
            ))
        })
        .collect::<Result<_, _>>()?;

    let sequence = ChainstateJournal::commit_reorganization_v2(
        journal_path,
        active_utxos,
        ChainTip {
            height: active.height,
            hash: active.hash,
            cumulative_subsidy_issued: active.cumulative_subsidy_issued,
        },
        ChainTip {
            height: common.height,
            hash: common.hash,
            cumulative_subsidy_issued: common.cumulative_subsidy_issued,
        },
        ChainTip {
            height: target.height,
            hash: target.hash,
            cumulative_subsidy_issued: target.cumulative_subsidy_issued,
        },
        &staged.utxos,
        &reorganization_undos,
    )
    .map_err(ReorganizationCommitError::Journal)?;

    Ok((staged, sequence))
}

/// Convenience wrapper that loads each disconnected block's undo payload
/// directly from the chainstate journal before staging the replacement branch.
///
/// The supplied index must contain trusted metadata for every old-branch
/// block. The connector remains responsible for loading block bodies and
/// invoking full contextual consensus validation against the staged UTXO set.
pub(crate) fn stage_and_commit_from_journal<ConnectError>(
    index: &BranchBlockIndex,
    active_tip_hash: &[u8; 32],
    target_tip_hash: &[u8; 32],
    pow_limit: &[u8; 32],
    active_utxos: &mut UtxoSet,
    journal_path: impl AsRef<Path>,
    connect_block: impl FnMut(
        &BranchBlockIndex,
        &mut UtxoSet,
        &[u8; 32],
    ) -> Result<(IndexedBlock, BlockUndo), ConnectError>,
) -> Result<
    (IndexedStagedReorganization, u64),
    ReorganizationCommitError<UtxoStoreError, ConnectError>,
> {
    let path = journal_path.as_ref();
    stage_and_commit_indexed_reorganization(
        index,
        active_tip_hash,
        target_tip_hash,
        pow_limit,
        active_utxos,
        path,
        |hash| {
            let block = index.get(hash).ok_or(UtxoStoreError::Journal(
                crate::utxo_store::JournalError::UndoNotFound,
            ))?;
            ChainstateJournal::load_undo_for_tip(
                path,
                ChainTip {
                    height: block.height,
                    hash: block.hash,
                    cumulative_subsidy_issued: block.cumulative_subsidy_issued,
                },
            )
        },
        connect_block,
    )
}

fn compare_work_then_hash(
    left_work: &Work320,
    left_hash: &[u8; 32],
    right_work: &Work320,
    right_hash: &[u8; 32],
    active_hash: &[u8; 32],
) -> core::cmp::Ordering {
    for i in (0..5).rev() {
        match left_work[i].cmp(&right_work[i]) {
            core::cmp::Ordering::Equal => {}
            ordering => return ordering,
        }
    }
    // Never replace the active tip for equal work: reorganization commits
    // deliberately require strictly greater cumulative work. Among other
    // equal-work candidates, use a deterministic local hash tie-break.
    match (left_hash == active_hash, right_hash == active_hash) {
        (true, false) => core::cmp::Ordering::Greater,
        (false, true) => core::cmp::Ordering::Less,
        _ => right_hash.cmp(left_hash),
    }
}

/// Select the greatest-work tip from the active tip and supplied fully
/// validated candidate tips, then produce its branch-switch plan.
///
/// Equal cumulative work never displaces the active tip. If multiple
/// non-active candidates tie above the active tip's work, the lexicographically
/// smaller hash wins as a deterministic local selection policy. Callers must
/// supply only tips whose ancestry has passed full consensus validation.
/// Returns the active tip and an empty plan when it remains selected.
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
        if compare_work_then_hash(&work, candidate, &best_work, &best_hash, active_tip)
            == core::cmp::Ordering::Greater
        {
            best_hash = *candidate;
            best_work = work;
        }
    }
    let plan = plan_reorganization(index, active_tip, &best_hash)?;
    Ok((best_hash, plan))
}

/// Select and plan against every currently indexed leaf, without requiring
/// callers to maintain a separate candidate-tip list. The index must contain
/// only fully validated blocks; this function performs fork choice but does
/// not validate or admit blocks.
pub fn select_best_indexed_tip(
    index: &BranchBlockIndex,
    active_tip: &[u8; 32],
    pow_limit: &[u8; 32],
) -> Result<([u8; 32], ReorganizationPlan), ReorganizationPlanError> {
    let candidate_tips = index.leaf_hashes();
    select_and_plan_reorganization(index, active_tip, &candidate_tips, pow_limit)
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
        index
            .insert_validated_child(block(2, 1, 1, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(3, 2, 2, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(4, 3, 3, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(5, 2, 2, [0x7f; 32]))
            .unwrap();
        index
            .insert_validated_child(block(6, 5, 3, [0x7f; 32]))
            .unwrap();
        index
            .insert_validated_child(block(7, 6, 4, [0x7f; 32]))
            .unwrap();
        index
    }

    fn test_utxos() -> UtxoSet {
        let mut set = UtxoSet::new();
        set.insert_trusted(
            crate::transaction::OutPoint {
                transaction_id: [90; 32],
                output_index: 0,
            },
            crate::transaction::TxOutput {
                value: 10,
                locking_script: vec![0x51],
            },
        )
        .unwrap();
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
                utxos
                    .insert_trusted(
                        crate::transaction::OutPoint {
                            transaction_id: *hash,
                            output_index: 0,
                        },
                        crate::transaction::TxOutput {
                            value: 1,
                            locking_script: vec![0x51],
                        },
                    )
                    .unwrap();
                Ok::<_, &'static str>(BlockUndo::default())
            },
        )
        .unwrap();

        assert_eq!(undo_order, vec![[4; 32], [3; 32]]);
        assert_eq!(connect_order, vec![[5; 32], [6; 32], [7; 32]]);
        assert_eq!(
            staged
                .connected_undo
                .iter()
                .map(|(hash, _)| *hash)
                .collect::<Vec<_>>(),
            connect_order
        );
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
                utxos
                    .insert_trusted(
                        crate::transaction::OutPoint {
                            transaction_id: *hash,
                            output_index: 0,
                        },
                        crate::transaction::TxOutput {
                            value: 1,
                            locking_script: vec![0x51],
                        },
                    )
                    .unwrap();
                Ok(BlockUndo::default())
            },
        );

        assert_eq!(
            result,
            Err(ReorganizationStageError::Connect(
                "deliberate validation failure"
            ))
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
            &index,
            &[4; 32],
            &[7; 32],
            &plan,
            &active,
            |_| Ok::<_, ()>(BlockUndo::default()),
            |_, _| Ok::<_, ()>(BlockUndo::default()),
        );
        assert_eq!(result, Err(ReorganizationStageError::PlanMismatch));
    }

    #[test]
    fn greater_work_guard_allows_staging_of_shorter_but_harder_branch() {
        let index = forked_index();
        let active = test_utxos();
        let staged = stage_greater_work_reorganization(
            &index,
            &[4; 32],
            &[7; 32],
            &[0xff; 32],
            &active,
            |_| Ok::<_, ()>(BlockUndo::default()),
            |utxos, hash| {
                utxos
                    .insert_trusted(
                        crate::transaction::OutPoint {
                            transaction_id: *hash,
                            output_index: 0,
                        },
                        crate::transaction::TxOutput {
                            value: 1,
                            locking_script: vec![0x51],
                        },
                    )
                    .unwrap();
                Ok::<_, ()>(BlockUndo::default())
            },
        )
        .unwrap();
        assert_eq!(staged.connected_undo.len(), 3);
        assert_eq!(active.len(), 1);
    }

    #[test]
    fn greater_work_guard_rejects_equal_work_before_callbacks() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, [0xff; 32])).unwrap();
        index
            .insert_validated_child(block(2, 1, 1, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(3, 1, 1, [0xff; 32]))
            .unwrap();
        let active = test_utxos();
        let called = std::cell::Cell::new(false);
        let result = stage_greater_work_reorganization(
            &index,
            &[3; 32],
            &[2; 32],
            &[0xff; 32],
            &active,
            |_| {
                called.set(true);
                Ok::<_, ()>(BlockUndo::default())
            },
            |_, _| {
                called.set(true);
                Ok::<_, ()>(BlockUndo::default())
            },
        );
        assert_eq!(result, Err(ReorganizationStageError::PlanMismatch));
        assert!(!called.get());
        assert_eq!(active.len(), 1);
    }

    #[test]
    fn indexed_staging_requires_connector_metadata_to_match_validated_index() {
        let index = forked_index();
        let active = test_utxos();
        let staged = stage_indexed_greater_work_reorganization(
            &index,
            &[4; 32],
            &[7; 32],
            &[0xff; 32],
            &active,
            |_| Ok::<_, &'static str>(BlockUndo::default()),
            |branch, utxos, hash| {
                let accepted = *branch.get(hash).unwrap();
                utxos
                    .insert_trusted(
                        crate::transaction::OutPoint {
                            transaction_id: *hash,
                            output_index: 0,
                        },
                        crate::transaction::TxOutput {
                            value: 1,
                            locking_script: vec![0x51],
                        },
                    )
                    .unwrap();
                Ok::<_, &'static str>((accepted, BlockUndo::default()))
            },
        )
        .unwrap();
        assert_eq!(staged.index.get(&[7; 32]).unwrap().hash, [7; 32]);
        assert_eq!(staged.connected_undo.len(), 3);
        assert_eq!(active.len(), 1);
    }

    #[test]
    fn indexed_staging_rejects_connector_metadata_substitution() {
        let index = forked_index();
        let active = test_utxos();
        let result = stage_indexed_greater_work_reorganization(
            &index,
            &[4; 32],
            &[7; 32],
            &[0xff; 32],
            &active,
            |_| Ok::<_, ()>(BlockUndo::default()),
            |branch, _, hash| {
                let mut accepted = *branch.get(hash).unwrap();
                accepted.cumulative_subsidy_issued += 1;
                Ok::<_, ()>((accepted, BlockUndo::default()))
            },
        );
        assert_eq!(result, Err(ReorganizationStageError::PlanMismatch));
        assert_eq!(active.len(), 1);
    }

    #[test]
    fn indexed_reorganization_commits_journal_and_publishes_active_utxos() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "sleep-panda-reorganization-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let journal = directory.join("chainstate.wal");

        let index = forked_index();
        let mut active = test_utxos();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: [1; 32],
                cumulative_subsidy_issued: 0,
            },
            &active,
        )
        .unwrap();
        for (height, parent, hash) in [
            (1, [1; 32], [2; 32]),
            (2, [2; 32], [3; 32]),
            (3, [3; 32], [4; 32]),
        ] {
            ChainstateJournal::append_block_commit_v2(
                &journal,
                height,
                parent,
                hash,
                0,
                &active,
                &BlockUndo::default(),
            )
            .unwrap();
        }

        let (staged, sequence) = stage_and_commit_indexed_reorganization(
            &index,
            &[4; 32],
            &[7; 32],
            &[0xff; 32],
            &mut active,
            &journal,
            |_| Ok::<_, &'static str>(BlockUndo::default()),
            |branch, utxos, hash| {
                let metadata = *branch.get(hash).unwrap();
                utxos
                    .insert_trusted(
                        crate::transaction::OutPoint {
                            transaction_id: *hash,
                            output_index: 0,
                        },
                        crate::transaction::TxOutput {
                            value: 1,
                            locking_script: vec![0x51],
                        },
                    )
                    .unwrap();
                Ok::<_, &'static str>((metadata, BlockUndo::default()))
            },
        )
        .unwrap();

        assert_eq!(sequence, 4);
        assert_eq!(active, staged.utxos);
        assert_eq!(active.len(), test_utxos().len() + 3);
        let recovered = ChainstateJournal::recover_mixed(&journal).unwrap().unwrap();
        assert_eq!(recovered.height, 4);
        assert_eq!(recovered.block_hash, [7; 32]);
        assert_eq!(recovered.utxos, active);

        // The reorganization journal record must retain undo for every block
        // on the replacement branch, not only the new active tip.
        for hash in [[5; 32], [6; 32], [7; 32]] {
            let metadata = index.get(&hash).unwrap();
            let undo = ChainstateJournal::load_undo_for_tip(
                &journal,
                ChainTip {
                    height: metadata.height,
                    hash: metadata.hash,
                    cumulative_subsidy_issued: metadata.cumulative_subsidy_issued,
                },
            )
            .unwrap();
            assert_eq!(undo, BlockUndo::default());
        }

        // Disconnecting the reorganization tip and then its parent must use
        // the retained branch-link and undo bundle, not an old Connect record.
        for (tip_hash, parent_hash) in [([7; 32], [6; 32]), ([6; 32], [5; 32])] {
            let parent = index.get(&parent_hash).unwrap();
            ChainstateJournal::disconnect_tip_and_commit_v2(
                &journal,
                &mut active,
                tip_hash,
                parent.height,
                parent.hash,
                parent.cumulative_subsidy_issued,
            )
            .unwrap();
            let recovered = ChainstateJournal::recover_mixed(&journal).unwrap().unwrap();
            assert_eq!(recovered.block_hash, parent_hash);
            assert_eq!(recovered.utxos, active);
        }

        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn failed_indexed_reorganization_keeps_active_state_and_journal_unchanged() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "sleep-panda-reorganization-failure-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let journal = directory.join("chainstate.wal");

        let index = forked_index();
        let mut active = test_utxos();
        let original = active.clone();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: [1; 32],
                cumulative_subsidy_issued: 0,
            },
            &active,
        )
        .unwrap();
        for (height, parent, hash) in [
            (1, [1; 32], [2; 32]),
            (2, [2; 32], [3; 32]),
            (3, [3; 32], [4; 32]),
        ] {
            ChainstateJournal::append_block_commit_v2(
                &journal,
                height,
                parent,
                hash,
                0,
                &active,
                &BlockUndo::default(),
            )
            .unwrap();
        }
        let before = ChainstateJournal::recover_mixed(&journal).unwrap().unwrap();

        let result = stage_and_commit_indexed_reorganization(
            &index,
            &[4; 32],
            &[7; 32],
            &[0xff; 32],
            &mut active,
            &journal,
            |_| Ok::<_, &'static str>(BlockUndo::default()),
            |_, _, _| Err("replacement branch validation failed"),
        );

        assert!(matches!(
            result,
            Err(ReorganizationCommitError::Stage(
                ReorganizationStageError::Connect("replacement branch validation failed")
            ))
        ));
        assert_eq!(active, original);
        let after = ChainstateJournal::recover_mixed(&journal).unwrap().unwrap();
        assert_eq!(after.sequence, before.sequence);
        assert_eq!(after.height, before.height);
        assert_eq!(after.block_hash, before.block_hash);
        assert_eq!(after.utxos, before.utxos);

        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn failed_reorganization_journal_commit_keeps_active_state_unchanged() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "sleep-panda-reorganization-no-journal-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let journal = directory.join("missing-chainstate.wal");

        let index = forked_index();
        let mut active = test_utxos();
        let original = active.clone();

        let result = stage_and_commit_indexed_reorganization(
            &index,
            &[4; 32],
            &[7; 32],
            &[0xff; 32],
            &mut active,
            &journal,
            |_| Ok::<_, &'static str>(BlockUndo::default()),
            |branch, utxos, hash| {
                let metadata = *branch.get(hash).unwrap();
                utxos
                    .insert_trusted(
                        crate::transaction::OutPoint {
                            transaction_id: *hash,
                            output_index: 0,
                        },
                        crate::transaction::TxOutput {
                            value: 1,
                            locking_script: vec![0x51],
                        },
                    )
                    .unwrap();
                Ok::<_, &'static str>((metadata, BlockUndo::default()))
            },
        );

        assert!(matches!(
            result,
            Err(ReorganizationCommitError::Journal(UtxoStoreError::Journal(
                crate::utxo_store::JournalError::CorruptRecord
            )))
        ));
        assert_eq!(active, original);
        assert!(!journal.exists());

        std::fs::remove_dir_all(directory).unwrap();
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
        let (tip, plan) =
            select_and_plan_reorganization(&index, &[4; 32], &[[7; 32]], &[0xff; 32]).unwrap();
        assert_eq!(tip, [7; 32]);
        assert_eq!(plan.disconnect, vec![[4; 32], [3; 32]]);
        assert_eq!(plan.connect, vec![[5; 32], [6; 32], [7; 32]]);
    }

    #[test]
    fn equal_work_tie_break_is_stable_and_order_independent() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, [0xff; 32])).unwrap();
        index
            .insert_validated_child(block(2, 1, 1, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(3, 1, 1, [0xff; 32]))
            .unwrap();
        let (first_tip, first) =
            select_and_plan_reorganization(&index, &[1; 32], &[[3; 32], [2; 32]], &[0xff; 32])
                .unwrap();
        let (second_tip, second) =
            select_and_plan_reorganization(&index, &[1; 32], &[[2; 32], [3; 32]], &[0xff; 32])
                .unwrap();
        assert_eq!(first_tip, [2; 32]);
        assert_eq!(second_tip, first_tip);
        assert_eq!(first, second);
        assert_eq!(first.connect, vec![[2; 32]]);
    }

    #[test]
    fn fork_choice_selects_highest_work_from_multiple_candidate_tips() {
        let index = forked_index();
        // Candidate [5] is a shorter, harder branch than active [4], while
        // [7] has the greatest cumulative work of all supplied tips.
        let (tip, plan) = select_and_plan_reorganization(
            &index,
            &[4; 32],
            &[[5; 32], [7; 32], [6; 32]],
            &[0xff; 32],
        )
        .unwrap();

        assert_eq!(tip, [7; 32]);
        assert_eq!(plan.common_ancestor, [2; 32]);
        assert_eq!(plan.disconnect, vec![[4; 32], [3; 32]]);
        assert_eq!(plan.connect, vec![[5; 32], [6; 32], [7; 32]]);
    }

    #[test]
    fn fork_choice_keeps_active_tip_when_candidates_do_not_have_more_work() {
        let index = forked_index();
        let (tip, plan) = select_and_plan_reorganization(
            &index,
            &[7; 32],
            &[[4; 32], [5; 32], [6; 32]],
            &[0xff; 32],
        )
        .unwrap();

        assert_eq!(tip, [7; 32]);
        assert!(plan.disconnect.is_empty());
        assert!(plan.connect.is_empty());
        assert_eq!(plan.common_ancestor, [7; 32]);
    }

    #[test]
    fn indexed_leaf_fork_choice_selects_greatest_work_branch_automatically() {
        let index = forked_index();
        let (tip, plan) = select_best_indexed_tip(&index, &[4; 32], &[0xff; 32]).unwrap();

        assert_eq!(tip, [7; 32]);
        assert_eq!(plan.common_ancestor, [2; 32]);
        assert_eq!(plan.disconnect, vec![[4; 32], [3; 32]]);
        assert_eq!(plan.connect, vec![[5; 32], [6; 32], [7; 32]]);
    }

    #[test]
    fn indexed_leaf_fork_choice_does_not_reorganize_for_equal_work() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(9, 0, 0, [0xff; 32])).unwrap();
        index
            .insert_validated_child(block(10, 9, 1, [0xff; 32]))
            .unwrap();
        index
            .insert_validated_child(block(1, 9, 1, [0xff; 32]))
            .unwrap();

        let (tip, plan) = select_best_indexed_tip(&index, &[10; 32], &[0xff; 32]).unwrap();
        assert_eq!(tip, [10; 32]);
        assert!(plan.disconnect.is_empty());
        assert!(plan.connect.is_empty());
    }

    #[test]
    fn indexed_leaf_fork_choice_keeps_active_tip_when_it_has_most_work() {
        let index = forked_index();
        let (tip, plan) = select_best_indexed_tip(&index, &[7; 32], &[0xff; 32]).unwrap();

        assert_eq!(tip, [7; 32]);
        assert!(plan.disconnect.is_empty());
        assert!(plan.connect.is_empty());
        assert_eq!(plan.common_ancestor, [7; 32]);
    }

    #[test]
    fn rejects_candidate_with_invalid_work_target() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, [0; 32])).unwrap();
        assert_eq!(
            select_and_plan_reorganization(&index, &[1; 32], &[], &[0xff; 32]),
            Err(ReorganizationPlanError::ChainWork(
                ChainWorkError::ZeroTarget
            ))
        );
    }
}
