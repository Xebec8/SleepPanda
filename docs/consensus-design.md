# SleepPanda consensus design — draft

**Status:** Preliminary design notes. These notes are not sufficient to launch a network.

## Fixed project parameters

- Symbol: SPND
- Maximum subsidy issuance: 22,000,000 SPND
- Target block interval: 60 seconds
- Initial subsidy: 5 SPND per block until 3,000,000 SPND have been issued
- Later subsidy: 1 SPND per block until the cap
- No subsidy after the cap; transaction fees remain payable
- Fair-launch requirement: no premine, founder allocation, hidden reward address, or private mining period

## Reward calculation

Represent coin amounts as integer atomic units, never floating-point values. Define constants for the atomic-unit scale and all monetary values. For each candidate block:

1. Determine the total subsidy already issued according to the consensus definition.
2. Compute remaining subsidy supply as max(0, cap - issued).
3. Select the scheduled subsidy for the current issuance phase.
4. Set block subsidy to min(scheduled subsidy, remaining subsidy).
5. Validate that the reward transaction creates no more than subsidy plus valid transaction fees.
6. After the cap, subsidy must remain zero for every later block.

The precise boundary must be tested: the block that brings initial-phase issuance to exactly 3,000,000 SPND must be followed by the 1 SPND phase. The block that reaches the total cap must not permit any excess unit. Define overflow-safe integer arithmetic.

## Difficulty adjustment

A 60-second target cannot use Bitcoin's two-week retarget schedule unchanged. LWMA is a candidate for a rolling, per-block adjustment. Before implementation, specify the exact algorithm and constants, including:
- Window length and minimum history.
- Timestamp sanitization and permitted timestamp drift.
- Integer arithmetic and rounding behavior.
- Minimum and maximum difficulty bounds.
- Behavior at genesis and during short/reorganized chains.
- Test vectors for fast blocks, slow blocks, timestamp manipulation, and reorgs.

All nodes must compute identical difficulty for a given parent chain.

## Chain selection and reorganizations

Define cumulative work and deterministic tie-breaking. Nodes must validate every block on a candidate chain and must not select a chain solely because it is longer. Reorganization handling must roll back and reapply UTXO changes atomically.

## Open design decisions

These must be resolved and documented before mainnet:
- Atomic-unit precision and serialized amount encoding.
- Header fields, hash functions, transaction identifiers, and Merkle construction.
- Signature and address formats.
- Exact RandomX parameters, seed schedule, and consensus integration.
- Coinbase maturity and spendability rules.
- Transaction fee policy, size limits, and dust rules.
- P2P protocol, peer limits, and network magic.
- Genesis timestamp, genesis data, and genesis hash.
- Difficulty algorithm constants and timestamp rules.
- Database format, pruning policy, and upgrade/activation process.

## Required test categories

- Monetary schedule boundaries and final capped reward.
- Invalid inflation, invalid fees, duplicate inputs, and double spends.
- Invalid signatures and malformed encodings.
- Proof-of-work verification and target comparison.
- Difficulty adjustment determinism and manipulation resistance.
- Genesis validation, chain reorganization, and state rollback.
- Cross-platform serialization and consensus test vectors.
