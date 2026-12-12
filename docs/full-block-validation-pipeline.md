# Full Block Validation Pipeline — Design Draft

**Status:** engineering design only; not a frozen consensus specification.

This document maps the existing SleepPanda primitives into the validation boundary required before a node may accept a block, update its active UTXO state, or publish mining work. It intentionally does not invent unresolved consensus rules.

## 1. Current building blocks

The feature branch currently contains:

- `BlockHeader` and its canonical 116-byte encoding in `src/header.rs`.
- Branch-specific expected-target calculation in `src/difficulty.rs`, backed by `BranchBlockIndex` in `src/block_index.rs`.
- Branch-aware median-time-past and future-time validation in `src/timestamp.rs`.
- RandomX key-block ancestor selection in `src/block_index.rs` / `src/randomx_schedule.rs`.
- Node-side candidate PoW recomputation in `src/candidate_validation.rs`.
- Canonical transaction data in `src/transaction.rs`, and the approved TxId/AuthId/public-key-hash primitives in `src/transaction_hash.rs`.
- Ed25519 v1 single-key authorization checks in `src/spend_validation.rs`.
- Subsidy and fee-aware reward bounds in `src/lib.rs` and `src/reward.rs`.
- Atomic UTXO block state transitions and undo records in `src/utxo.rs`.
- Chainstate journal transition metadata in `src/chainstate_transition.rs`.

These modules are useful primitives, but their documentation correctly says they are not yet a complete block-consensus path.

## 2. Required validation sequence

A future `validate_block` entry point should execute the following stages against trusted local configuration and a known parent branch.

### A. Bounded decoding and structural checks

1. Decode the header and all transactions using explicit network-configured byte, count, and script limits.
2. Reject truncated, trailing, non-canonical, or oversized encodings.
3. Require the supported header and transaction versions.
4. Require exactly one coinbase/reward transaction in the position defined by the final protocol.
5. Reject duplicate transaction identifiers within the block and duplicate created outpoints.

**Not implemented:** a complete block wire type/decoder, a coinbase transaction representation, and frozen network resource limits.

### B. Parent and header context

1. Resolve `previous_block_hash` to a previously fully validated block on the candidate's parent branch.
2. Derive candidate height as parent height plus one, with checked arithmetic.
3. Derive the expected target from that exact branch using `expected_target_for_candidate_branch`; never trust the target supplied by the miner.
4. Check header version and timestamp rules.
5. Resolve the RandomX key block from the candidate's parent branch using the configured key schedule.

The timestamp primitive now enforces the approved draft policy: candidate time must be strictly greater than the median of up to the previous eleven timestamps on the exact parent branch, and no more than two hours ahead of the caller-supplied adjusted node clock. The adjusted clock must be local trusted time, not peer input. Genesis timestamp validation remains a separate network-configuration check.

### C. Proof of work

1. Validate the header target against the branch-derived expected target and network proof-of-work limit.
2. Serialize the canonical header.
3. Derive the RandomX key from the validated ancestor block identifier according to the final key schedule.
4. Recompute the RandomX digest locally.
5. Require the digest to satisfy the header target.

The miner-candidate validator is not a replacement for this stage: it checks a response against a node-issued work snapshot. Full block acceptance must validate the received block independently against current chain context.

### D. Transaction commitments and identifiers

1. Recompute each transaction's TxId from the canonical unsigned encoding.
2. Recompute AuthId where required by the protocol.
3. Recompute the block transaction commitment and compare it to `transaction_merkle_root`.

**Not implemented:** block identifier hashing, transaction Merkle-tree construction, duplicate-leaf rules, and the exact commitment treatment of the coinbase transaction. The approved hash-suite decision explicitly deferred block/Merkle hashing, so these must be decided before a production block validator can be completed.

### E. Ordered transaction and UTXO validation

1. Begin from a read-only snapshot of the parent block's UTXO state.
2. Process ordinary transactions in block order. Resolve every input from the evolving staged state, reject duplicate/missing inputs, verify the exact supported locking template and Ed25519 signature using the locally configured network ID, and enforce value conservation.
3. Permit a transaction to spend an output created by an earlier transaction in the same block only if the final protocol allows this; do not permit spending a later transaction's output.
4. Enforce transaction-level and block-level uniqueness, size limits, and all final lock-time/sequence rules.
5. Accumulate fees using checked arithmetic.
6. Validate coinbase structure and calculate its output total.
7. Require claimed coinbase value to be no greater than the next subsidy plus independently calculated valid fees.
8. Update cumulative subsidy issuance by the subsidy actually issued, not by fees or the full reward output total.

The existing `apply_block` helper is an atomic UTXO state-transition primitive, but it does not verify signatures, transaction identifiers, coinbase structure, or header commitments. The future block validator must perform those checks before committing its staged state. It must also ensure the authorization checks and state transition observe the same ordered UTXO view; validating all signatures against only the original parent snapshot would incorrectly reject valid intra-block spends (or validate against stale outputs).

**Not implemented/frozen:** coinbase input encoding and uniqueness, coinbase maturity, lock-time/sequence semantics, transaction finality rules, and whether same-block ancestor spends are permitted.

### F. Atomic acceptance and persistence

Only after every preceding stage succeeds:

1. Commit the staged UTXO state and its undo record atomically.
2. Insert the block metadata into `BranchBlockIndex` only after full validation.
3. Persist the active-tip transition and UTXO changes through the chainstate journal.
4. Publish new mining work only from the newly accepted tip and trusted consensus configuration.

On any failure, the parent UTXO state, active tip, and published work must remain unchanged. The durable journal and in-memory tip/index must have a clearly defined crash-recovery ordering.

## 3. Consensus decisions required before implementation

These are protocol decisions, not implementation details to guess:

| Area | Required decision |
|---|---|
| Block commitment | Block ID hash, Merkle hash, tree shape, odd-leaf rule, coinbase commitment treatment |
| Coinbase | Special input/outpoint encoding, required position/count, allowed outputs, maturity |
| Time | Median-time-past window, future-time limit, genesis time, timestamp monotonicity policy |
| Transactions | Final lock-time/sequence semantics, same-block spend policy, duplicate TxId policy |
| Limits | Maximum block bytes/weight, transaction bytes, counts, script sizes, and per-field bounds |
| Network | Frozen network ID and trusted configuration/version activation rules |
| Issuance | Exact cumulative-subsidy accounting source and overflow behavior at the hard cap |
| Reorganizations | Fork-choice rule, maximum reorg/resource policy, and atomic disconnect/connect persistence |

The existing draft's 2,016-block retarget cadence, 60-second target spacing, and proposed PoW limit still require final consensus review. In particular, the first retarget's timestamp sampling convention must be frozen and tested before activation.

## 4. Implementation plan after decisions are frozen

1. Add canonical block/coinbase data types and bounded decoding.
2. Approve and implement block ID and Merkle commitment rules with independent known-answer vectors.
3. Freeze timestamp, finality, coinbase, and resource-limit parameters in a versioned network configuration.
4. Implement a pure contextual validator that returns validated transaction IDs, fees, subsidy delta, expected target, RandomX key, and a validated block summary without mutating active state.
5. Implement an atomic staged-state application path that verifies each transaction against the evolving staged UTXO view and produces undo data.
6. Connect validated metadata and UTXO changes to fork-choice and durable chainstate transitions.
7. Add adversarial tests, property tests, fuzz targets, and reorganization/crash-recovery tests before treating the node as usable.

## 5. Safety boundary

No peer-provided target, RandomX key, network ID, transaction ID, fee total, cumulative subsidy, or validation result is authoritative. These values must be recomputed from canonical bytes, trusted local network configuration, and the exact validated parent branch.

Until this pipeline exists and is independently reviewed, SleepPanda remains a prototype. The current mining CLI and work protocol must not be presented as a production-ready network miner or node.

## Implemented transaction-stage composition

The feature branch now includes:

- `src/block_transactions.rs`: checks nonempty transaction lists, exactly one first-position coinbase with the reserved null outpoint, and v1 ordinary-transaction input/output, lock-time, and sequence rules.
- `src/block_transaction_transition.rs`: composes those structural checks with the existing Ed25519 input-authorization primitive and atomic UTXO block transition. It preflights ordinary transactions in block order against a private evolving UTXO copy, allowing later ordinary transactions to spend earlier ordinary outputs while keeping current-block coinbase outputs unavailable. It then applies the existing atomic block transition and returns undo data.

The composition function accepts caller-supplied transaction IDs. The caller remains responsible for deriving those IDs using the approved canonical TxId function. It also does not yet enforce coinbase maturity, block/header/PoW validity, timestamp rules, Merkle-root matching, configured resource limits, or persistent chainstate atomicity. It is a transaction-stage building block, not full block acceptance.

## Coinbase-origin metadata and maturity integration

UTXO entries now carry optional trusted `CoinbaseOrigin { block_hash, height }` metadata. The contextual block-connect API tags newly created coinbase outputs with the candidate block's origin. The contextual transaction transition checks every spent coinbase output against the exact candidate-parent branch and enforces the approved 100-block maturity threshold before signature preflight or state mutation.

The metadata is retained in transaction undo records (undo codec version 2) and UTXO snapshots (snapshot format version 2). Both undo and snapshot decoders remain compatible with version 1 records/files. Legacy entries load with an explicit unknown-origin status; the contextual block transition refuses to spend them until the chainstate is rebuilt or otherwise supplied with trusted origin classification. This avoids accidentally treating an old coinbase output as an ordinary mature output. New snapshots preserve both known and unknown status across restart.

The maturity-aware entry point is `apply_validated_block_transactions_with_context`. Callers must supply a trusted branch index containing only fully validated ancestors, plus the actual candidate hash and height. The older context-free transition remains available for low-level tests/prototyping and does not enforce maturity; production block acceptance must use the contextual entry point. Full block validation and persistent chainstate transaction integration remain incomplete.


## Implemented timestamp validation primitive

`src/timestamp.rs` adds `median_time_past` and `validate_candidate_timestamp`. The median is calculated from up to eleven ancestors resolved from the exact candidate-parent branch. Candidate height must equal parent height plus one. The candidate timestamp must be strictly greater than the median and must not exceed adjusted node time plus two hours (with saturating arithmetic at the integer boundary).

This is a reusable consensus primitive, not yet wired into a single full-block acceptance function. The caller remains responsible for obtaining a trustworthy adjusted clock and for validating the configured genesis timestamp.


## Contextual block validation orchestrator

`src/block_validation.rs` now provides `validate_and_connect_block`, the first end-to-end orchestration function over the existing consensus primitives. It checks the supported header version and parent, derives candidate height, enforces branch median-time-past and future-time bounds, independently derives the expected target, computes canonical TxIds, checks the transaction Merkle root, selects the RandomX key block from the exact parent branch, recomputes the RandomX digest over the serialized header, and finally invokes the maturity-aware atomic transaction transition.

The returned RandomX digest is the candidate block identifier. On success, the function returns the candidate height, verified fees, and undo record. It deliberately does not insert the candidate into `BranchBlockIndex`: the caller must durably commit the chainstate transition and undo data, then index the block as validated. The caller supplies trusted network parameters, adjusted time, and the network identifier. The subsidy already issued is derived from the validated parent record in the branch index, so a caller cannot choose a more generous reward limit.

This is an initial orchestration layer, not launch-ready consensus. Numeric network parameters and transaction resource limits remain unfrozen; persistence and block-index updates are not yet one crash-atomic operation; no complete block serialization/size policy or reorganization manager is included. The RandomX release/key schedule still require independent consensus review and cross-platform validation.


## Durable active-tip block connection

`validate_connect_and_commit_block` is now wired to the mixed-format version-2 journal path. A new journal must first be initialized explicitly with `ChainstateJournal::initialize_v2_checkpoint`, recording the trusted genesis tip and initial UTXO snapshot as sequence zero. The block-connection path then verifies that the supplied in-memory UTXO set and parent metadata match the recovered active tip, validates the candidate on a private UTXO copy, calculates the actually issued subsidy as the coinbase output total less fees (floored at zero), and prepares a cloned branch index. It appends a version-2 `Connect` transition with the full UTXO after-image and serialized undo record through `ChainstateJournal::append_block_commit_v2`. The append revalidates the expected sequence and previous tip under the journal writer lock, so a competing writer cannot append a stale connection. Only after the durable append succeeds are the caller's UTXO set and branch index replaced.

The mixed reader preserves compatibility with existing v1 history and allows a v2 connect to follow a recovered v1 tip. New chains should start with the explicit v2 genesis checkpoint; a missing checkpoint is rejected rather than implicitly treating the first block as genesis. This API is for a single active-chain writer and only extends the journal's current tip; it does not commit side branches or perform reorganization. A crash after the journal sync but before in-memory publication is recoverable by loading the journal's latest after-image and rebuilding the index. Snapshot checksum remains an accidental-corruption check, not cryptographic authentication.
