# UTXO state transition prototype

SleepPanda now has a deterministic, in-memory unspent transaction output (UTXO)
set in `src/utxo.rs`. It uses an ordered map keyed by `OutPoint`, making
state iteration deterministic.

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
