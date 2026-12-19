# Coinbase extra-nonce and mining-template decision record

**Status: launch blocker.** The approved v1 consensus spec deliberately leaves the committed coinbase extra-nonce format unresolved. The current miner can scan a bounded range of the 64-bit header nonce, but the repository does not yet define a consensus-safe way to create a new Merkle root when that nonce space is exhausted.

## Current behavior observed

- `src/coinbase_builder.rs` constructs a version-1 coinbase with the reserved null outpoint, one payout output, and **empty unlocking data**. It derives the reward from validated cumulative subsidy and fees and computes the unsigned TxId.
- The approved TxId excludes all coinbase unlocking data. The Merkle root therefore does not change when only that data changes.
- `src/mining_template.rs` derives the parent, candidate height, branch-specific RandomX key, target, timestamp validity, TxIds, and Merkle root. It initializes the header nonce to zero.
- The header is 116 bytes and carries a 64-bit nonce. `MiningJob` advances a shared nonce cursor through disjoint scan batches; it reports nonce-space exhaustion rather than wrapping.
- `src/mining_service.rs` selects mempool transactions, builds the coinbase, constructs the template, and retains the exact transaction body for candidate acceptance.
- `src/work_protocol.rs` transports a work snapshot and candidate header/digest. It is serialization only, not authentication or consensus validation.
- Candidate acceptance recomputes proof of work and revalidates the full block through chainstate. The miner cannot substitute a different transaction body for the retained job body in the NodeRuntime path.

## Consensus rule that remains unresolved

The approved spec states that changing only coinbase unlocking data cannot alter TxId or the Merkle root. It requires a consensus-defined committed coinbase extra-nonce field/encoding, or another explicitly committed template mutation, before production mining can safely roll over the header nonce space.

No such committed format is currently defined by the spec or implemented by the coinbase builder. Empty unlocking data is a construction default, not an approved final coinbase wire format.

## Proposed v1 format

A concrete owner-approval proposal is documented in [`v1-coinbase-extra-nonce-approval-proposal.md`](v1-coinbase-extra-nonce-approval-proposal.md). It uses a dedicated second zero-value OP_RETURN output to commit a node-owned 64-bit extra nonce into the unsigned TxId/Merkle path. This remains a proposal, not an approved consensus rule.

## Decisions required before freezing the profile

1. **Commitment location:** choose the exact coinbase field that carries the extra nonce. The commitment must affect the unsigned transaction encoding and therefore TxId/Merkle root, or use another explicitly specified committed field. Merely changing unlocking data is invalid.
2. **Canonical encoding:** specify a unique byte-level format, version/tag, length, byte order, allowed range, and parsing/rejection rules. Define the initial value and increment behavior.
3. **Miner ownership:** define who allocates extra-nonce values when several local or remote workers share one template. Values must not collide within a job/template; concurrency and restart behavior must be specified.
4. **Rollover procedure:** specify when the node rebuilds the coinbase, recomputes TxId and Merkle root, issues a new job ID, and invalidates old work after header nonce exhaustion. Do not silently wrap either nonce counter.
5. **Commitment and validation:** specify how block validation checks the committed format and how coinbase unlocking data remains separately bounded. The same canonical transaction encoding must be used by TxId, AuthId, merkle construction, relay, storage, and mining.
6. **Resource limits:** include maximum extra-nonce bytes in the final coinbase/transaction resource budget and benchmark worst-case template rebuild cost.
7. **Compatibility/versioning:** specify activation height/profile version and ensure old/new formats cannot be confused across networks or forks.
8. **Known-answer vectors:** publish exact coinbase bytes, unsigned encoding, TxId, AuthId, Merkle root, and header bytes for initial, incremented, maximum, malformed, and rollover cases. Independent implementations must reproduce them byte-for-byte.

## Required implementation boundary

After the rule is approved, one trusted node-side coinbase/template builder must own extra-nonce mutation. A miner should receive immutable work snapshots and return only a candidate header/digest tied to the active job. On exhaustion, the node must atomically retire the old job, create a uniquely committed template, recompute its TxId/Merkle root, and publish a strictly newer job ID. Stale candidates must remain rejected.

The production acceptance path must parse and validate the committed coinbase format independently; it must not trust a miner's assertion that an extra nonce was encoded correctly. All candidate blocks must still pass complete transaction, reward, timestamp, difficulty, RandomX, and chainstate validation.

## Freeze gate

Do not enable production mining or declare the consensus profile complete until the owner approves the exact committed extra-nonce format and rollover rules, independent vectors pass, and the node's builder/validator enforce the same canonical encoding. The existing shared header-nonce cursor is useful bounded scanning infrastructure, but it is not a substitute for the missing committed coinbase mutation rule.
