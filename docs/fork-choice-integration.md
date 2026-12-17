# Fork choice integrated with reorganization planning

**Status:** read-only fork-choice selection and durable execution are implemented
for branches already present in the validated chainstate index.

## Selection and planning

`select_and_plan_reorganization` evaluates the active tip and supplied
candidate tips using cumulative chainwork. `NodeChainstate::select_reorganization`
provides the explicit-candidate form, while
`NodeChainstate::best_indexed_reorganization` considers every indexed leaf.
Both return the selected tip and an ordered disconnect/connect plan without
mutating active state.

`NodeChainstate::reorganize_to` executes a plan to a specified indexed tip.
`reorganize_to_best_work_tip` selects the greatest-work indexed leaf and
executes the switch when it differs from the active tip. The execution path
loads stored block bodies, decodes and revalidates replacement-branch blocks
against progressively staged UTXO state, then commits the resulting UTXO
after-image, tip metadata, and undo information through one version-2 journal
reorganization record. In-memory index, active tip, and tip undo are published
only after durable commit succeeds.

The mining-service wrappers can also reconcile the mempool. They preload
transactions from disconnected blocks before the durable switch, then rebuild
the pool against the new active UTXO state.

## Tie handling

For equal cumulative work, the planner uses lexicographically smaller block
hash as a deterministic local tie-break. This is not a consensus rule and does
not guarantee that nodes with different candidate sets select the same tip.
A later branch with strictly greater cumulative work supersedes the tie.

## Trust boundary

Every candidate tip and all of its ancestors must already have passed full
block validation before being inserted into the branch index. Fork choice
recalculates work from indexed targets; it does not independently verify PoW
or admit untrusted blocks. Reorganization execution does re-read and
revalidate replacement block bodies against the staged UTXO state before
committing the new active state.

## Remaining requirements

- Finalize the genesis-work convention and deterministic equal-work tie policy
  as explicit network/consensus behavior.
- Persist and recover the active block index / branch metadata; the journal
  stores active-tip and UTXO transitions, while the in-memory index is rebuilt
  from validated durable block data.
- Add crash-injection tests for partial write, sync failure, restart recovery,
  and failures during staged disconnect/connect.
- Complete independent review of network parameters and reorganization
  resource limits.
