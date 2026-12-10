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
