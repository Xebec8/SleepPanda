# Reorganization planning — implementation note

**Status:** pure planning primitive; not a fork-choice or durable reorganization implementation.

## What is implemented

`src/reorganization.rs` provides `plan_reorganization`. Given an already-indexed active tip and target tip, it:

1. Aligns branch heights.
2. Walks both parent chains to their highest shared ancestor.
3. Returns old-branch block hashes in tip-to-ancestor order for disconnection.
4. Returns target-branch block hashes in ancestor-to-tip order for connection.

The planner is read-only and has no side effects. Tests cover a multi-block fork switch, a no-op same-tip plan, switching back to an ancestor, and unknown tips.

## Safety boundary

The planner does **not** decide whether the target branch should win. The protocol's fork-choice rule is greatest cumulative work, but the current index does not yet maintain verified cumulative-work values. Do not substitute height or block count for work.

The planner also does not execute undo records, validate/replay target-branch blocks, append a reorganization transaction to the journal, or publish an active tip. The current journal's disconnect path and connect-only path are not yet one atomic multi-block reorganization operation. A crash-safe executor must stage the entire switch and commit a recoverable transition before publishing the new active state.

## Next required work

- Implement overflow-safe per-block and cumulative-work accounting from each validated target.
- Add a fork-choice function that selects only a strictly greater-work branch, with deterministic tie handling.
- Implement one journal transaction for the complete disconnect/connect sequence, with crash recovery and restart tests at every boundary.
- Revalidate target-branch blocks against the evolving staged UTXO state before commit.

## Isolated staging executor

`stage_reorganization` now takes an indexed active tip, target tip, the exact plan, and the active UTXO set. It recomputes the expected branch paths and rejects a mismatched plan before doing any work. It clones the UTXO set, loads and applies undo records in disconnect order, then invokes a caller-supplied block connector in connect order. It returns the staged after-image and the undo records generated for the replacement branch.

The caller's active UTXO set is never mutated. If undo retrieval, disconnect validation, or any connect callback fails, the staged clone is discarded.

The connect callback is a trust boundary: production integration must call the full contextual block validator and apply its returned transition. The helper itself does not validate block contents or proof of work, select a greater-work tip, prove journal metadata matches the supplied index, or persist/publish the resulting chainstate. A separate orchestration layer must verify the common ancestor against durable active-tip metadata and then call the single-record journal commit API.

Tests cover path ordering, plan mismatch rejection, and rollback of staged changes after a connect failure.

## Greater-work staging guard

`stage_greater_work_reorganization` now calculates cumulative work for both exact branch tips and refuses to invoke undo or connect callbacks unless the target branch has strictly more work than the active branch. It then computes the exact branch-switch plan and uses the isolated staging executor above.

Equal-work branches are not reorganized by this helper; the node retains its active tip. This avoids treating the local deterministic tie-break used for candidate selection as a network-wide consensus rule. The helper remains a staging primitive and does not write the journal or publish the new active tip.

## Indexed replay binding

`stage_indexed_greater_work_reorganization` adds a stricter connector contract. It checks that the target has strictly greater cumulative work, disconnects the old path on a private UTXO clone, then asks the connector to validate each target-branch block against the supplied branch index and evolving staged UTXO set. For each accepted block, it compares the returned `IndexedBlock` metadata byte-for-byte/field-for-field with the exact indexed metadata for that hash. A connector cannot silently substitute a different parent, height, timestamp, target, or cumulative subsidy.

The result carries a clone of the validated branch index, the staged UTXO after-image, and replacement-branch undo records. The active UTXO set and source index remain unchanged. The connector still must actually run the full block validator; matching metadata alone is not proof of valid block contents. Durable journal commit and active-state publication remain separate steps.


## Staged execution plus atomic journal commit

`stage_and_commit_indexed_reorganization` now composes the indexed greater-work staging path with `ChainstateJournal::commit_reorganization_v2`.

The orchestration function:
1. Resolves the active tip, target tip, and common ancestor from the supplied validated branch index.
2. Requires strictly greater cumulative work and stages disconnect/replay on a private UTXO copy.
3. Requires the final replay-produced undo record to correspond to the requested target tip.
4. Supplies exact active/common/resulting tip metadata and the staged UTXO after-image to the journal's single-record reorganization commit.
5. Returns the staged result and journal sequence. The caller's UTXO set is updated by the journal method only after the append has been synced.

The journal independently checks that its durable active tip and UTXO snapshot match the caller's expected active state, and that the common ancestor metadata exists in retained history. The branch index must still establish ancestry. If the append reports an I/O error during sync, the durable outcome can be uncertain; restart recovery is authoritative.

This is an orchestration boundary, not yet a complete node reorganization service. The caller must provide a connector that genuinely invokes full block validation against each block body and the evolving staged UTXO state. The block index and block data are not themselves persisted by this function, and the node still needs startup reconstruction, serialized single-writer coordination across chainstate/index publication, crash-injection tests, and end-to-end integration tests.

## Journal-backed undo lookup

The `stage_and_commit_from_journal` convenience entry point wraps the orchestration function. For each block on the old active branch, it looks up the exact indexed height, hash, and cumulative subsidy metadata and calls `ChainstateJournal::load_undo_for_tip`. This removes the need for callers to implement their own journal undo lookup closure.

It does not make historical undo available if the journal has been pruned or the requested block was never recorded with undo data. It also does not load replacement block bodies: the caller-supplied connector still must retrieve each body and run `validate_and_connect_block` (or an equivalent full contextual validator) against the staged state.
