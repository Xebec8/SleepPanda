# Branch-aware validated block index

Status: metadata-index prototype. This is not a block validator, chain selector, or production block database.

## Purpose

Consensus-derived mining work must use one coherent candidate-parent branch. A global height-to-hash lookup is unsafe when competing branches contain different blocks at the same height: difficulty history and RandomX key ancestors must be resolved from the candidate parent's own ancestry.

`src/block_index.rs` adds `BranchBlockIndex`, an in-memory map keyed by exact 32-byte block identifiers. It retains competing validated children and resolves ancestors by repeatedly following parent hashes.

## Trust boundary

The only child insertion method is named `insert_validated_child` to make its precondition explicit: the caller must first complete full contextual block validation. The index itself checks only:
- nonzero and unique block identifiers;
- that the parent identifier already exists;
- that child height is exactly parent height plus one;
- that a single genesis record is established.

It does not verify header serialization, proof of work, target, timestamps, transaction signatures, UTXO spends, reward limits, or fork choice. A caller that inserts unvalidated metadata can poison all later ancestry lookups. Do not expose this insertion method to untrusted network or miner input.

## Branch-specific lookup

`ancestor_at_height(tip_hash, requested_height)` starts from the exact supplied tip and walks parent links. It never consults a global active-chain height map.

`randomx_key_block_hash_for_candidate(parent_hash, candidate_height)` first checks that the candidate extends the supplied parent by exactly one height, calculates the key-block height using the current proposed RandomX schedule, and resolves that ancestor on the same parent branch.

The current key schedule remains a proposal. The block index does not freeze it as consensus.

## Intended next integration

A future validated chain manager should:
1. Fully validate a block against its exact parent and applicable consensus history.
2. Persist the accepted block and chainstate transition durably.
3. Only then insert its metadata into this index.
4. Select the candidate parent through the separately implemented fork-choice policy.
5. Use this index to resolve difficulty samples and RandomX key ancestors for that parent.
6. Invalidate all outstanding mining work if the selected parent or its ancestry changes.

The index is currently in-memory only. It has no persistence, pruning, synchronization, concurrency control, or fork-choice policy. It must be rebuilt from validated durable block data after restart.


## Branch-specific timestamp observations

The index also exposes `timestamp_span(tip_hash, start_height)`. It resolves the start block by walking back from the exact tip hash, then returns both endpoint heights/timestamps and their checked elapsed seconds. This prevents a caller from accidentally combining a timestamp from one fork with a timestamp from another fork.

The helper rejects an unknown tip, a start height above the tip, a missing ancestor, and a decreasing timestamp span. It does not decide which heights a retarget should sample or whether equal timestamps are permitted by the eventual timestamp rules. Those are consensus choices still requiring explicit specification. In particular, the draft's 2,016-block cadence and 120,960-second target timespan need precise endpoint semantics before this helper is wired into `retarget`.

Tests cover two competing branches whose same-height blocks have different timestamps, plus invalid ranges and decreasing observations.

`timestamp_span` also checks each adjacent parent/child timestamp along the selected branch. Endpoint-only subtraction is insufficient because an intermediate block could move backwards while the overall interval remains positive. The helper rejects that history with `NonMonotonicTimestamps`.

## Parameterized retarget arithmetic

`src/difficulty.rs` now exposes `retarget_with_params` and `clamp_timespan_with_params`. They accept the target timespan and maximum adjustment factor explicitly and reject zero parameters. The legacy proposal wrapper retains the current 2,016-block/60-second constants for arithmetic tests, but the new API allows a future network configuration to supply values without embedding them in the arithmetic primitive. This still does not choose retarget boundary heights, enforce retarget cadence, decode compact targets, or validate median-time-past.

## Branch-connected retarget helper

`difficulty::retarget_for_branch` now obtains the timestamp span from `BranchBlockIndex` using the exact candidate parent hash, then passes elapsed seconds to the parameterized 256-bit retarget arithmetic. The caller still supplies the start height, target timespan, adjustment factor, prior target, and proof-of-work limit. This is intentional: the helper does not freeze boundary sampling or network constants. A fork-specific test verifies that two candidate parents with different timestamp histories produce independently calculated targets.

## Proposed periodic retarget boundary convention

The difficulty module now exposes `retarget_start_height(candidate_height, interval)` and `retarget_for_candidate_branch(...)`. Under this proposed Bitcoin-style sampling convention, retargeting occurs when the candidate height is an exact multiple of the interval. The candidate's parent is the end observation; the ancestor at `candidate_height - interval` is the start observation. Thus candidate height 2,016 samples parent height 2,015 and ancestor height 0. Non-boundary heights return no retarget. The interval remains an explicit argument, and this helper is not a declaration that the proposed interval or sampling rule is finalized network consensus.

## Candidate-boundary integration tests

`retarget_for_candidate_branch` combines the candidate-height check, periodic-boundary decision, exact-parent ancestry lookup, timestamp-span validation, and target arithmetic. Its tests exercise a non-boundary candidate, two competing parent branches with different elapsed times, and a candidate-height/parent mismatch. These are small deterministic fork fixtures; a full-height 2,016-block integration fixture and independent consensus review remain future work.

### Full 2,016-block boundary fixture

A deterministic integration test now constructs two competing histories through parent height 2,015 and calls `retarget_for_candidate_branch` for candidate height 2,016. It verifies that the main branch (60-second timestamp increments) and alternate branch (61-second increments after the fork) produce distinct integer targets, while using the exact same interval and target parameters. This exercises the production proposal interval, branch-local timestamp ancestry, and retarget arithmetic together.

**Consensus nuance requiring owner review:** with this boundary convention, the sampled timestamps are at heights 0 and 2,015, which span 2,015 timestamp gaps—not 2,016. The proposed target timespan remains `2,016 × 60 = 120,960` seconds, matching Bitcoin's historical endpoint convention relative to its nominal interval. Consequently, a perfectly regular 60-second sequence yields 120,900 elapsed seconds and a very small downward target adjustment at the first boundary. This is intentional in the current Bitcoin-style test, but should be explicitly accepted or changed before consensus is frozen.

## Retarget arithmetic input validation

The parameterized target calculation now rejects a zero previous target, a zero proof-of-work limit, and a previous target above that limit before performing multiplication and division. Tests cover each invalid input and exercise the five-limb intermediate using the maximum 256-bit target, including a quarter-times adjustment. These checks protect the arithmetic helper's contract; full block-header target decoding and contextual consensus validation are still separate work.
