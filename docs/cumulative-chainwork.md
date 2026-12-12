# Cumulative proof-of-work and branch selection

**Status:** deterministic arithmetic and read-only fork-choice helper; not yet connected to active-chain persistence or reorganization execution.

## Rule

For every indexed block with target (T), calculate:

[
W(T)=\left\lfloor\frac{2^{256}}{T+1}\right\rfloor
]

Targets are interpreted as unsigned 256-bit big-endian integers. The implementation uses integer-only arithmetic and a five-limb (320-bit) accumulator. Cumulative work is the checked sum of per-block work along the exact parent chain from the requested tip to genesis.

## Implemented

- `block_work`: computes per-block work using a 257-bit numerator and checked 320-bit intermediate representation.
- `checked_add_work`: adds cumulative work and reports overflow.
- `cumulative_work_for_tip`: walks the exact indexed ancestry and rejects zero or above-network-limit targets.
- `select_greater_work_tip`: chooses a candidate only when its cumulative work is strictly greater. Equal work retains the currently active tip to avoid local tie oscillation.
- Tests cover easiest-target work, a harder target, zero target rejection, branch-specific totals, greater-work selection even for a shorter branch, equal-work retention, and accumulator overflow.

## Safety and integration limits

The index is trusted to contain only blocks already accepted by full consensus validation. This helper does not validate proof of work itself, does not persist cumulative work, does not select among all known tips, and does not perform a reorganization. It recalculates totals by walking ancestors, which is intentionally simple but not yet optimized.

The genesis record is included in the sum as currently indexed; the network's genesis definition must specify whether its target represents counted work or whether genesis should be treated as a zero-work anchor before this rule is frozen.

Equal-work handling is local active-tip retention, not a globally deterministic network tie-break. Nodes may temporarily choose different equal-work tips; a later strictly greater-work branch resolves that divergence.

## Next integration

Persist and validate the active tip, use this function when evaluating fully validated candidate tips, then connect the selected branch using a single recoverable multi-block journal transaction. Do not publish a new active tip before that transaction is durably committed.
