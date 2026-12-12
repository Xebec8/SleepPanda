# Fork choice integrated with reorganization planning

**Status:** selection and planning are implemented as a read-only operation. No active-chain state is changed.

`select_and_plan_reorganization` evaluates the active tip and each supplied candidate tip using `cumulative_work_for_tip`. It chooses the greatest cumulative work and returns both the selected tip hash and the disconnect/connect plan.

## Tie handling

For equal cumulative work, this helper uses lexicographically smaller block hash as a deterministic local tie-break. This is not a consensus rule and does not guarantee that nodes with different candidate sets select the same tip. A later branch with strictly greater cumulative work supersedes the tie.

## Trust boundary

Every candidate tip and all of its ancestors must already have passed full block validation before being inserted into the branch index. The helper recalculates work from the indexed targets; it does not verify PoW, validate blocks, persist the selected tip, or execute the plan.

## Remaining requirements

- Resolve whether genesis contributes work or is a zero-work anchor.
- Integrate selection with the node's validated-tip discovery and active-tip persistence.
- Execute all disconnect/connect steps against staged UTXO state and commit the whole reorganization through one recoverable journal transaction.
- Add restart/crash tests for every journal boundary before publishing the new active tip.
