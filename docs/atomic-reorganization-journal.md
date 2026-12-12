# Atomic reorganization journal transition

**Status:** the version-2 transition metadata supports a `Reorganization` kind (kind byte 3), and `ChainstateJournal::commit_reorganization_v2` now writes a fully staged replacement state as one journal record.

## Commit API

The caller supplies:

- the exact expected active tip and currently published UTXO set;
- the common ancestor's complete tip metadata;
- the replacement branch's resulting tip;
- a fully staged UTXO after-image;
- the undo payload for the resulting tip.

The method acquires the journal's exclusive writer lock, recovers the current state, checks that the in-memory state matches the journal tip, confirms that the exact common-ancestor metadata occurs in retained journal history, serializes the after-image and undo, and appends one synced version-2 record. It replaces the caller's in-memory UTXO set only after the append succeeds.

The transition records the prior active tip, next journal sequence, common-ancestor hash, and resulting tip. The mixed-format scanner and recovery path understand this record.

## Critical trust boundary

This is the durable commit primitive, **not the reorganization executor**. The caller must already have:

1. proven from the validated block index that the common ancestor is on both exact branches;
2. disconnected every old-branch block using its correct undo data;
3. validated and replayed every replacement block against staged UTXO state;
4. calculated the replacement tip's correct cumulative subsidy and undo record.

The journal method cannot independently prove those conditions from its inputs. It checks that the common ancestor's exact metadata appears in retained journal history, but that is not proof of branch ancestry. The supplied staged UTXO state must never be treated as trusted merely because the journal can persist it.

## Error and crash behavior

The active in-memory UTXO set is unchanged if validation or append returns an error. If the process or storage fails during write/sync, the caller must treat the result as uncertain and reload through journal recovery after restart. Recovery accepts an incomplete final frame as a torn tail and rejects complete corrupt frames. A complete synced reorganization record restores the replacement snapshot and tip together.

## Remaining work

- Implement the staged executor that obtains old-branch undo records and replays the target branch using the full block validator. `ChainstateJournal::load_undo_for_tip` now provides the first required primitive: it scans the complete journal under the writer lock, resolves the most recent record for an exact block hash, verifies all supplied tip metadata, and decodes its undo payload. It does not prove branch membership or decide which historical record is appropriate for a given reorg plan.
- Validate common-ancestor ancestry, plan consistency, and cumulative-work superiority before calling the commit API.
- Persist and recover the active block index / branch metadata, not only the UTXO after-image and tip.
- Add crash-injection tests for partial write, sync failure, restart recovery, and failures during staged disconnect/connect.
- Define migration and activation policy for mixed v1/v2 journals.

This is a useful journal-level atomic commit capability, not yet a complete reorganization implementation or launch-ready durability guarantee.
