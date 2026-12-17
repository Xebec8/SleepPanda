# Chainstate Recovery

## Purpose and trust boundary

NodeChainstate::recover_with_consensus reconstructs the in-memory active chainstate and branch index from the immutable block store and the chainstate journal. The journal is the durable active-chain checkpoint; it is not treated as proof that the stored block bodies are valid.

Recovery requires trusted network configuration: the expected genesis identifier, consensus validation parameters, transaction and block decoding limits, network identifier, and a trusted pre-genesis UTXO set. The caller also supplies a dedicated genesis validator. Genesis is an explicit trust anchor; every non-genesis block is passed through the production contextual block validator.

## Recovery sequence

1. Acquire the block-store exclusive lock, then acquire the journal lock. Keep both held while the checkpoint is checked and the block graph is replayed. This follows the same block-store-before-journal lock order used by block admission and reorganization.
2. Scan the mixed-format journal. An incomplete final frame is treated as a torn tail and truncated to the last valid boundary. A complete malformed record, invalid transition chain, or malformed snapshot is an error.
3. Require a durable journal checkpoint. Decode every stored block envelope and build a parent-to-children graph rooted at the configured genesis block. Missing genesis, orphaned stored blocks, invalid envelopes, and undecodable transactions prevent startup.
4. Traverse the linked graph in deterministic child order. For each block, validate against its already-validated parent and the UTXO state for that exact branch. Apply the block transition, then use its undo data to restore the parent state before exploring a sibling branch.
5. Rebuild the in-memory BranchBlockIndex from validator-derived metadata. Stored identifiers and header metadata must agree with the validator result, and children must have the expected parent-derived height.
6. Capture the replayed state at the journal checkpoint's active tip. Require exact agreement on tip hash, height, cumulative subsidy issued, UTXO set, and tip undo data. Only then construct NodeChainstate.

The recovery path validates all linked stored branches, not only the active branch recorded by the journal. This allows side branches and a valid block body written just before a crash to be rediscovered without treating them as active.

## Operational implications

- The branch index is reconstructed in memory; it is not independently persisted. Durable block bodies plus the journal checkpoint are the recovery inputs.
- The journal records the active chainstate transition. Side-branch bodies do not advance the active tip or journal.
- recover_with_consensus receives one adjusted_time value for the recovery pass. The caller is responsible for supplying the node's trusted current adjusted-time input.
- The genesis callback must enforce the network's exact genesis trust-anchor rules and apply its UTXO transition. Descendant validation uses the same contextual RandomX, difficulty, timestamp, Merkle, transaction, and UTXO validation path as live admission.
- Recovery deliberately fails closed on orphaned block files or a checkpoint mismatch. It does not silently discard unexplained durable data or select a different active tip.
- The exclusive locks prevent concurrent block-store or journal writers from changing the inputs during replay. They do not provide a multi-process consensus or peer-network protocol.

## Remaining review

- Add end-to-end crash tests spanning the block-body write, journal append/sync, process restart, and full NodeChainstate recovery boundary. `power_loss_during_reorganization_append_recovers_old_or_new_branch` exercises every partial reorganization-frame write boundary and the fully durable outcome at the journal layer; `reorganize_to_commits_greater_work_branch_and_recovers_from_journal` separately verifies full NodeChainstate recovery after a completed reorganization. These tests do not yet combine an interrupted reorganization append with process restart and `recover_with_consensus`, so they are not a process-level reorganization crash matrix.
- `load_linked_blocks_from_genesis` now checks configurable `BlockStoreRecoveryLimits` before decoding the block graph. Defaults cap the store at 1,000,000 block files and 64 GiB aggregate encoded bytes; boundary tests cover count and byte rejection plus the exact byte-budget boundary. These are broad operational guardrails, not a small-memory guarantee: decoded blocks and graph maps are still held during replay. The limits are configurable through `NodeChainstateConfig.block_store_recovery_limits`, so deployments can tune the aggregate count and encoded-byte budgets for startup replay. The existing lower-level recovery APIs retain the default guardrails when callers do not provide custom limits. Consider traversal/branch-width limits or lower aggregate limits for constrained environments.
- Freeze and independently review network-specific consensus parameters, genesis validation, and the adjusted-time source before production activation.
- Define journal migration and deployment policy, including mixed legacy/version-2 history.
