# Difficulty retarget boundary proposal

**Status: Option A and its arithmetic package approved by the project owner on 2026-12-19.** This record preserves the decision and implementation mapping. It does not by itself authorize a complete network profile or public network launch.

## Approved decision

The project owner approved **Option A** and the complete arithmetic package below, including the requirement that timestamps be nondecreasing across every adjacent pair in the sampled branch span. Option B is rejected for v1. The selected rules are normative in Section 11.2 of `consensus-v1-spec.md`.

## Decision record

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

## Approved arithmetic package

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

This package matches the approved v1 arithmetic implementation. Option A and the nondecreasing timestamp requirement are now frozen v1 consensus rules. In particular, the current source uses a floor-divided lower clamp bound and floor division for the calculated target.

## Implementation audit (current `main`)

The current implementation was checked against the proposal without selecting either option:

- `retarget_start_height` implements Option A: retarget when candidate height is divisible by the interval, sampling the candidate's parent and the ancestor at `candidate_height - interval`.
- `retarget_for_candidate_branch` checks that the supplied parent is exactly one height before the candidate and resolves the timestamp span from that parent's ancestry. It does not consult a competing active tip.
- `BranchBlockIndex::timestamp_span` checks every adjacent timestamp between the selected endpoints for nondecreasing order, then uses the endpoint difference. This is stronger than checking only that the final elapsed span is nonnegative.
- `clamp_timespan_with_params` uses a floor-divided lower bound, raised to at least one second, and a saturating multiplication for the upper bound. With the proposed values this yields 30,240 and 483,840 seconds.
- `retarget_with_params` calculates the integer quotient with floor division, caps a result above the proof-of-work limit, and rejects a zero result. It rejects zero parameters and invalid/over-limit prior targets.
- Before the first boundary, the expected target is inherited unchanged from the parent. At a boundary, absent ancestry or nonmonotonic sampled timestamps fail validation; there is no shortened-window fallback.
- The v1 header stores a full-width 32-byte target. Compact-target encoding is not part of the approved 116-byte header format; it should not be listed as a missing v1 wire feature.

### Approved timestamp rule

The nondecreasing-timestamp check across *every adjacent block in the retarget sample* is observable consensus behavior in the current code. The approved v1 timestamp rule defines median-time-past and a future-time bound, but does not separately state that each block timestamp must be greater than or equal to its immediate parent's timestamp. The project owner explicitly approved retaining this additional retarget-window restriction on 2026-12-19. It is normative for v1; it is not merely an implementation detail.

Option B is rejected for v1; no implementation of it is required.

## Rejected alternative

Option B is not selected for v1. It would move each retarget boundary one candidate block later and would be consensus-incompatible with the approved profile.

## Implementation and verification still required

- [x] Option A; Option B rejected for v1.
- [x] 60-second spacing and 2,016-block interval.
- [x] 120,960-second denominator.
- [x] One-quarter/four-times clamp.
- [x] Floor division and zero-result rejection.
- [x] No early retarget; missing sampled history is invalid.
- [x] Nondecreasing timestamps throughout the sampled branch span.
- [x] Exact-parent-branch sampling.
- [ ] Ensure regression tests pin the first two boundaries and a fork-specific boundary.
- [ ] Publish independent difficulty vectors.

The normative specification has been updated. The existing prototype already implements Option A and the approved timestamp restriction. The final network proof-of-work limit and RandomX profile remain separate launch gates.
