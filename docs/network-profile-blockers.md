# Frozen network profile: parameter inventory and blockers

**Status: no launchable network profile exists.** The approved v1 design baseline is `docs/consensus-v1-spec.md`. It records the project-approved consensus design, but explicitly leaves several launch parameters and engineering gates unresolved. This inventory distinguishes that baseline from implemented code, test fixtures, and final network settings.

## Parameters and candidate behavior found in source

| Area | Existing source value or behavior | Readiness |
|---|---|---|
| Network identity | `src/signing.rs` uses a 16-byte signing ID; the owner approved fixed signing IDs and separate 4-byte P2P magic values for mainnet, testnet, and regtest on 2026-12-19. | Exact constants are recorded in the consensus spec and network-ID decision record. Genesis/profile binding and independent cross-network signing/handshake vectors remain launch gates. |
| Genesis | Chainstate opening requires a caller-supplied 32-byte genesis block hash; genesis validation is delegated to a caller callback. Owner-approved zero spendable genesis allocation and transaction structure (one coinbase, one zero-value provably unspendable output, no additional transactions); height 1 begins the normal 50 SPND initial subsidy schedule. | Exact genesis coinbase serialization and OP_RETURN script bytes are approved in the consensus spec. Regtest's maximum 256-bit target and ascending non-wrapping nonce-search procedure are approved; its nonce-0 header/digest/block ID are independently reproduced by the network-vector CI job. Mainnet/testnet numeric targets, generated nonces, and independently reproducible genesis identifiers remain undefined. Fixed genesis timestamps are approved: mainnet `1798761600`, testnet `1798761601`, regtest `1798761602`. |
| Proof of work | Contextual validation accepts a caller-supplied PoW engine and network limit; block ID is the RandomX digest of the 116-byte header per the design baseline. | Owner-approved policy reserves `ff…ff` for regtest only; mainnet/testnet targets and PoW limits must be benchmark-calibrated for 60-second blocks and independently reviewed. Numeric values are not yet selected. |
| Difficulty | Prototype constants: 2,016-block interval, 60-second spacing, 120,960-second target timespan, factor-4 clamp. | The project owner approved Option A and its arithmetic package: first candidate boundary at height 2016, sampled parent 2015/ancestor 0, denominator 120960 seconds, clamp 30240..483840, floor arithmetic, no early retarget, missing ancestry rejection, exact-branch sampling, and nondecreasing sampled timestamps. Independent boundary/fork vectors remain verification gates. The v1 header carries a full-width 32-byte target; compact-target encoding is not part of the v1 wire format. |
| Timestamps | `src/timestamp.rs` implements branch-specific median-time-past over up to 11 prior blocks and a two-hour future-time bound. | These rules exist in code; confirm their normative status and add independent compatibility vectors as part of final profile review. Median-time-past is **not** a TODO in the current source. |
| RandomX | Candidate upstream v2.0.1 pinned to commit `aaafe71322df6602c21a5c72937ac284724ae561`; 32-byte key from scheduled ancestor hash; 116-byte header input; 2,048-block epochs with 64-block lag. | The v1 RandomX profile is owner-approved in the spec and decision record. Build reproducibility, independent known-answer vectors, and cross-platform light/full-mode equivalence remain verification gates; these are not pending profile-selection decisions. |
| Transactions and authorization | Domain-separated TxId/AuthId and Ed25519 signing-preimage code exist; the spec defines transaction structure, finality, and authorization design. | Complete script semantics/validation and the full block-acceptance composition must be verified against the spec. Do not infer completeness from the presence of signing primitives. |
| Coinbase and mining | Coinbase validation primitives and 100-block maturity exist. | The committed 26-byte coinbase extra-nonce output and checked rollover policy are approved in the spec. Implementation, exact parser enforcement, and independent vectors for boundary values/rollover/restart remain gates; the format is no longer an unresolved design decision. |
| Issuance | 22,000,000 SPND cap; 3,000,000 SPND initial tranche; 50 SPND initial subsidy and 1 SPND later subsidy, truncated at cap. | Arithmetic exists. Genesis issuance/allocation accounting and exact height-based activation must be pinned by the canonical genesis and independent vectors. |
| Resource limits | Block and transaction consensus limits are caller-supplied; peer framing and storage recovery have separate implementation safety caps. | No benchmark-backed consensus values are selected. Test fixture values must not be promoted to network parameters. The source audit is summarized below; in particular, the required maximum coinbase-data budget has no separately frozen profile value. |
| Fork choice and persistence | Branch-aware chain selection and journaled state transitions exist. | The spec requires exact cumulative work with no wrap/saturation, plus atomic/recoverable reorganization. Full production composition and crash-recovery qualification remain launch gates. |
| Activation and versioning | Header and transaction validation currently accept version 1 only; the P2P envelope independently requires protocol version 1; the handshake uses a separate four-byte network magic. | The owner-approved policy is v1-from-genesis, separately reviewed network-specific fixed-height future deployments (or an explicitly specified alternative), branch-specific transitions, fail-closed unknown versions, no peer-selected consensus, and profile-fingerprint/schema-bound storage with mismatch refusal and no v1 automatic migration. A proposed canonical fingerprint and storage-binding contract is documented in `docs/network-profile-fingerprint-proposal.md`; implementation of the fingerprint/schema binding, refusal path, compatibility vectors, and independent review remains open. See `docs/consensus-activation-versioning-decision-record.md`. |

## Proposed v1 format

The owner-approved v1 rule is documented in [`v1-coinbase-extra-nonce-approval-proposal.md`](v1-coinbase-extra-nonce-approval-proposal.md): output 1 is a zero-value 26-byte OP_RETURN commitment (`6a18` + `SPND/CBExtra/v1\0` + little-endian u64); node-owned checked counter and immutable jobs; checked rollover after header nonce exhaustion; no wrap; restart invalidates prior jobs. Implementation, independent vectors, and resource-limit calibration remain open.



## Owner approval proposal

See [`v1-activation-compatibility-approval-proposal.md`](v1-activation-compatibility-approval-proposal.md) for the recommended v1-from-genesis policy, fixed-height future deployments, fail-closed unknown-version handling, peer downgrade rules, and profile-bound storage refusal. This policy is owner-approved; production implementation and independent vectors remain outstanding.

## Transaction spend-template decision

The recommended minimal v1 spend-language decision is documented in [`v1-spend-template-approval-proposal.md`](v1-spend-template-approval-proposal.md). The owner approved the exact single-key Ed25519 template and network-bound SIGHASH_ALL message on 2026-12-19. Production validation composition and independent vectors remain open.

## Resource-limit audit (source values are not launch parameters)

The v1 profile requires six benchmark-backed variable consensus limits: maximum serialized block bytes, maximum serialized transaction bytes, transactions per block, maximum inputs per transaction, maximum outputs per transaction, and maximum serialized coinbase-transaction bytes. Three related format lengths are fixed rather than benchmark-selected: ordinary locking-script bytes (48), ordinary signature unlocking-data bytes (64), and coinbase unlocking-data bytes (0). The coinbase-data limit means the complete serialized coinbase transaction size, including its approved extra-nonce commitment output. The coordinated procedure is `docs/v1-consensus-resource-limit-calibration-protocol.md`.

- `BlockEncodingLimits` and `TransactionEncodingLimits` are supplied by callers; there is no production network-profile default. Values such as 1,000,000-byte blocks, 10,000 transactions, and 10,000 inputs/outputs appear in tests and fixtures only.
- The 4 MiB default peer frame, 101 locator entries, 2,000 wire headers, 50,000 transaction-inventory entries, and 128-block download batch are protocol/transport implementation caps, not the eight consensus block-validity parameters.
- Block-store recovery defaults (1,000,000 records / 64 GiB) and UTXO snapshot, journal, undo, and record caps are local persistence/recovery safety limits. They need an operational resource-budget review, but are not substitutes for consensus limits.
- Node configuration's 32-peer default and 8 outbound attempts are operational settings, not consensus rules.
- No benchmark evidence on documented reference hardware was found in the audited source/docs. Do not infer launch values from tests, local storage caps, or peer framing defaults.

Benchmark all six variable consensus limits as one coordinated package and keep local per-peer, process-wide, disk, and recovery budgets in a separate operational policy. The coinbase extra-nonce format is approved and its 26-byte commitment must be included in the coinbase byte budget.

## Source locations

- `docs/consensus-v1-spec.md`: approved v1 design baseline; Sections 9–12 define resource-limit, network-ID, difficulty, RandomX, genesis, mining, and implementation launch gates.
- `src/node_chainstate.rs`: `NodeChainstateConfig` requires genesis hash, validation parameters, network ID, block limits, and block-store recovery limits; genesis validation is caller-supplied.
- `src/block_validation.rs`: `BlockValidationParams` requires PoW limit, retarget interval, target timespan, adjustment factor, and transaction limits.
- `src/difficulty.rs`: candidate retarget constants and prototype retarget arithmetic.
- `docs/difficulty-retarget-proposal.md`: Option A/Option B boundary comparison; Option A arithmetic package is owner-approved, with implementation and independent vectors outstanding.
- `docs/randomx-profile-decision-record.md`: decision record for the owner-approved pinned RandomX profile, native build, light/full modes, key schedule, and required implementation/verification matrix.
- `docs/network-id-assignment-record.md`: assignment requirements and cross-network signing-vector matrix for the three fixed 16-byte IDs.
- `docs/genesis-profile-decision-record.md`: required per-network genesis transaction sets, allocation accounting, fixed header fields, reproducibility manifest, and independent vectors.
- `docs/transaction-script-validation-decision-record.md`: audit of the prototype single-key spend template, current transaction validation composition, and the consensus decisions/vectors still required.
- `docs/coinbase-extra-nonce-decision-record.md`: committed coinbase mutation format, nonce allocation, safe rollover, and required vectors for production mining.
- `docs/consensus-activation-versioning-decision-record.md`: audit of header, transaction, peer, signature, script, RandomX, miner-protocol, and storage versioning; required activation and compatibility decisions.
- `docs/network-profile-approval-checklist.md`: consolidated owner sign-off checklist for the remaining profile decisions and completion gate.
- `src/timestamp.rs`: implemented branch-specific median-time-past and future-time checks.
- `src/randomx_config.rs` and `src/randomx_schedule.rs`: source implementation of the approved RandomX profile; build reproducibility and independent vectors remain verification gates.
- `src/signing.rs`: 16-byte network ID width and transaction signature domain, aligned with the approved v1 spec.
- `src/coinbase_maturity.rs`: 100-block maturity implementation.
- `src/lib.rs`: issuance constants and subsidy function.
- `src/transaction.rs`, `src/spend_validation.rs`, and `src/block_transaction_transition.rs`: transaction representation and validation/transition components requiring end-to-end conformance review.


- Genesis-only RandomX key derivation is approved and recorded in the consensus spec; independent known-answer vectors for all three networks remain required. Ordinary block key derivation remains the raw scheduled-ancestor ID.

## Hard blockers before freezing a profile

- Canonical genesis manifest format is approved: `networks/<network>/genesis-v1.json`, deterministic version-1 JSON with strict encoding, explicit unresolved fields for drafts, and fail-closed production loading. Manifests have not yet been created or independently verified.


1. Bind the owner-approved network IDs and P2P magic values to each canonical genesis/profile, and publish cross-implementation positive and cross-network-negative signing/handshake vectors using `docs/network-id-assignment-record.md`.
2. Implement and independently verify the owner-approved Option A difficulty package using `docs/difficulty-retarget-proposal.md`; publish vectors for first and later boundaries, exact-branch sampling, clamp/rounding, missing history, and timestamp ordering. The profile-selection decision is approved.
3. Reproduce and independently verify the owner-approved RandomX profile recorded in `docs/randomx-profile-decision-record.md`: pinned upstream commit, build constraints, light/full-mode equivalence, key schedule, failure behavior, and cross-platform known-answer vectors. Profile selection is approved.
4. Benchmark/review mainnet and testnet targets, set genesis nonces, and independently verify each genesis identifier using `docs/genesis-profile-decision-record.md`. The exact one-coinbase/one-zero-value-OP_RETURN-output encoding is now owner-approved; independently reproduce its canonical bytes and TxId as part of the genesis vectors.
5. Implement and independently verify the approved spend-template policy and complete fail-closed transaction/block validation composition using `docs/transaction-script-validation-decision-record.md`; derive IDs internally, enforce all limits, and publish authorization/UTXO/fee/reward vectors.
6. Implement and independently verify the approved committed coinbase extra-nonce/template mutation rule for safe mining after nonce exhaustion.
7. Benchmark and select the numeric resource limits required by Section 9; separate consensus validity limits from local operational budgets.
8. Implement and independently verify the approved activation/versioning policy: profile fingerprint/schema binding, mismatch refusal, network/version separation vectors, and branch-specific future deployment test harness.
9. Add independent vectors for genesis, header hashing, difficulty boundaries, RandomX key epochs, transaction authorization, issuance, cumulative work, and reorganization; obtain independent consensus/security review.

## Next safe implementation task

Do not create `NetworkProfile::mainnet()`, `NetworkProfile::testnet()`, or daemon defaults while these choices remain unresolved. The next implementation should encode only decisions that have been explicitly approved, reject incomplete profiles, and preserve caller-supplied configuration until the profile is complete. In particular, do not silently change the network-ID width: that affects transaction signing compatibility and needs an explicit compatibility decision.
