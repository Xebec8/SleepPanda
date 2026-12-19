# Mempool lifecycle and block acceptance

The current mempool is an in-memory, active-chain-bound transaction pool. It
supports dependent unconfirmed transactions: an admitted child may spend an
output created by another transaction already in the pool. Admission validates
the complete in-pool dependency view before mutating pool state.

## Admission and dependency validation

1. Construct a `Mempool` with explicit transaction-count and byte limits.
2. Submit untrusted transactions through `Mempool::admit`. The pool derives
   transaction IDs, authorization validity, and fees from the node's current
   chainstate and the already-admitted ancestors; callers must not supply
   trusted fee or UTXO metadata.
3. Admission stages the active UTXO set, applies existing pool transactions in
   dependency order, validates the candidate against that staged view, and
   commits the candidate only after all checks succeed.
4. Duplicate transaction IDs, duplicate/conflicting spends, invalid
   authorization, missing inputs, stale chain bindings, and pool-limit
   violations are rejected without partially adding the candidate.

An admitted transaction's fee is derived from its resolved inputs and outputs.
For an unconfirmed input, the referenced ancestor output is used. Revalidation
against a changed active chain rebuilds the staged view and recalculates fees;
a transaction whose previous output or authorization is no longer valid is
dropped.

## Mining selection

Build mining work with `publish_active_mempool_work`. It calls
`Mempool::select` with the transaction-byte budget, sums the selected fees,
constructs the coinbase, and publishes the complete transaction list.

Selection uses a greedy ancestor-package fee-rate policy:

- For each unselected candidate, form a package containing that transaction
  and all of its unselected in-pool ancestors. A set ensures a shared ancestor
  is counted once within that package.
- Reject packages that do not fit the remaining byte budget.
- Compare package fee rates exactly, without overflowing cross-products.
  Equal rates are broken deterministically by candidate transaction ID.
- Emit the chosen package in dependency order, with deterministic transaction
  ID ordering among otherwise independent entries. Repeat until no remaining
  package fits.
- Once an ancestor has been selected, it is excluded from later package fee
  and byte calculations, so it is not emitted or charged against the template
  budget a second time.

This is a greedy ancestor-package policy, not a claim of full cluster
linearization or globally optimal transaction selection. Package selection
must never include a child without its in-pool ancestors, and if the remaining
byte budget cannot fit a package, that candidate is skipped while other
smaller packages may still be considered.

## Chain changes and reorganization

- A pool is bound to the active tip at admission. A pool bound to an older tip
  rejects new admissions with `StaleChain`.
- After a successful active-chain extension, use
  `Mempool::revalidate` (or the mining-service acceptance wrappers) to rebuild
  entries against the new UTXO state. Confirmed transactions and transactions
  invalidated by the block are dropped.
- After an explicit branch switch, use
  `reorganize_to_with_mempool`; to select and switch to the greatest-work
  fully validated indexed tip, use
  `reorganize_to_best_work_tip_with_mempool`. Both service boundaries load
  disconnected block transactions before committing the durable chainstate
  reorganization, then call `Mempool::reconcile_reorganization` against the
  resulting active UTXO state. A preflight read/decode failure therefore leaves
  both chainstate and the pool unchanged.
- Existing entries and transactions disconnected from the old branch are
  candidates for re-admission; they are not trusted merely because they were
  previously in the pool or appeared in a block.
- Rebuilds retry transactions whose parents have not yet been admitted, allowing
  a disconnected package to be restored even when transactions arrive in
  child-before-parent order. Transactions that cannot be admitted are returned
  as dropped transaction IDs.
- `remove_confirmed` removes specified entries and releases their spent-input
  reservations. `clear` resets entries, reservations, byte accounting, and
  the active-tip binding.

## P2P block-batch integration

The P2P sync admission layer exposes `admit_decoded_batch_with_mempool` for
callers that own a decoded, request-validated block batch and an active mempool.
It admits blocks in order, then reconciles the pool immediately after each
successful active-tip extension or reorganization. Side-branch-only admissions
leave the pool unchanged. Reorganization reconciliation reads the connected and
disconnected block bodies from durable storage using the exact committed plan.

A batch is not an all-or-nothing transaction: if a later block fails, earlier
blocks may already be committed. The helper nevertheless keeps the mempool
synchronized with each successful commit before proceeding or returning an
error. Callers should still enforce peer request membership and all wire,
block-count, and byte budgets before invoking it.

## Integration boundary and limitations

`publish_active_mempool_work` refuses a pool explicitly bound to a different
active tip. The block-acceptance wrappers perform full block validation and
refresh the pool only after chainstate changes succeed. Callers that use
lower-level chainstate or block-acceptance APIs remain responsible for
revalidating, reconciling, or clearing any separately maintained pool before
publishing more work.

The pool is in-memory and is not a peer-to-peer relay or persistence layer.
Its package selector is intentionally a straightforward greedy policy; more
advanced cluster-based selection, replacement policy, eviction policy, and
network relay behavior are separate future work. These mempool policies do
not alter consensus validity: every selected transaction is still validated
when the candidate block is connected.
