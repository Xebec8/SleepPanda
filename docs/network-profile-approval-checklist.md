# Network profile approval checklist

**Purpose:** one consolidated sign-off list for freezing the SleepPanda v1 network profile.
**Status:** pending owner decisions. This document records no new consensus choices and does not authorize a launch profile.

Use the linked decision records for technical detail. Resolve these grouped decisions once, then encode the approved result in a canonical, versioned profile rather than scattering defaults through the daemon.

## A. Network identity and genesis

- [x] Canonical genesis manifest format approved: one deterministic UTF-8 JSON file per network at `networks/<network>/genesis-v1.json`; schema version 1, lowercase hex byte strings, unsigned decimal integers, explicit null/unresolved fields for drafts, strict rejection of unknown/noncanonical fields, and no production loading until complete and independently verified.


- [x] Assign three distinct fixed 16-byte transaction-signature network IDs and distinct 4-byte P2P magic values (owner-approved 2026-12-19; exact constants and one-time derivation are in `network-id-assignment-record.md`).
- [ ] Bind each approved network ID and magic to its canonical genesis identifier, profile version, and activation policy; publish independent positive/negative cross-network signing and handshake vectors.
- [x] Zero spendable genesis allocation approved for mainnet, testnet, and regtest; genesis adds zero to cumulative subsidy issuance and the ordinary 50 SPND initial subsidy begins at height 1.
- [x] Genesis transaction structure and exact bytes approved: exactly one coinbase transaction with one zero-value output using the one-byte `OP_RETURN` (`6a`) script, and no additional transactions.
- [x] Fixed genesis timestamps approved: mainnet `1798761600`, testnet `1798761601`, regtest `1798761602` (UTC 2027-01-01 00:00:00/01/02).
- [x] Target policy approved: benchmark-calibrated mainnet/testnet targets for a 60-second interval; maximum 256-bit target reserved for regtest local mining only.
- [x] Genesis nonce-search procedure approved: start at zero, scan unsigned 64-bit nonce values in ascending order, select the first valid digest, never wrap or silently mutate another header field.
- [ ] Benchmark and independently review numeric mainnet/testnet targets/PoW limits; reproduce the approved canonical genesis coinbase bytes and TxId; run the approved nonce search and independently reproduce genesis hashes.
- [ ] Verify genesis and cross-network signing vectors independently.

Decision records: `network-id-assignment-record.md`, `genesis-profile-decision-record.md`.


- [x] Genesis RandomX key rule approved: SHA-256 of the exact NUL-terminated domain `SleepPanda/RandomX/genesis-key/v1` concatenated with the network's 16-byte signing ID; raw 32-byte digest used as key. Ordinary candidate keys remain raw scheduled-ancestor block IDs.

## B. Proof of work and difficulty

- [x] Core RandomX v1 profile approved on 2026-12-19: v2.0.1 commit `aaafe71322df6602c21a5c72937ac284724ae561`; exact 116-byte header input; raw 32-byte ancestor block ID key; 2,048-block epochs; 64-block activation lag; candidate-parent-branch selection; light/full-memory modes permitted only with byte-identical outputs; initialization/execution failure rejects validation and never falls back to another algorithm.
- [ ] Publish independent header/RandomX/key-epoch/fork vectors; verify light/full equivalence across Linux, macOS, Windows; document reproducible builds and complete independent review.
- [x] Difficulty: Option A approved on 2026-12-19; 2,016-block boundaries, 60-second spacing, 120,960-second denominator, [30,240, 483,840] clamp, floor division, zero-result rejection, no early retarget, missing-history rejection, exact-parent-branch sampling, and nondecreasing timestamps across every adjacent sampled block are normative v1 rules.
- [x] Regression coverage pins the first two retarget boundaries and exercises distinct results on a fork-specific boundary.
- [ ] Publish independent difficulty vectors.
- [ ] Publish independent header-hash, RandomX, key-epoch-boundary, and retarget-boundary vectors across supported platforms.

Decision records: `randomx-profile-decision-record.md`, `difficulty-retarget-proposal.md` (Option A approved; independent vectors remain outstanding).

## C. Transaction validity and mining

- [x] Approve v1 ordinary spend template: exact 48-byte `SPND/Ed25519/v1\0` + raw Ed25519 public key locking script; exact 64-byte canonical Ed25519 signature; network-bound SIGHASH_ALL preimage with exact fields in Section 14; unsupported scripts fail closed; no general script VM (owner-approved 2026-12-19).
- [x] Approve canonical genesis coinbase encoding: version 1; one null-outpoint input with empty unlocking data and final sequence; one zero-value output with exact one-byte `OP_RETURN` (`6a`) script; lock time zero; no other genesis transactions. Ordinary spend-template rules are approved in Section 14; implementation and independent vectors remain open.
- [ ] Implement and independently verify complete block-validation composition: derive TxIds/Merkle roots internally and atomically apply branch-specific UTXO, maturity, signature, fee, and reward rules.
- [x] Approve committed coinbase extra-nonce encoding and rollover: output 1 is a zero-value 26-byte `6a18` + `SPND/CBExtra/v1\0` + little-endian u64 commitment; node-owned checked counter, immutable worker jobs, checked rollover, no wrap, and restart invalidation (owner-approved 2026-12-19).
- [ ] Implement and independently vector-test the approved extra-nonce format/rollover; fix coinbase-data size with the benchmarked resource package; publish positive/negative authorization, issuance, fee, and mining vectors.

Decision records: `transaction-script-validation-decision-record.md`, `coinbase-extra-nonce-decision-record.md`.



## Owner approval proposal

The v1-from-genesis activation, fixed-height future deployments, fail-closed unknown-version handling, peer compatibility, and profile-bound storage refusal policy is approved; implementation and independent vectors remain open. See `consensus-activation-versioning-decision-record.md`.

## D. Activation, compatibility, and persistence

- [x] Approve v1 activation/compatibility policy: v1 from genesis; future changes require a separately reviewed network-specific fixed-height deployment (or explicit reviewed alternative); branch-specific transition semantics; unknown versions fail closed; peers cannot select local rules; chainstate bound to profile fingerprint/schema with mismatch refusal and no v1 automatic migration (owner-approved 2026-12-19).
- [ ] Implement canonical profile fingerprint/schema binding and startup mismatch refusal; publish network/version separation and transition compatibility vectors.
- [ ] Document and independently review any future migration, backup, restore, and rollback procedure before introducing it.

Decision record: `consensus-activation-versioning-decision-record.md`.

## E. Resource limits and operational budgets

- [ ] Benchmark and approve the six variable v1 consensus limits on documented reference hardware: serialized block bytes, serialized transaction bytes, transactions per block, inputs per transaction, outputs per transaction, and maximum serialized coinbase-transaction bytes. The approved v1 spend template fixes ordinary locking-script and unlocking-data maxima at 48 and 64 bytes respectively; include them in the eight-limit profile package without treating them as benchmark-selected values.
- [ ] Separately approve operational budgets: total/per-peer memory and queues, peer/rate limits, in-flight requests, CPU/validation concurrency, disk/recovery limits, and logging/metrics retention.
- [ ] Keep test fixture values, peer framing caps, and local storage safety caps distinct from consensus validity limits.

Source baseline: Section 9 of `consensus-v1-spec.md`; implementation inventory in `network-profile-blockers.md`.

## F. Independent verification and release gate

- [ ] Produce reproducible manifests and independent vectors for genesis, header hashing, PoW, difficulty, network separation, transaction authorization, issuance, cumulative work, and reorganization.
- [ ] Obtain independent consensus/security review and resolve all findings.
- [ ] Only then publish immutable mainnet/testnet/regtest profile artifacts and allow the daemon to select them.

The genesis coinbase's exact structural encoding, ordinary spend-template policy, committed mining extra-nonce format, and activation/compatibility policy are approved. Their production implementation and independent vectors remain open.

## Completion rule

Step 2 of the daemon roadmap is complete only when sections A–F are approved, implemented as a canonical immutable profile, and independently verified. Documentation-only checkmarks or prototype/test constants do not satisfy this gate.

No local tests, benchmarks, cross-platform equivalence runs, or independent review are claimed by this checklist. The eight numeric consensus resource limits remain unselected; see `v1-consensus-resource-limit-calibration-protocol.md`.
