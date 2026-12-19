# Frozen network profile: parameter inventory and blockers

**Status: no launchable network profile exists.** This inventory is based on the current source tree. It distinguishes implemented candidate rules from test fixtures and explicitly incomplete consensus work. It is not a declaration of final network consensus.

## Parameters and candidate behavior found in source

| Area | Existing source value or behavior | Readiness |
|---|---|---|
| Network identity | 32-byte network ID is required by transaction authorization; tests commonly use repeated-byte fixtures. | No production network ID is defined. |
| Genesis | Chainstate opening requires a caller-supplied 32-byte genesis block hash. | No independently specified canonical genesis block/hash or genesis allocation is defined here. |
| Proof of work | Generic 256-bit target comparison; contextual validation accepts a caller-supplied PoW engine and network limit. | No approved network PoW limit or final algorithm/profile is frozen. |
| Difficulty | Candidate constants: 2,016-block interval, 60-second spacing, 120,960-second timespan, factor-4 clamp. | Module explicitly describes itself as a prototype; compact target encoding and median-time-past are TODO. Do not treat these constants as an approved network schedule. |
| RandomX | Candidate upstream v2.0.1 pinned to commit `aaafe71322df6602c21a5c72937ac284724ae561`; 32-byte key from scheduled ancestor hash; 116-byte serialized-header input; 2,048-block epochs with 64-block lag. | Source comments explicitly call this a candidate/testnet proposal, not frozen consensus. |
| Transaction authorization | Signature domain `SleepPanda/TxSig/v1\0`, SIGHASH_ALL, 32-byte network ID. | Transaction source still describes scripts, script execution, and parts of transaction validation as unimplemented. |
| Coinbase maturity | Candidate constant: 100 blocks. | Needs explicit inclusion in a reviewed complete consensus specification and compatibility vectors. |
| Issuance | 22,000,000 SPND cap; 3,000,000 SPND initial tranche; 50 SPND initial subsidy and 1 SPND later subsidy, truncated at cap. | Implemented arithmetic exists, but activation/height semantics and genesis accounting must be specified and independently checked. |
| Block format | Version-1 fixed 116-byte header; length-prefixed transaction envelope; caller-provided decode limits. | Encoding limits are operational inputs, not yet a frozen network-wide protocol profile. |
| Recovery | Chainstate config accepts block-store recovery limits and caller-supplied genesis/validation parameters. | No normative data-directory/recovery policy or profile-version migration contract is defined. |

## Source locations

- `src/node_chainstate.rs`: `NodeChainstateConfig` requires genesis hash, validation parameters, network ID, block limits, and block-store recovery limits.
- `src/block_validation.rs`: `BlockValidationParams` requires PoW limit, retarget interval, target timespan, adjustment factor, and transaction limits.
- `src/difficulty.rs`: candidate retarget constants and explicit TODOs for compact targets and median-time-past.
- `src/randomx_config.rs` and `src/randomx_schedule.rs`: pinned RandomX candidate and key schedule, both explicitly not frozen.
- `src/signing.rs`: transaction signature domain and network ID width.
- `src/coinbase_maturity.rs`: candidate coinbase maturity.
- `src/lib.rs`: issuance constants and subsidy function.
- `src/transaction.rs`: documents missing script execution and transaction validation components.

## Hard blockers before creating a profile

1. Publish a complete consensus specification covering transaction validity, scripts/authorization, block/header identifiers, timestamp rules, difficulty boundary semantics, PoW/RandomX versioning and key selection, coinbase rules, issuance accounting, and fork-choice behavior.
2. Complete or explicitly exclude unfinished consensus features before launch. In particular, do not freeze the current difficulty prototype or candidate RandomX schedule by copying its constants into a config file.
3. Define a canonical genesis block byte-for-byte, including its transaction set, outputs, timestamp, target, nonce, key/hash semantics, and independently reproducible block identifier. The genesis hash must be derived and checked, not typed in from an unverified assertion.
4. Select and document a unique network ID and protocol compatibility/version policy.
5. Set consensus and decoding limits from reviewed worst-case rules. Keep local operational limits distinct from consensus validity rules.
6. Define storage format versioning, recovery behavior, and compatibility rules for profile upgrades.
7. Add independent test vectors and cross-implementation checks for genesis, header hashing, difficulty transitions, RandomX epoch boundaries, transaction authorization, issuance, and reorganization.
8. Obtain independent consensus/security review and require profile mismatch to fail closed.

## Next safe implementation task

Do not create `NetworkProfile::mainnet()`, `NetworkProfile::testnet()`, or a daemon default while the above decisions remain unresolved. The safe next coding task is to build profile validation/serialization around an explicitly supplied, versioned profile only after the specification and canonical genesis inputs are approved. Until then, preserve the current caller-supplied configuration boundary and report the profile as unavailable.
