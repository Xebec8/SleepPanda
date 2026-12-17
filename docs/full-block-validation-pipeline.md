# Full Block Validation Pipeline

**Status:** contextual block validation, durable active-chain connection, and staged reorganization are implemented as prototype infrastructure. Consensus parameters and several activation policies remain provisional; this document is not a frozen consensus specification or a production-readiness claim.

This document describes the current validation boundary and distinguishes implemented code from decisions and operational hardening that remain open. The principal entry points are `src/block_validation.rs` and `src/node_chainstate.rs`.

## 1. Implemented validation and acceptance path

`validate_and_connect_block` performs contextual validation against the candidate's exact parent branch and a private/evolving UTXO transition. It currently:

1. Requires the supported header version and valid block transaction structure, including the single first-position coinbase form.
2. Resolves the parent from the validated `BranchBlockIndex`, derives height with checked arithmetic, and validates median-time-past and the adjusted-time future bound.
3. Derives the expected target from that parent branch and trusted `BlockValidationParams`; it does not trust a miner-supplied target.
4. Recomputes canonical transaction IDs, constructs the transaction Merkle root, and checks the header commitment.
5. Selects the RandomX key block from the candidate parent's ancestry and recomputes proof of work over the canonical serialized header.
6. Applies the maturity-aware transaction transition, verifying ordinary transaction authorization against the ordered staged UTXO view, calculating fees, and producing undo data.

The returned block hash is the recomputed RandomX digest used as the v1 block identifier. The function updates the supplied UTXO set only after its validation stages succeed, but it does not itself persist the block body, journal the active tip, or insert the accepted block into the branch index.

## 2. Durable active-chain acceptance

The public `validate_store_and_commit_block` path adds bounded block framing/size checks, serializes and persists the immutable block body, and commits the active-chain transition through the v2 chainstate journal. It holds the block-store lock through the journal append, uses the store-then-journal lock order, prepares the index mutation before durable publication, and publishes the caller's UTXO/index state only after the journal commit succeeds.

At the node layer, `NodeChainstate` owns the validated branch index, active tip, UTXO state, block store, and journal. Its admission/recovery paths compose validation, durable storage, and index metadata. Recovery rebuilds the validated index from stored block bodies and journal state rather than trusting peer-provided metadata.

The journal is an active-chain record, not a persistence mechanism for every side branch. Side-branch blocks are stored and validated/indexed separately; they become active only through the reorganization path.

## 3. Reorganization connection

`NodeChainstate::reorganize_to` executes a planned switch to an already indexed branch. It loads replacement bodies from immutable storage, decodes them under configured limits, and revalidates each block against progressively staged UTXO state. Disconnects use recorded undo data. The resulting UTXO/tip/undo transition is committed as one v2 journal reorganization record; in-memory active state is published only after the durable commit.

`reorganize_to_best_work_tip` combines greatest-work leaf selection with execution. Mining-service wrappers preload transactions from disconnected blocks and reconcile the mempool after a successful switch. These are in-process integrations; they do not constitute a remote peer protocol.

## 4. Remaining consensus and operational decisions

The code is an integrated prototype, not a frozen or independently approved network specification. Items still requiring explicit review or implementation include:

| Area | Remaining work |
|---|---|
| Network parameters | Freeze and version the PoW limit, retarget cadence/timespan/factor, timestamp bounds, network ID, and activation rules. |
| RandomX | Independently review the release/key schedule and require cross-platform known-answer and compatibility coverage. |
| Transaction policy | Finalize lock-time/sequence and finality semantics, same-block spend policy, duplicate-identifier policy, and coinbase rules beyond the currently implemented checks. |
| Resource policy | Set production block/transaction/count/script limits and assess aggregate CPU, memory, and storage bounds. |
| Issuance | Independently review subsidy schedule, hard-cap behavior, and cumulative issuance accounting/overflow behavior. |
| Fork choice | Finalize equal-work tie policy, genesis-work treatment, and maximum reorganization depth/resource policy. |
| Persistence | Complete crash-injection testing at body-write, journal-append, and in-memory-publication boundaries; review index rebuild and recovery behavior under corruption and interrupted writes. |
| Deployment | Define network activation/migration procedures and obtain independent consensus and security review before production use. |

The draft's retarget cadence, target spacing, and PoW limit must not be treated as frozen merely because test fixtures currently exercise particular values.

## 5. Safety boundary

All peer- or miner-supplied targets, RandomX keys, transaction identifiers, fee totals, cumulative subsidy values, and validation results are untrusted. Acceptance derives them from canonical data, trusted local configuration, and the exact validated parent branch.

The CLI scanner and worker prototype remain distinct from a production network miner. The in-process node/mining integrations documented elsewhere do not imply that remote transport, authentication, replay protection, job expiry, or rate limiting are implemented.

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
