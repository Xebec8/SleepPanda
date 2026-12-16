# Mempool lifecycle and block acceptance

The current mempool is an in-memory, active-chain-bound transaction pool. It
admits transactions only when every input is available in the active UTXO set.
Unconfirmed-parent packages are not supported.

## Admission and mining

1. Construct a `Mempool` with explicit transaction-count and byte limits.
2. Submit untrusted transactions through `Mempool::admit`. The pool derives
   transaction IDs, authorization validity, and fees from the node's current
   chainstate; callers must not supply trusted fee or UTXO metadata.
3. Build mining work with `publish_active_mempool_work`. It selects entries
   within the byte budget and constructs the coinbase from validated fees.
4. When accepting a miner response, use
   `accept_miner_candidate_with_mempool` rather than the lower-level
   `accept_miner_candidate` when the caller owns a mempool. The wrapper
   performs full candidate and block validation first, then revalidates the
   pool only after the block commit succeeds.

The wrapper returns transaction IDs removed during refresh. This includes
transactions confirmed by the accepted block and transactions whose inputs
were consumed or otherwise became invalid. Retained entries are re-admitted
against the new active UTXO state, so their fee accounting is recalculated.
Input authorization commits to the previous output, including its value: if a
reorganization changes a spent output's value, the old signature no longer
validates and the transaction is dropped rather than assigned a new fee.

## Chain changes and limitations

- A failed candidate acceptance does not refresh or mutate the pool.
- A pool bound to an old tip rejects new admissions with `StaleChain`; call
  `Mempool::revalidate` after a successful active-chain change to rebuild it.
- After a reorganization, revalidation retains only transactions valid on the
  resulting active chain. Applications may instead call `clear` and require
  transactions to be resubmitted.
- Entries are reconsidered in deterministic transaction-ID order. Since
  unconfirmed-parent packages are not implemented, a child depending on a
  transaction still in the pool is not retained as a package.

## Next package-support milestone

Package support must be implemented as a validation and selection change, not
as a sorting-only workaround. The required invariants are:

1. Admission resolves each input from either the active-chain UTXO set or an
   already-admitted ancestor transaction. Ancestor outputs must be derived
   from the ancestor's canonical transaction ID and actual outputs.
2. Validate signatures against the exact resolved previous outputs, and apply
   transactions to a staged UTXO view in dependency order. A failed admission
   must leave the pool unchanged.
3. Reject duplicate spends across the entire pool, duplicate transaction IDs,
   cycles, missing ancestors, and descendants of rejected transactions.
4. Revalidation and reorganization reconciliation must rebuild packages in
   dependency order; disconnected block transactions are candidates, not
   trusted entries. Recalculate fees from the new active-chain state.
5. Mining selection must never include a child without all of its in-pool
   ancestors, and must place every ancestor before its descendants. If the
   byte budget cannot fit an ancestor, its descendants are ineligible.
6. Count every transaction and its encoded bytes against existing pool limits.
   Package admission must not bypass limits or change consensus validation.

Regression coverage must include multi-level parent/child admission, invalid
or missing parents, conflicting spends, package revalidation after a parent is
confirmed, reorganization recovery, and byte-budget selection that cannot
orphan a child. Until these invariants are implemented and tested, this
repository continues to reject unconfirmed-parent spends by design.
- `accept_miner_candidate` remains available for callers without a mempool.
  Such callers are responsible for refreshing or clearing any separately
  maintained pool after changing chainstate.

## Integration boundary

This repository currently provides in-process chainstate, mining-service, and
mempool APIs; it does not yet ship a complete peer-to-peer node that owns a
single mempool across every block-ingestion path. The wrapper is therefore the
supported integration point for miner-candidate acceptance, not a claim that
all future network, synchronization, or reorganization paths are already
wired to it. Any future block-ingestion path that changes the active tip must
perform the same refresh (or deliberately clear the pool) before using it to
publish new work.
