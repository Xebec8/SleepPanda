# Chainstate disconnect and reorganization design

Status: engineering design draft. This document does not claim that reorganization support is implemented.

## Goals

- Make a block disconnect a durable chainstate transition.
- Preserve an exact, recoverable active tip after every acknowledged transition.
- Allow the active height to decrease while the journal sequence always increases.
- Permit a node to resume a reorganization from a valid intermediate tip after restart.
- Keep block validation and fork-choice decisions outside the storage layer.

## Why the current journal is insufficient

Journal format version 1 accepts only records that extend the previous record by exactly one height and name its block hash as parent. That is correct for a connect-only history but cannot represent a disconnect. Writing an old height into the existing format would be rejected by recovery and must not be attempted.

## Version 2 transition record

A version 2 record will carry:

- monotonically increasing journal sequence;
- transition kind: CONNECT or DISCONNECT;
- previous active tip height and hash;
- resulting active tip height and hash;
- cumulative subsidy issued at the resulting tip;
- complete UTXO after-image;
- typed undo payload for the resulting active tip (empty only at the configured checkpoint/genesis boundary);
- checksum and explicit length limits.

The previous-tip tuple must match the preceding record's resulting-tip tuple. A CONNECT must advance height by one and identify the previous tip hash as its parent. A DISCONNECT must reduce height by one and identify the resulting tip as the disconnected block's parent. Sequence continuity is independent of chain height.

The journal's first record remains a trusted checkpoint boundary. It must not be confused with a block transition.

## Disconnect procedure

1. Recover the latest complete journal state and the history needed to identify the undo record for the parent tip.
2. Verify the caller's requested active block hash equals the recovered tip hash.
3. Decode the active tip's typed undo payload.
4. Apply the undo to a clone of the active UTXO set. The UTXO implementation validates the inverse operation and must leave the original unchanged on failure.
5. Construct a DISCONNECT transition with the previous and resulting tip tuples, parent's cumulative subsidy, resulting UTXO after-image, and the undo payload belonging to the resulting parent tip.
6. Append the complete frame and call `sync_data`.
7. Only after the durable append succeeds, publish the staged UTXO set and resulting tip to in-memory chainstate.

If sync reports an I/O error, the outcome is uncertain. The caller must stop mutating chainstate and use journal recovery as authoritative after restart.

## Reorganization procedure

A chain manager, not the journal, chooses the winning branch and validates candidate blocks.

- Find the common ancestor.
- Disconnect one old-branch block at a time, durably recording each transition.
- Connect one new-branch block at a time, using the normal validation and durable connect path.
- After a crash, recover the last complete transition. The active tip may be the common ancestor or an intermediate point on the new branch; the chain manager can continue from that exact state.

This design deliberately does not promise all-or-nothing atomicity for an entire multi-block reorganization. It promises durable, individually atomic chainstate transitions and restartable progress.

## Compatibility and migration

Version 2 must not silently reinterpret version 1 records. Implementation must either retain a version 1 reader and start a new version 2 journal at an explicit checkpoint, or provide a tested offline migration. Unknown versions and invalid transition metadata are hard recovery errors. Never truncate a complete frame merely because its transition is invalid.

## Required tests before claiming support

- connect A, connect B, disconnect B; recover exact A state and A's undo;
- connect A, connect B, disconnect B, disconnect A; recover checkpoint state;
- disconnect with wrong expected tip hash changes neither memory nor journal;
- invalid/corrupt undo changes neither memory nor journal;
- reject disconnect below checkpoint/genesis;
- reject height/hash mismatch, skipped sequence, and malformed transition kind;
- connect a competing block after disconnect and recover the new branch;
- simulate a torn final disconnect frame and verify recovery retains the preceding tip;
- simulate a complete frame with a bad checksum and verify recovery fails closed;
- inject failures around append and sync; document the uncertain-sync rule;
- crash/restart between each disconnect/connect step of a multi-block reorganization.

## Non-goals and remaining production requirements

This transition journal is still a single-writer full-after-image prototype, not a production database. It needs process locking, bounded checkpoints and log compaction, comprehensive crash fault injection, filesystem/platform durability testing, authenticated block/undo association, chain validation and fork-choice integration, and a reviewed migration strategy. A full reorganization must never be treated as validated merely because the storage layer accepted its state transitions.

## Storage design reference

The design follows the general write-ahead logging principle that durable log records establish recovery order and that rollback itself must be represented durably if recovery can be interrupted. It is intentionally simpler than ARIES and does not claim ARIES guarantees.


## Incremental implementation status

The repository now contains `src/chainstate_transition.rs`, a pure metadata validator for the proposed version-2 transition contract. It models checkpoint, connect, and disconnect records; requires a monotonic journal sequence; validates previous-tip identity, parent-hash linkage, one-block height movement, and subsidy direction. Unit tests cover checkpoint initialization, connect, disconnect, sequence gaps, wrong prior tip, wrong parent hash, height mismatch, and subsidy regression.

This validator is deliberately not yet connected to `ChainstateJournal`. The on-disk journal remains version 1 and connect-only. No durable disconnect API or version-2 journal encoding/recovery is claimed by this increment.


The repository also now contains `src/chainstate_journal_reader.rs`, a read-only mixed-format scanner. It recognizes the legacy `SPNDWAL1` frame and the version-2 `SPNDV2R\0` envelope, validates frame checksums and v1/v2 transition metadata, enforces sequence/tip continuity across format boundaries, and returns the byte offset of an incomplete final frame without mutating the file. Tests cover a v1-to-v2 connect sequence, preservation of legacy bytes, an incomplete v2 tail, and complete v1 checksum corruption.

This is not yet the production `ChainstateJournal::recover` path: it does not decode/apply UTXO snapshots or undo payloads, truncate a torn tail, or append v2 records. The existing journal recovery and append methods remain v1-only.


## Mixed-format recovery API increment

`ChainstateJournal::recover_mixed` now uses the mixed-format scanner to recover the latest v1 or v2 state. The scanner exposes each record's encoded snapshot and undo payload; recovery decodes the final UTXO snapshot and returns the final sequence, tip, subsidy total, and undo payload. It truncates only an incomplete final frame and syncs that truncation. Complete checksum failures, invalid transition metadata, and malformed snapshots fail recovery.

Tests now cover a legacy v1 commit followed by a v2 connect record and recovery of the v2 UTXO state/undo, plus repair of an incomplete final v2 record while retaining the preceding v1 tip.

The older `recover` method remains v1-only for compatibility. The existing append methods still write v1 frames, so they must not be used to append to a journal after v2 transitions. This increment does not yet provide a v2 append API or durable disconnect orchestration.


## Version-2 append and disconnect prototype

`ChainstateJournal::append_v2_record` now validates the next transition against the recovered journal tip, checks snapshot bounds and decodes the UTXO after-image before writing, validates typed undo for Connect records, and rejects undo payloads on Checkpoint/Disconnect records. It appends the encoded v2 frame, calls `sync_data`, and syncs the parent directory when creating a new journal on Unix.

`disconnect_tip_and_commit_v2` verifies that the caller's in-memory UTXO set and expected tip match recovered durable state, decodes the current tip's persisted `BlockUndo`, applies the undo to a staged copy, writes a v2 Disconnect record with the lower-height resulting tip, and publishes the staged UTXOs only after the append sync succeeds. Tests cover successful durable disconnect and wrong-tip rejection without append or in-memory mutation.

This is still a single-writer prototype. It has no cross-process journal lock, no v2 connect-block wrapper, and no injected crash/fault testing around write/sync boundaries. A sync error has an uncertain outcome: recovery remains authoritative. The existing v1 append API must not be used after v2 transitions.


A follow-up correctness fix preserves the undo payload for the *resulting parent tip* in each v2 Disconnect record. This is necessary for multi-block reorganizations: after disconnecting B to A, the new durable record must retain A's undo so A can subsequently be disconnected. Recovery and append validate any non-empty v2 undo payload as a typed `BlockUndo`; checkpoint/disconnect records may have an empty undo only when no prior undo is available (for example, at the retained history boundary). A regression test performs two successive v2 disconnects across a v1/v2 history.


## Journal process lock

All v1/v2 append operations and recovery paths now acquire an exclusive OS file lock on a stable sibling `.lock` file before reading, truncating, or appending the journal. The lock file is deliberately separate from the journal: truncating a torn journal tail does not replace the locked inode/file identity. The lock is held through the journal sync and is released automatically when the handle is dropped. A test checks that a second independently opened handle cannot acquire the lock until the first releases it.

This is an advisory OS lock, not a defense against software that deliberately ignores the lock protocol. It also does not provide multi-host coordination on arbitrary network filesystems. The journal directory and lock file must be on a filesystem whose locking and sync semantics meet the node's durability requirements. File locking relies on Rust's standard-library `File::lock` API (Rust 1.89 or newer). Crash-fault injection and end-to-end multi-process contention tests remain outstanding.


## Recovery fault-boundary tests and disconnect locking

The recovery tests now cut a valid v2 record at every byte boundary after a known durable v1 prefix. For every incomplete prefix, recovery must return the v1 state and truncate exactly to the prior valid boundary. A separate test corrupts a complete v2 record and verifies recovery reports a checksum error without truncating it.

A concurrency review also found a lock gap in the disconnect path: it previously recovered under one lock, released it, then read history and reacquired a lock to append. That allowed another process to change the journal between validation and commit. The path now holds one exclusive lock across recovery, history lookup, undo application, append, and sync by using an internal already-locked append helper. This closes the check-then-append race for cooperating processes.

These are deterministic byte-boundary tests, not power-loss or storage-device fault injection. They validate recovery's parser/truncation policy, but cannot prove filesystem or hardware durability after sudden power failure.


Additional guard: disconnect now locates the original Connect transition for the active tip and requires its recorded `previous_tip` to match the requested parent height, hash, and cumulative subsidy exactly. It also requires that parent to exist in retained journal history. This prevents disconnecting a checkpoint or supplying fabricated parent metadata. The disconnect operation holds one lock from recovery through append/sync, avoiding a check-then-append race with another cooperating process.


## Injected append and sync failures

The journal's v1 and v2 append paths now share a small internal write-and-sync seam. Production uses a normal file handle; unit tests substitute a sink that can stop after a configured byte count or return an injected sync error.

- A partial-write test appends only a prefix of a valid next record, returns an I/O error, reopens through normal recovery, and verifies the previous checkpoint remains active and the torn tail is truncated.
- A sync-error test writes a complete valid frame but makes the sync operation return an error. The test then recovers and observes the complete frame in the current filesystem cache. This demonstrates why the failed call has an uncertain outcome: the caller must not publish success or continue from an assumed tip; recovery determines the state visible after restart.

These tests inject deterministic I/O failures. They do not emulate loss of volatile kernel/device caches or prove power-loss durability. A stronger next layer is a filesystem model that separates volatile and durable bytes and enumerates crash states (for example, a dedicated crash-consistency harness), followed by subprocess-kill tests on supported operating systems.


## Deterministic append power-loss model

A test-only in-memory disk now separates durable journal bytes from a volatile append buffer. The test interrupts writes at every byte boundary and enumerates every prefix of the pending suffix that might reach storage before power loss. It also covers a full frame with a failed sync (where either the old or new complete tip may survive) and a successful sync (where the new complete frame must survive the model's crash).

The model is intentionally narrow: it represents append-only journal contents and prefix/torn-tail persistence. It does not model directory entries, lock-file durability, arbitrary sector reordering, device firmware caches, or platform-specific filesystem guarantees. It is a stronger regression test than injected I/O errors, but not a proof of real-world power-loss safety.


## Forced process-termination recovery test

A subprocess integration-style unit test now exercises the real journal file and recovery path across an OS process boundary. The child appends a checkpoint through the production v2 append API (including its sync), then emits a readiness marker and parks. The parent waits for that marker with a bounded timeout, forcibly terminates and reaps the child, and recovers the same journal in a fresh process context. The acknowledged checkpoint must still be present.

This validates process-kill/restart behavior for a successfully synced record. It does not simulate kernel failure or power loss: the operating system page cache remains alive when only the child process is killed. The deterministic volatile/durable model remains the separate test for modeled power-loss outcomes.
