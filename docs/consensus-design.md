# SleepPanda consensus design — draft

**Status:** Preliminary design proposal. Not sufficient to launch a network. Parameters below are proposed for testnet experimentation and must be frozen with test vectors before mainnet.

## Fixed monetary parameters

- Symbol: SPND
- Atomic units: 100,000,000 per SPND (8 decimal places)
- Maximum subsidy issuance: 22,000,000 SPND
- Target block interval: 60 seconds
- Initial subsidy: 50 SPND per block until 3,000,000 SPND of subsidy have been issued
- Later subsidy: 1 SPND per block until the cap
- Final subsidy is truncated to the exact remaining supply; no subsidy after the cap
- Transaction fees are not newly issued coins and may continue after the subsidy ends
- Fair-launch requirement: no premine, founder allocation, hidden reward address, or private mining period

Use integer atomic units only. Never use floating-point values in consensus calculations.

## Reward calculation

For each candidate block, determine cumulative subsidy issuance from validated chain state, compute the remaining supply, select the scheduled subsidy (50 SPND below the 3,000,000 SPND boundary, otherwise 1 SPND), and permit the lesser of scheduled subsidy and remaining supply. Validate that the coinbase/reward transaction creates no more than permitted subsidy plus valid transaction fees.

The block that brings cumulative subsidy issuance to exactly 3,000,000 SPND is still a 50-SPND block; the following block uses the 1-SPND schedule. The final block reward must never exceed the remaining supply. Once the cap is reached, subsidy remains zero permanently.

## Early-mining difficulty policy — Bitcoin-inspired

The project goal is to reproduce the accessible early-network starting conditions of Bitcoin in 2009, not to promise that difficulty will remain easy forever.

### Proposed launch behavior

- Start at the easiest valid proof-of-work target permitted by the network's consensus limit (the proof-of-work limit).
- Define normalized difficulty as proof-of-work-limit divided by the current target. The launch target is therefore normalized difficulty 1.
- Do not introduce a hidden minimum difficulty increase, launch ramp, or founder-only mining advantage.
- The first difficulty retarget occurs only after the first 2,016-block interval. Until then, the target remains at the launch target.
- Publish the exact target, hash algorithm, and mining instructions before any public launch.

**Important:** Bitcoin's historical difficulty-1 target (0x1d00ffff) is specific to Bitcoin's SHA-256d proof of work. It must not be copied as a raw target into a RandomX chain. SleepPanda must define its own proof-of-work limit and target encoding. "Difficulty 1" here means the easiest permitted SleepPanda target, not an assertion that one RandomX hash has the same work as one Bitcoin SHA-256d hash.

### Proposed Bitcoin-style retarget

To preserve Bitcoin's recognizable 2,016-block retarget cadence while targeting 60-second blocks:

- Retarget interval: 2,016 blocks.
- Target timespan: 2,016 × 60 seconds = 120,960 seconds (33 hours, 36 minutes).
- At a retarget boundary, calculate elapsed time between the previous block timestamp and the timestamp of the ancestor 2,016 heights earlier, following one precisely specified convention.
- Clamp measured elapsed time to between one-quarter and four times the target timespan.
- Calculate the new target proportionally: old target × clamped elapsed time ÷ target timespan.
- Never allow the new target to exceed the proof-of-work limit.
- Use deterministic integer arithmetic and specify rounding exactly.
- All nodes must calculate exactly the same target from the same ancestor chain.

This is a Bitcoin-style periodic retarget adapted to the 60-second block interval; it is not byte-for-byte Bitcoin consensus. Bitcoin's original 2,016-block interval was paired with a 10-minute target and roughly two-week target timespan. SleepPanda's corresponding period is about 33.6 hours.

The 2,016-block cadence intentionally avoids reacting to every short burst of hash rate and keeps the initial target unchanged for the first interval. The trade-off is that large hash-rate changes can cause blocks to arrive much faster or slower until the next retarget. This behavior must be simulated and reviewed before choosing mainnet parameters.

## Proof of work

RandomX remains a candidate for CPU accessibility and ASIC resistance; it is not yet finalized or integrated. If selected, specify its exact version, parameters, seed/key schedule, header input, target comparison, and verification procedure. Test known-answer vectors across supported platforms and review dependency licensing and security.

A miner does not create a blockchain on its own. SleepPanda also requires validating full nodes, deterministic consensus rules, peer discovery, block relay, chain selection, wallet software, and network protections.

## Chain selection and reorganizations

Define cumulative work and deterministic tie-breaking. Nodes must validate every block on a candidate chain and must not select a chain solely because it is longer. Reorganization handling must roll back and reapply UTXO changes atomically.

## Timestamp and retarget rules still to specify

Before implementation, freeze:
- The exact ancestor timestamp convention at each retarget boundary.
- Median-time-past and future timestamp limits.
- Integer target arithmetic, division rounding, and compact target encoding rules.
- Behavior for malformed targets, zero elapsed time, and timestamp edge cases.
- Reorganization behavior at retarget boundaries.
- Whether testnet has any special minimum-difficulty exception (none is proposed for mainnet).

## Other open design decisions

- Header fields, hash functions, transaction identifiers, and Merkle construction.
- Signature and address formats.
- Exact RandomX parameters, seed schedule, and consensus integration.
- Coinbase maturity and spendability rules.
- Transaction fee policy, size limits, and dust rules.
- P2P protocol, peer limits, and network magic.
- Genesis timestamp, genesis data, and genesis hash.
- Database format, pruning policy, and upgrade/activation process.

## Required test categories

- Monetary schedule boundaries and final capped reward.
- Invalid inflation, invalid fees, duplicate inputs, and double spends.
- Invalid signatures and malformed encodings.
- Proof-of-work verification and target comparison.
- Retarget arithmetic at every boundary, including fastest/slowest clamp cases.
- Difficulty stability under constant hash rate and response to abrupt hash-rate changes.
- Timestamp manipulation, zero/negative elapsed-time handling, and reorgs across retarget boundaries.
- Genesis validation, chain reorganization, and state rollback.
- Cross-platform serialization and consensus test vectors.

**Launch rule:** no mainnet launch until all consensus parameters are explicit, implemented consistently, covered by tests, and independently reviewed.
