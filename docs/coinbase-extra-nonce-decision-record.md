# Coinbase extra-nonce and mining-template decision record

**Status: format approved; implementation and verification remain launch blockers.** The approved v1 consensus spec deliberately leaves the committed coinbase extra-nonce format unresolved. The current miner can scan a bounded range of the 64-bit header nonce, but the repository does not yet define a consensus-safe way to create a new Merkle root when that nonce space is exhausted.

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

## Approved v1 format

A concrete owner-approval proposal is documented in [`v1-coinbase-extra-nonce-approval-proposal.md`](v1-coinbase-extra-nonce-approval-proposal.md). It uses a dedicated second zero-value OP_RETURN output to commit a node-owned 64-bit extra nonce into the unsigned TxId/Merkle path. The project owner approved this exact format and rollover policy on 2026-12-19.

## Remaining implementation and verification gates

1. Implement canonical construction and strict validation of the 26-byte output-1 commitment; exclude it from UTXO state and spendable reward accounting.
2. Add independent byte/digest vectors for extra-nonce values 0, 1, and `u64::MAX`, plus malformed/missing/duplicate/misplaced commitment cases.
3. Implement checked rollover, monotonically increasing job IDs, stale-job rejection, explicit exhaustion, and restart invalidation.
4. Include the 26-byte script in benchmark-backed transaction/block/coinbase resource limits.
5. Independently verify the format and full mining-template transition path.

## Required implementation boundary

After the rule is approved, one trusted node-side coinbase/template builder must own extra-nonce mutation. A miner should receive immutable work snapshots and return only a candidate header/digest tied to the active job. On exhaustion, the node must atomically retire the old job, create a uniquely committed template, recompute its TxId/Merkle root, and publish a strictly newer job ID. Stale candidates must remain rejected.

The production acceptance path must parse and validate the committed coinbase format independently; it must not trust a miner's assertion that an extra nonce was encoded correctly. All candidate blocks must still pass complete transaction, reward, timestamp, difficulty, RandomX, and chainstate validation.

## Freeze gate

Do not enable production mining or declare the consensus profile complete until the owner approves the exact committed extra-nonce format and rollover rules, independent vectors pass, and the node's builder/validator enforce the same canonical encoding. The existing shared header-nonce cursor is useful bounded scanning infrastructure, but it is not a substitute for the missing committed coinbase mutation rule.
