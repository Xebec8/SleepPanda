# Node-owned active mining work registry (prototype)

The first candidate-validation helper accepted an explicit work snapshot from its
caller. That is useful for isolated validation, but it leaves job lifecycle and
stale-work policy to every caller. The node-owned registry in
`src/work_registry.rs` provides one shared active snapshot boundary.

## Behaviour

- The node's template builder publishes a work snapshot after deriving its
  parent, RandomX key, expected target, and header fields from validated chain
  state.
- Only one snapshot is active. Publishing a newer job replaces the old one.
- Job IDs must increase strictly. The last ID is retained across invalidation
  so an invalidated ID cannot immediately be replayed.
- A parent-tip change or shutdown invalidates active work.
- Candidate validation always uses the currently active snapshot and
  independently recomputes the proof-of-work digest.
- A candidate for an old, unknown, or invalidated job is rejected.

## Integration boundary

The registry does not construct consensus work itself. Its `publish` method
must remain reachable only from trusted node code, never from miner input or an
unauthenticated network peer. The node still needs a consensus-derived template
builder, job-ID persistence/session strategy, transport and authenticated
sessions, and a complete block-body submission path.

A successful header-candidate check is not block acceptance. The node must
validate the full block, transactions, reward, UTXO transition, timestamps,
parent, expected difficulty, and chain-selection rules before changing
chainstate. This remains experimental infrastructure, not a public mining API.
