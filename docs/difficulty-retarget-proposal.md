# Difficulty retarget boundary proposal

**Status: discussion proposal only; not an approved consensus rule.** This document makes the unresolved Section 11.2 choice concrete. It does not change consensus behavior or authorize a network profile.

## Decision required

Choose one complete retarget-boundary convention. The existing prototype implements Option A. Option B is an alternative with exactly one full interval of timestamp gaps before each adjustment.

| Rule | Option A — boundary at interval multiple | Option B — one full interval of gaps |
|---|---|---|
| Interval | 2,016 candidate blocks | 2,016 timestamp gaps |
| First retarget candidate | Height 2,016 | Height 2,017 |
| First sampled timestamps | Parent height 2,015 and ancestor height 0 | Parent height 2,016 and ancestor height 0 |
| Elapsed gaps at first retarget | 2,015 | 2,016 |
| Later boundaries | Candidate heights 4,032, 6,048, … | Candidate heights 4,033, 6,049, … |
| Target-timespan denominator | 2,016 × 60 = 120,960 seconds | 2,016 × 60 = 120,960 seconds |

Both options use the candidate's exact parent branch. Neither is implied by median-time-past.

## Proposed arithmetic package (requires separate approval)

For either boundary convention, the following choices must be approved together or replaced explicitly:

1. **Target spacing:** 60 seconds.
2. **Interval:** 2,016.
3. **Target timespan:** 120,960 seconds.
4. **Clamp:** clamp measured elapsed seconds to [30,240, 483,840] (one quarter to four times the target timespan).
5. **Target calculation:** floor(previous_target × clamped_elapsed / 120,960), then cap at the configured proof-of-work limit.
6. **Integer behavior:** unsigned integer arithmetic; division rounds down. Reject a zero result rather than silently substituting a target.
7. **Early history:** no retarget occurs before the first selected boundary. At a boundary, both sampled ancestors must exist on the candidate's parent branch; missing history is an error, not a fallback to genesis or a shorter interval.
8. **Timestamp ordering:** sampled timestamps must be nondecreasing along the selected branch. The existing helper checks every adjacent timestamp between the sampled endpoints, not only the endpoints.
9. **Fork behavior:** sample only ancestors of the candidate's exact parent; never use timestamps from the active tip or another branch.

This package describes the current arithmetic implementation except for the choice between A and B and the explicit consensus decision on nondecreasing timestamps throughout the sampled span. It is a proposal, not a statement that these parameters are frozen. In particular, the current source uses a floor-divided lower clamp bound and floor division for the calculated target.

## Implementation audit (current `main`)

The current implementation was checked against the proposal without selecting either option:

- `retarget_start_height` implements Option A: retarget when candidate height is divisible by the interval, sampling the candidate's parent and the ancestor at `candidate_height - interval`.
- `retarget_for_candidate_branch` checks that the supplied parent is exactly one height before the candidate and resolves the timestamp span from that parent's ancestry. It does not consult a competing active tip.
- `BranchBlockIndex::timestamp_span` checks every adjacent timestamp between the selected endpoints for nondecreasing order, then uses the endpoint difference. This is stronger than checking only that the final elapsed span is nonnegative.
- `clamp_timespan_with_params` uses a floor-divided lower bound, raised to at least one second, and a saturating multiplication for the upper bound. With the proposed values this yields 30,240 and 483,840 seconds.
- `retarget_with_params` calculates the integer quotient with floor division, caps a result above the proof-of-work limit, and rejects a zero result. It rejects zero parameters and invalid/over-limit prior targets.
- Before the first boundary, the expected target is inherited unchanged from the parent. At a boundary, absent ancestry or nonmonotonic sampled timestamps fail validation; there is no shortened-window fallback.
- The v1 header stores a full-width 32-byte target. Compact-target encoding is not part of the approved 116-byte header format; it should not be listed as a missing v1 wire feature.

### Consensus point requiring explicit owner decision

The nondecreasing-timestamp check across *every adjacent block in the retarget sample* is observable consensus behavior in the current code. The approved v1 timestamp rule defines median-time-past and a future-time bound, but does not separately state that each block timestamp must be greater than or equal to its immediate parent's timestamp. Decide whether to retain this additional retarget-window restriction, remove it, or define a different deterministic sampling rule. Do not silently treat the helper's implementation detail as approved consensus.

The current prototype also does not encode Option B. Selecting Option B requires changing the boundary selection and adding independent tests before any network profile can depend on it.

## Recommendation for review

Option A is the least disruptive choice because it matches the existing branch-aware prototype and its boundary regression tests. Its trade-off is explicit: the measured timestamp difference spans 2,015 gaps while the denominator represents 2,016 target gaps. This is the established boundary convention used by Bitcoin-style retargeting, but it should be selected only if that one-gap distinction is intentional.

Option B makes the measured gap count match the interval, but moves every retarget boundary one candidate block later and changes consensus compatibility. It is not a harmless arithmetic cleanup.

## Required approval

Before implementation is treated as normative, approve or amend each item:

- [ ] Option A or Option B.
- [ ] 60-second spacing and 2,016-block interval.
- [ ] 120,960-second denominator.
- [ ] One-quarter/four-times clamp.
- [ ] Floor division and zero-result rejection.
- [ ] No early retarget; missing sampled history is invalid.
- [ ] Nondecreasing timestamps throughout the sampled branch span.
- [ ] Exact-parent-branch sampling.

After approval, update the normative specification, encode the selected boundary heights and arithmetic in consensus tests (including the first two boundaries and a fork-specific boundary), and only then mark the difficulty decision resolved. Compact-target encoding and the final network proof-of-work limit remain separate launch gates.
