# Atomic reorganization journal transition

**Status:** the version-2 transition metadata supports a `Reorganization`
kind (kind byte 3), and `ChainstateJournal::commit_reorganization_v2` writes
a fully staged replacement state as one journal record. The node chainstate
now includes the staged executor that prepares and validates that replacement
state before calling the journal commit primitive.

## Commit API

The caller supplies:

- the exact expected active tip and currently published UTXO set;
- the common ancestor's complete tip metadata;
- the replacement branch's resulting tip;
- a fully staged UTXO after-image;
- the undo payload for the resulting tip.

The method acquires the journal's exclusive writer lock, recovers the current
state, checks that the in-memory state matches the journal tip, confirms that
the exact common-ancestor metadata occurs in retained journal history,
serializes the after-image and undo, and appends one synced version-2 record.
It replaces the caller's in-memory UTXO set only after the append succeeds.

The transition records the prior active tip, next journal sequence,
common-ancestor hash, and resulting tip. The mixed-format scanner and recovery
path understand this record.

## Staged execution and trust boundary

`NodeChainstate::reorganize_to` plans the branch switch from the validated
index, acquires the block-store lock before staging, disconnects the old
branch using journaled undo, then loads and decodes each replacement block.
Each replacement block is revalidated against the progressively staged UTXO
state, and the resulting index metadata, cumulative subsidy, and undo data
are derived during replay. Only after the full replacement state is ready does
the executor append the single durable reorganization record. The active
in-memory UTXO set, index, tip, and tip undo are published after that commit.

`reorganize_to_best_work_tip` combines greatest-work indexed-leaf selection
with this execution path. Mining-service wrappers additionally load
transactions from disconnected blocks before the durable commit and reconcile
the mempool only after success.

The journal method itself remains a durable commit primitive, not a validator.
Its caller must provide a correct staged state and exact branch metadata. The
node executor supplies those preconditions by planning from the validated
index and replaying replacement bodies, but correctness still depends on the
index containing only fully validated blocks and on trusted immutable block
storage.

## Error and crash behavior

The active in-memory UTXO set is unchanged if validation or append returns an
error. If the process or storage fails during write/sync, the caller must
treat the result as uncertain and reload through journal recovery after
restart. Recovery accepts an incomplete final frame as a torn tail and rejects
complete corrupt frames. A complete synced reorganization record restores
the replacement snapshot and tip together.

## Remaining work

- Add crash-injection tests for partial write, sync failure, restart recovery,
  and failures during staged disconnect/connect.
- Persist and recover the active block index / branch metadata, not only the
  UTXO after-image and tip; currently the index must be rebuilt from validated
  durable block data.
- Define migration and activation policy for mixed v1/v2 journals.
- Independently review reorganization resource limits and recovery behavior
  before treating the durability path as production-ready.
