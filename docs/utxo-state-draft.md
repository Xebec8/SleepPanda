# UTXO state transition prototype

SleepPanda has a deterministic, in-memory unspent transaction output (UTXO)
set in `src/utxo.rs`. It uses an ordered map keyed by `OutPoint`, making
state iteration deterministic. It also records reversible state changes for
non-coinbase transactions, ordered batches, and a block's coinbase outputs.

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
- Connect ordinary transactions and coinbase outputs as one atomic block transition.
- Enforce that total coinbase output value does not exceed the next scheduled subsidy plus fees computed from the validated ordinary transactions.
- Insert coinbase outputs after ordinary transactions, preventing same-block spends under this prototype's rules.
- Disconnect the block by reversing ordinary transactions and removing its coinbase outputs.

## Deliberate boundaries

This is a state primitive, not full consensus validation. Before calling
`apply_transaction`, a future block/transaction validator must verify
transaction encoding and size limits, canonical transaction ID, unlocking
scripts/signatures against previous locking scripts, lock-time and sequence
semantics, coinbase maturity, and chain context. The transaction-ID hash is
still unselected, so the caller supplies the identifier.

`insert_trusted` is intentionally low-level: it does not prove that a block
reward or transaction output was valid. It must only be used after the relevant
consensus checks. The module is in-memory only and does not yet provide durable database
storage, chain-tip/work selection, reorganization orchestration, coinbase
maturity, or mempool conflict tracking. The block API receives the coinbase
outputs and canonical transaction identifier from its caller; it does not
construct or structurally validate a coinbase transaction.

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

The `apply_block` prototype accepts coinbase outputs, an already-derived
coinbase transaction ID, an ordered list of ordinary transactions, and the
cumulative subsidy issued before the block. It computes ordinary transaction
fees from UTXO inputs and validates the coinbase output total against the
scheduled subsidy plus those fees. It stages all changes and returns a
`BlockUndo`; `disconnect_transactions` reverses ordinary transactions and
removes coinbase outputs atomically. Ordinary transactions are applied before
coinbase outputs are inserted, so this prototype disallows same-block spends
of coinbase outputs. Coinbase maturity policy is not yet implemented.

This is still not a complete block processor. Header and chain-work selection,
canonical transaction-ID derivation, coinbase transaction structure, script
validation, persistent undo files, durable database commits, and
reorganization orchestration still need dedicated implementation. Undo data
must be associated with the exact active block and applied once; the current
in-memory type does not authenticate its origin.


## Snapshot persistence prototype

The `utxo_store` module adds a versioned binary snapshot format and
`UtxoStore::save_atomic` / `UtxoStore::load` APIs. Records are serialized in
the UTXO map's deterministic outpoint order. The format includes a magic
prefix, format version, record count, bounded script lengths, and an FNV-1a
64-bit checksum for accidental-corruption detection. The checksum is not
cryptographic and does not authenticate state.

Saving writes a uniquely named sibling temporary file, calls `sync_all`,
renames it over the destination, and syncs the parent directory on Unix.
The parent directory must already exist and only one writer may publish to a
given path at a time. Atomic replacement and durability depend on the
underlying filesystem and platform. This is a single-file snapshot prototype,
not a multi-file database transaction.

The snapshot does not yet persist the active block hash/height, cumulative
subsidy, chain-work state, block undo records, or a write-ahead log. It does
not make block application and disk publication one atomic operation. A node
must not treat this as crash-safe chainstate until those pieces and recovery
protocols are implemented and tested. The checksum is not suitable for
consensus, adversarial tamper detection, or proof of state validity.


## Append-only chainstate journal prototype

`ChainstateJournal` appends a framed record containing a monotonically increasing
sequence, block height, parent and current block hashes, cumulative subsidy
issued, a complete deterministic UTXO snapshot, and an opaque serialized undo
payload supplied by the block layer. Each record has a version, explicit
lengths, and an FNV-1a checksum. `append_commit` calls `sync_data` before
reporting success. Recovery validates sequence and parent/height continuity,
rejects complete records with invalid checksums, and truncates an incomplete
final frame before future appends.

This is intentionally a full-after-image journal prototype, not a page-level
ARIES WAL. It rewrites the full UTXO snapshot per block, does not itself encode
or validate `BlockUndo`, and does not apply/replay individual deltas. The undo
payload is opaque and its format/versioning remains the caller's responsibility.
Only one writer is supported. There is no checkpoint/log compaction, process
locking, fault-injection matrix, or cross-platform durability proof. Do not use
this as production crash recovery until those issues and the transaction
boundary between in-memory block application and durable journal append are
fully specified and tested.


### Typed block undo encoding

`BlockUndo::serialize` and `BlockUndo::deserialize` now provide a versioned,
deterministic binary representation of spent outputs, created outpoints, and
coinbase-created outpoints. The decoder rejects unsupported versions,
truncation, trailing bytes, excessive record counts, scripts over 1 MiB, and
payloads over 64 MiB; allocation counts are bounded against the remaining
input. `ChainstateJournal::append_block_commit` stores this typed encoding,
and `RecoveredChainstate::decode_undo` restores it for block disconnection.

This makes the journal's undo payload structured rather than caller-defined
opaque bytes. It does not prove that the undo corresponds to the recorded block:
the block-validation/chainstate integration must ensure the undo was generated
from the exact connected block and must apply it only to the matching active
tip. The journal still writes full UTXO after-images, is single-writer, and is
not yet production crash recovery.



### Durable block-commit boundary

`ChainstateJournal::connect_block_and_commit` now stages block application against a cloned UTXO set, validates the coinbase reward through the existing block transition, serializes the resulting `BlockUndo`, appends the resulting full-state journal record, and waits for `sync_data` before publishing the staged set to the caller's in-memory state. Validation or journal errors leave the caller's set unchanged. Tests cover a successful durable commit and an invalid coinbase that neither changes memory nor creates a journal.

A sync error has an unavoidable uncertain-outcome window: the OS may have persisted a complete valid record even when the caller receives an I/O error. After restart, journal recovery is authoritative. This API still assumes a single writer and caller-supplied validated block metadata; it does not solve concurrent writers, chain selection, or reorganization coordination.
