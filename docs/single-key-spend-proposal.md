# First single-key spend template

**Status:** Owner-approved prototype implementation; not consensus-active.

The repository owner approved the five v1 choices below. The opt-in
authorization validator is implemented in `src/spend_validation.rs` and
exposed as `spend_validation::validate_input_authorizations`.

Do not use this format for real funds or a public network. Transaction IDs,
network-ID constants, canonical transaction decoding, protocol size limits,
full transaction/block validation, and independent review remain incomplete.

## Locking condition

A supported single-key output has exactly 48 bytes:

- 16-byte ASCII domain tag: `SPND/Ed25519/v1\0`;
- 32-byte raw Ed25519 public key.

The tag is followed immediately by the public key. No length prefix,
additional fields, alternate encodings, or trailing bytes are accepted.

The public key is visible in the output. This v1 format does not provide
public-key hash indirection or address privacy.

## Unlocking data

The input's unlocking data is exactly one 64-byte Ed25519 signature. The
public key is read only from the resolved previous output's locking condition;
it is not accepted from the spending input.

## Implemented authorization validation

For each input, in transaction order, the validator:

1. Resolves the outpoint from the supplied UTXO set; missing and duplicate
   outpoints are rejected.
2. Requires the previous output's locking condition to be exactly 48 bytes
   with the exact v1 tag.
3. Extracts the 32-byte public key from that previous output.
4. Requires exactly 64 bytes of unlocking data.
5. Builds the approved signing preimage from the transaction, input index,
   resolved previous output, and supplied 32-byte network identifier.
6. Verifies the exact preimage bytes using strict Ed25519.

The read-only function does not mutate UTXO state. The module also exposes
`apply_authorized_transaction`, which validates every input first and then
calls the existing atomic UTXO transaction transition. Its tests cover a
successful spend and prove that failed authorization or a failed value/state
transition leaves the UTXO set unchanged. The caller must still use the
consensus-assigned network ID and perform all remaining transaction checks.

## Current limits

This is an authorization primitive, not a complete transaction validator.
It does not yet enforce canonical transaction decoding, transaction-ID
derivation, global transaction/script size limits, fees, maturity, lock-time,
block context, or consensus-selected network constants. It does not yet
integrate automatically into the UTXO state-transition or block-validation
entry points. Unknown locking templates are rejected by this validator.

No multisignature, timelocks, general-purpose scripts, key derivation, key
hashes, or address encoding are defined by this v1 template.

## Test coverage

The implementation tests valid single-input and multi-input spends, rejects
an invalid signature on a later input, and covers a different network,
modified transaction effects, wrong unlocking length, non-canonical locking
condition, missing UTXO, and duplicate inputs. It also tests successful guarded
UTXO application and confirms failed authorization/state transitions leave
the UTXO set unchanged. Consensus-selected network constants, transaction-ID
hashing, and integration into block/mempool consensus entry points are still
required before activation.
