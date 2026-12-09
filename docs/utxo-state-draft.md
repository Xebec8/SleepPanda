# UTXO state transition prototype

SleepPanda has a deterministic, in-memory unspent transaction output (UTXO)
set in `src/utxo.rs`. It uses an ordered map keyed by `OutPoint`, making
state iteration deterministic. It also records reversible state changes for
non-coinbase transactions and ordered transaction batches.

## Implemented

- Store and retrieve unspent outputs.
- Insert trusted outputs for test fixtures or already-validated chain data.
- Resolve every transaction input against the current set.
- Reject missing inputs and duplicate inputs within one transaction.
- Reject output outpoint collisions.
- Check input/output value conservation and return the fee.
- Apply spends and output creation atomically: validation is completed first and
  the transition is staged before replacing the live set.
- Sum the current UTXO value with overflow detection.
- Return per-transaction undo records containing the spent outputs and created outpoints.
- Apply ordered non-coinbase transaction batches atomically; later transactions may spend earlier outputs in the same batch.
- Disconnect a batch in reverse order and restore its prior UTXO state atomically, rejecting inconsistent undo records.

## Deliberate boundaries

This is a state primitive, not full consensus validation. Before calling
`apply_transaction`, a future block/transaction validator must verify
transaction encoding and size limits, canonical transaction ID, unlocking
scripts/signatures against previous locking scripts, lock-time and sequence
semantics, coinbase maturity, and chain context. The transaction-ID hash is
still unselected, so the caller supplies the identifier.

`insert_trusted` is intentionally low-level: it does not prove that a block
reward or transaction output was valid. It must only be used after the relevant
consensus checks. The module is in-memory only and does not yet provide durable
database storage, block disconnect/rollback, reorganization handling, or
mempool conflict tracking. Coinbase creation and reward accounting remain
separate.

## Tests

Unit tests cover a successful spend, already-spent and duplicate inputs,
missing inputs, value overspend, output collisions, empty input/output cases,
and unchanged state after rejected transitions. These tests are committed but
must be run by CI before the code is considered validated.

## Design reference

The UTXO model consumes previous outputs and creates new outputs; each output
can be spent only once, and input value minus output value is the transaction
fee. See the [Bitcoin Developer Guide: Transactions and UTXOs](https://developer.bitcoin.org/devguide/block_chain.html).

## Reversible transaction batches

`apply_transactions` accepts an ordered slice of non-coinbase transactions
and their caller-computed identifiers. It stages the entire batch on a copy,
so any invalid transaction leaves the original set untouched. The returned
`BlockUndo` can later be passed to `disconnect_transactions`; disconnection
runs in reverse order so same-batch dependencies are restored correctly.

This is not yet a complete block processor. Coinbase/reward outputs, header and
chain-work selection, persistent undo files, durable atomic commits, and
reorganization orchestration still need dedicated implementation. Undo data
must be associated with the exact active block and applied once; the current
in-memory type does not authenticate its origin.
