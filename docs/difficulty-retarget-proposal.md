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

This package describes the current arithmetic implementation except for the choice between A and B. It is a proposal, not a statement that these parameters are frozen. In particular, the current source uses a floor-divided lower clamp bound and floor division for the calculated target.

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
