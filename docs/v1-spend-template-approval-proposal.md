# v1 transaction spend-template approval proposal

**Status: proposed for owner approval; not yet normative.** This proposal deliberately freezes the smallest spend language already represented by the prototype. It does not introduce a general-purpose script VM or infer future opcodes.

## Recommended v1 rule

V1 supports exactly one ordinary-output locking condition: a single Ed25519 public-key authorization.

- Locking script: exactly 48 bytes: ASCII `SPND/Ed25519/v1` followed by one NUL byte, then the raw 32-byte Ed25519 public key.
- Unlocking data: exactly 64 bytes containing one canonical Ed25519 signature.
- Signature verification: strict Ed25519 verification over the exact preimage below. No DER encoding, key hashing, signature suffix, optional stack values, or alternate encodings.
- Any other locking-script prefix, length, or content is unsupported and invalid to spend under v1. Unknown scripts fail closed; there is no anyone-can-spend fallback.
- V1 has no general script interpreter, branches, stack, multisig, hashlocks, timelocks, or script upgrade opcodes. Such functionality requires a separately versioned and activated consensus change.

The exact genesis output remains the separately approved one-byte `OP_RETURN` script and is unspendable. It is not an ordinary spend template.

## Signature message

For each input independently, Ed25519 signs the exact byte sequence:

1. ASCII domain `SleepPanda/TxSig/v1` plus one NUL byte;
2. the fixed 16-byte locally selected network signing ID;
3. transaction version as little-endian u32;
4. input count as little-endian u32, then for every input in order: raw 32-byte previous TxId, output index little-endian u32, sequence little-endian u32;
5. output count as little-endian u32, then for every output in order: value little-endian u64, locking-script length little-endian u32, and locking-script bytes;
6. lock time little-endian u32;
7. the signed input's zero-based index as little-endian u32;
8. the referenced previous output's value little-endian u64, locking-script length little-endian u32, and locking-script bytes;
9. one byte `0x01` identifying the sole v1 SIGHASH_ALL mode.

Unlocking data is excluded from the preimage. Every input signature commits to all transaction inputs, sequences, and outputs, as well as the selected network and the spent output's amount and locking script. There are no alternate sighash modes in v1. The previous output MUST be resolved from validated branch-specific UTXO state, never trusted from transaction-provided data.

## Transaction structure and finality

- Only transaction version 1 is valid in v1.
- Every ordinary transaction has at least one input and at least one output.
- Every ordinary transaction has `lock_time == 0` and every input sequence exactly `0xffffffff`.
- Relative and absolute timelocks are unsupported.
- The reserved null outpoint is coinbase-only. A block has exactly one coinbase at index zero; it is not signature-authorized.
- Ordinary transactions cannot create or spend the current block's coinbase outputs. Coinbase maturity remains 100 blocks.
- Duplicate inputs, missing inputs, unsupported locking scripts, malformed unlocking data, invalid signatures, value creation, overflow, and double spends are invalid.
- All value arithmetic is checked. Fees are input value minus output value. Coinbase output total cannot exceed the branch-derived subsidy plus valid transaction fees; subsidy issuance remains bounded by the 22,000,000 SPND cap.

## Validation boundary

A production block validator must own the entire fail-closed sequence: canonical bounded decoding; derive TxIds/AuthIds itself; check transaction order and Merkle root; enforce transaction/block resource limits; resolve inputs against the exact parent-branch staged UTXO view; enforce coinbase and finality rules; verify every signature; process same-block dependencies in order; calculate fees/reward; and stage UTXO, undo, cumulative-work, and active-tip changes atomically. No caller-supplied TxId or skipped validation stage may be trusted.

Mempool admission and wallet construction must use the same network identity, spend-template parser, signing preimage, and numeric transaction limits as block validation.

## Compatibility and activation

This is a v1-only rule set. Unknown transaction versions and locking templates are rejected, not interpreted permissively. Any future script language or additional spend template requires a new explicit version/activation decision and independent compatibility vectors; it must not reinterpret historical v1 outputs.

## Existing implementation correspondence and gaps

The current prototype already has the 48-byte locking template, exact 64-byte unlocking data, strict Ed25519 verification, network-bound SIGHASH_ALL preimage, and rejection of unsupported scripts. The source-level implementation is not yet a complete consensus boundary: transaction IDs are still caller-supplied in some transition APIs, resource limits are not frozen network parameters, and end-to-end validation composition plus independent vectors/review remain required.

The signing preimage and Ed25519 vector in `src/signing.rs` are useful implementation vectors, not a substitute for independent reproduction. Required additional vectors include every network ID; each preimage field mutation; wrong network; wrong previous-output value/script; malformed public keys/signatures; unsupported scripts; duplicate/missing inputs; same-block dependencies; coinbase maturity boundaries; fees and reward caps; and overflow/limit rejection.

## Owner decision requested

Approve or reject the recommended single-key-only v1 spend template and exact signature-message rules above. Approval would freeze the spend-language design, but would not mark transaction validation complete or remove the remaining resource-limit, extra-nonce, full-composition, and independent-review gates.
