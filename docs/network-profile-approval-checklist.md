# Network profile approval checklist

**Purpose:** one consolidated sign-off list for freezing the SleepPanda v1 network profile.
**Status:** pending owner decisions. This document records no new consensus choices and does not authorize a launch profile.

Use the linked decision records for technical detail. Resolve these grouped decisions once, then encode the approved result in a canonical, versioned profile rather than scattering defaults through the daemon.

## A. Network identity and genesis

- [ ] Assign three distinct fixed 16-byte transaction-signature network IDs: mainnet, testnet, regtest.
- [ ] Assign distinct P2P network magic values and bind each network ID, magic, genesis identifier, profile version, and activation policy together.
- [ ] Approve each genesis header, timestamp, nonce, transaction set, allocations, and reproducible genesis hash.
- [ ] Verify genesis and cross-network signing vectors independently.

Decision records: `network-id-assignment-record.md`, `genesis-profile-decision-record.md`.

## B. Proof of work and difficulty

- [ ] Approve the exact RandomX upstream revision, build/flag policy, light/full validation behavior, 32-byte key derivation, epoch length, activation lag, and failure semantics.
- [x] Difficulty: Option A approved on 2026-12-19; 2,016-block boundaries, 60-second spacing, 120,960-second denominator, [30,240, 483,840] clamp, floor division, zero-result rejection, no early retarget, missing-history rejection, exact-parent-branch sampling, and nondecreasing timestamps across every adjacent sampled block are normative v1 rules.
- [x] Regression coverage pins the first two retarget boundaries and exercises distinct results on a fork-specific boundary.
- [ ] Publish independent difficulty vectors.
- [ ] Publish independent header-hash, RandomX, key-epoch-boundary, and retarget-boundary vectors across supported platforms.

Decision records: `randomx-profile-decision-record.md`, `difficulty-retarget-proposal.md` (Option A approved; independent vectors remain outstanding).

## C. Transaction validity and mining

- [ ] Approve the v1 locking/unlocking spend template or script language, including unknown-version behavior and execution/resource limits.
- [ ] Confirm the complete block-validation composition derives TxIds/Merkle roots itself and atomically applies branch-specific UTXO, maturity, signature, fee, and reward rules.
- [ ] Define the committed coinbase extra-nonce/template mutation encoding and rollover behavior.
- [ ] Fix coinbase-data size together with the extra-nonce format; publish positive/negative authorization, issuance, fee, and mining vectors.

Decision records: `transaction-script-validation-decision-record.md`, `coinbase-extra-nonce-decision-record.md`.

## D. Activation, compatibility, and persistence

- [ ] Approve v1 genesis activation and the future consensus upgrade mechanism, transition boundary semantics, and fork behavior.
- [ ] Define old/new node compatibility, unsupported-version handling, downgrade behavior, peer relay policy, and signature/script domain evolution.
- [ ] Bind a profile/schema identifier to persisted chainstate; define mismatch refusal, migration, backup, and rollback behavior.

Decision record: `consensus-activation-versioning-decision-record.md`.

## E. Resource limits and operational budgets

- [ ] Benchmark and approve the seven v1 consensus limits on documented modest reference hardware: serialized block bytes, serialized transaction bytes, transactions per block, inputs per transaction, outputs per transaction, locking-script bytes, unlocking-data bytes, and coinbase-data bytes.
- [ ] Separately approve operational budgets: total/per-peer memory and queues, peer/rate limits, in-flight requests, CPU/validation concurrency, disk/recovery limits, and logging/metrics retention.
- [ ] Keep test fixture values, peer framing caps, and local storage safety caps distinct from consensus validity limits.

Source baseline: Section 9 of `consensus-v1-spec.md`; implementation inventory in `network-profile-blockers.md`.

## F. Independent verification and release gate

- [ ] Produce reproducible manifests and independent vectors for genesis, header hashing, PoW, difficulty, network separation, transaction authorization, issuance, cumulative work, and reorganization.
- [ ] Obtain independent consensus/security review and resolve all findings.
- [ ] Only then publish immutable mainnet/testnet/regtest profile artifacts and allow the daemon to select them.

## Completion rule

Step 2 of the daemon roadmap is complete only when sections A–F are approved, implemented as a canonical immutable profile, and independently verified. Documentation-only checkmarks or prototype/test constants do not satisfy this gate.

No local tests, benchmarks, cross-platform equivalence runs, or independent review are claimed by this checklist.
