# Atomic reorganization journal transition

**Status:** the version-2 transition metadata now has a `Reorganization` kind (kind byte 3). This permits one journal record to describe replacing the prior active tip with the final tip of a different validated branch.

## Record semantics

A reorganization record contains:

- the exact prior active tip;
- the next monotonically increasing journal sequence;
- `transition_parent_hash` set to the common-ancestor block hash;
- the resulting active tip metadata;
- one complete UTXO after-image;
- the undo payload associated with the resulting active tip.

The existing `ChainstateV2Record` envelope and `UtxoStore::append_v2_record` can encode, validate, sync, and recover this as one frame. Recovery therefore sees either the prior complete record or the complete reorganization record, rather than an intermediate sequence of disconnect/connect states.

## Validation boundary

The transition codec checks sequence continuity, exact prior-tip identity, nonzero common-ancestor hash, and that the resulting tip differs from the previous tip. It intentionally does not validate ancestry, height relationship, cumulative work, subsidy, or block contents. Those checks must be performed by the reorganization executor before constructing the record.

The caller must stage the complete UTXO state without mutating the published set, encode the final snapshot and resulting tip's undo payload, append the single v2 record, and only then publish the staged in-memory UTXO set and active tip. If append/sync reports an I/O error, commit status may be uncertain; restart recovery is authoritative.

## Still not implemented

- Reorganization executor that loads undo for each disconnected block and validates/replays each replacement block against staged state.
- Cross-check that the declared common ancestor is on both exact branches and that the plan matches the journal transition.
- Single-writer orchestration covering both UTXO and active-tip publication.
- Crash-injection tests at write, sync, restart recovery, and in-memory publication boundaries.
- A migration/activation policy for existing journal formats.

This is a journal schema capability, not yet a working reorganization implementation or a launch-ready durability guarantee.
