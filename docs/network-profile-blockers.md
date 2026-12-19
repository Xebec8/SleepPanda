# Frozen network profile: parameter inventory and blockers

**Status: no launchable network profile exists.** The approved v1 design baseline is `docs/consensus-v1-spec.md`. It records the project-approved consensus design, but explicitly leaves several launch parameters and engineering gates unresolved. This inventory distinguishes that baseline from implemented code, test fixtures, and final network settings.

## Parameters and candidate behavior found in source

| Area | Existing source value or behavior | Readiness |
|---|---|---|
| Network identity | `src/signing.rs` now uses the spec-required 16-byte network ID width. | Width is aligned. Exact distinct fixed values for mainnet, testnet, and regtest remain unselected; profile identity and compatibility policy are still launch gates. |
| Genesis | Chainstate opening requires a caller-supplied 32-byte genesis block hash; genesis validation is delegated to a caller callback. | No canonical genesis header, transaction set, timestamp, nonce, allocation, or independently reproducible genesis identifier is defined. |
| Proof of work | Contextual validation accepts a caller-supplied PoW engine and network limit; block ID is the RandomX digest of the 116-byte header per the design baseline. | The spec discusses `ff…ff` as a development proposal only and warns it accepts every 256-bit digest. No secure launch limit or final RandomX build/profile is approved. |
| Difficulty | Prototype constants: 2,016-block interval, 60-second spacing, 120,960-second target timespan, factor-4 clamp. | The spec's retarget decision record explicitly leaves the first retarget height, sampled endpoints, denominator, early-history handling, and clamp/rounding convention unapproved. The v1 header carries a full-width 32-byte target; compact-target encoding is not part of the v1 wire format. The nondecreasing-timestamp rule enforced across a retarget sample still needs explicit consensus approval (see `docs/difficulty-retarget-proposal.md`). |
| Timestamps | `src/timestamp.rs` implements branch-specific median-time-past over up to 11 prior blocks and a two-hour future-time bound. | These rules exist in code; confirm their normative status and add independent compatibility vectors as part of final profile review. Median-time-past is **not** a TODO in the current source. |
| RandomX | Candidate upstream v2.0.1 pinned to commit `aaafe71322df6602c21a5c72937ac284724ae561`; 32-byte key from scheduled ancestor hash; 116-byte header input; 2,048-block epochs with 64-block lag. | Source and spec both treat this as a candidate. Exact release/build flags, initialization profile, key/seed schedule, and cross-platform known-answer vectors remain launch gates. |
| Transactions and authorization | Domain-separated TxId/AuthId and Ed25519 signing-preimage code exist; the spec defines transaction structure, finality, and authorization design. | Complete script semantics/validation and the full block-acceptance composition must be verified against the spec. Do not infer completeness from the presence of signing primitives. |
| Coinbase and mining | Coinbase validation primitives and 100-block maturity exist. | The spec identifies a missing committed coinbase extra-nonce representation: unlocking data is excluded from TxId/Merkle commitment, so production mining cannot rely on changing unlocking data alone after nonce exhaustion. |
| Issuance | 22,000,000 SPND cap; 3,000,000 SPND initial tranche; 50 SPND initial subsidy and 1 SPND later subsidy, truncated at cap. | Arithmetic exists. Genesis issuance/allocation accounting and exact height-based activation must be pinned by the canonical genesis and independent vectors. |
| Resource limits | Parsers and stores accept explicit bounded limits from callers. | The spec deliberately leaves numeric consensus/network limits unselected pending benchmarks on documented reference hardware. |
| Fork choice and persistence | Branch-aware chain selection and journaled state transitions exist. | The spec requires exact cumulative work with no wrap/saturation, plus atomic/recoverable reorganization. Full production composition and crash-recovery qualification remain launch gates. |
| Activation and versioning | Header and transaction validation currently accept version 1 only; the P2P envelope independently requires protocol version 1; the handshake uses a separate four-byte network magic. | No consensus activation mechanism, upgrade/downgrade policy, version-dispatch rules, canonical profile-version binding, or storage migration contract is defined. See `docs/consensus-activation-versioning-decision-record.md`. |

## Source locations

- `docs/consensus-v1-spec.md`: approved v1 design baseline; Sections 9–12 define resource-limit, network-ID, difficulty, RandomX, genesis, mining, and implementation launch gates.
- `src/node_chainstate.rs`: `NodeChainstateConfig` requires genesis hash, validation parameters, network ID, block limits, and block-store recovery limits; genesis validation is caller-supplied.
- `src/block_validation.rs`: `BlockValidationParams` requires PoW limit, retarget interval, target timespan, adjustment factor, and transaction limits.
- `src/difficulty.rs`: candidate retarget constants and prototype retarget arithmetic.
- `docs/difficulty-retarget-proposal.md`: explicit Option A/Option B boundary comparison and proposed arithmetic package awaiting owner approval.
- `docs/randomx-profile-decision-record.md`: audit of the pinned RandomX candidate, native build, light/full modes, key schedule, and required approval/vector matrix.
- `docs/network-id-assignment-record.md`: assignment requirements and cross-network signing-vector matrix for the three fixed 16-byte IDs.
- `docs/genesis-profile-decision-record.md`: required per-network genesis transaction sets, allocation accounting, fixed header fields, reproducibility manifest, and independent vectors.
- `docs/transaction-script-validation-decision-record.md`: audit of the prototype single-key spend template, current transaction validation composition, and the consensus decisions/vectors still required.
- `docs/coinbase-extra-nonce-decision-record.md`: committed coinbase mutation format, nonce allocation, safe rollover, and required vectors for production mining.\n- `docs/consensus-activation-versioning-decision-record.md`: audit of header, transaction, peer, signature, script, RandomX, miner-protocol, and storage versioning; required activation and compatibility decisions.
- `src/timestamp.rs`: implemented branch-specific median-time-past and future-time checks.
- `src/randomx_config.rs` and `src/randomx_schedule.rs`: pinned RandomX candidate and key schedule, both explicitly not frozen.
- `src/signing.rs`: 16-byte network ID width and transaction signature domain, aligned with the approved v1 spec.
- `src/coinbase_maturity.rs`: 100-block maturity implementation.
- `src/lib.rs`: issuance constants and subsidy function.
- `src/transaction.rs`, `src/spend_validation.rs`, and `src/block_transaction_transition.rs`: transaction representation and validation/transition components requiring end-to-end conformance review.

## Hard blockers before freezing a profile

1. Select distinct fixed 16-byte network-ID values for mainnet, testnet, and regtest, map each to its canonical genesis/profile, and publish cross-implementation positive and cross-network-negative signing vectors using `docs/network-id-assignment-record.md`.
2. Approve the complete difficulty boundary decision as one package using `docs/difficulty-retarget-proposal.md`: first retarget candidate height, later boundaries, sampled endpoints, timespan denominator, early-chain behavior, and clamp/rounding.
3. Approve the complete RandomX profile using `docs/randomx-profile-decision-record.md`: upstream release/commit, build constraints, light/full-mode equivalence, key derivation and ancestor schedule, failure behavior, and cross-platform known-answer vectors.
4. Define canonical per-network genesis block bytes, transaction sets, and allocation accounting using `docs/genesis-profile-decision-record.md`. Independently derive and verify each genesis identifier using the final PoW profile.
5. Approve the normative spend template or script language and complete the fail-closed transaction/block validation composition using `docs/transaction-script-validation-decision-record.md`; cross-check it against every normative rule in the approved spec.
6. Define the committed coinbase extra-nonce/template mutation rule required for safe mining after nonce exhaustion.
7. Benchmark and select the numeric resource limits required by Section 9; separate consensus validity limits from local operational budgets.
8. Approve the activation/versioning and compatibility policy in `docs/consensus-activation-versioning-decision-record.md`, including consensus activation boundaries, peer downgrade behavior, and storage/profile compatibility.
9. Add independent vectors for genesis, header hashing, difficulty boundaries, RandomX key epochs, transaction authorization, issuance, cumulative work, and reorganization; obtain independent consensus/security review.

## Next safe implementation task

Do not create `NetworkProfile::mainnet()`, `NetworkProfile::testnet()`, or daemon defaults while these choices remain unresolved. The next implementation should encode only decisions that have been explicitly approved, reject incomplete profiles, and preserve caller-supplied configuration until the profile is complete. In particular, do not silently change the network-ID width: that affects transaction signing compatibility and needs an explicit compatibility decision.
