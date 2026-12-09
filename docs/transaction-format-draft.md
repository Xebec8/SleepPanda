# UTXO transaction prototype

**Status:** Initial transaction structures and deterministic serialization are implemented. This is not yet a finalized network transaction format or a complete transaction validator.

## Data model

The Rust transaction module defines:

- `OutPoint`: a 32-byte transaction identifier plus a 32-bit output index.
- `TxInput`: a previous outpoint, unlocking data, and sequence.
- `TxOutput`: an amount in atomic units and locking-script bytes.
- `Transaction`: version, inputs, outputs, and lock time.

The current serializer writes integers and lengths in little-endian order. Input/output counts and script lengths use explicit 32-bit lengths. This is a provisional format chosen for deterministic prototype behavior, not a claim of compatibility with Bitcoin serialization.

## Fee accounting

`fee_from_input_values` accepts the resolved value of each input UTXO, in input order. It uses checked 64-bit addition and rejects transactions whose outputs exceed their inputs. The caller must first verify that each outpoint exists, is unspent, and is spendable. This helper does not resolve UTXOs or verify signatures/scripts.

The UTXO model and fee rule follow the general transaction accounting pattern documented in the [Bitcoin Developer Reference](https://developer.bitcoin.org/reference/transactions.html): inputs consume previous outputs, outputs create new spendable outputs, and the difference is the transaction fee. SleepPanda's wire format and consensus rules remain independent and must be specified explicitly.

## Deliberately not finalized

- Transaction identifier hash and byte-order convention.
- Signature algorithm, address encoding, and script language.
- Canonical script rules, maximum transaction/script sizes, and malformed encoding rejection.
- UTXO database, duplicate-input/double-spend prevention, and atomic state updates.
- Coinbase/reward transaction encoding and maturity.
- Lock-time and sequence semantics.
- Mempool policy and fee-rate rules.

Do not use this prototype format for real funds or a public network until these rules are frozen, implemented, tested with cross-platform vectors, and independently reviewed.
