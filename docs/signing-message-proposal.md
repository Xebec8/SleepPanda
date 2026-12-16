# Transaction signing-message format (approved implementation draft; not consensus-active)

**Status:** The repository owner approved this format for implementation. The
serializer is implemented in `src/signing.rs` with deterministic encoding tests.
This does not activate transaction-signature consensus: network identifiers,
transaction versions, script rules, size limits, and full spend validation
remain unfinalized. Do not use for real funds or a public network.

**Cross-specification conflict (launch blocker):** `docs/consensus-v1-spec.md` §10
currently requires fixed 16-byte network identifiers, while this signing-message
implementation and the preimage layout below use 32 bytes (`NETWORK_ID_LENGTH` in
`src/signing.rs`). These are incompatible wire/consensus requirements. The 32-byte
length here is an implementation-draft choice only; it does not override the
consensus-v1 specification. Do not activate signing or spend validation until
the project owner selects one length and both specifications, APIs, and test
vectors are updated consistently. No mainnet, testnet, or regtest identifier
values are assigned by this note.

## Objective

Define one signing message for the first proposed spend template: a single
Ed25519 key authorizes one input of a UTXO transaction. A valid signature
should commit to the complete transaction effect, the specific input, the
referenced previous output, and the intended SleepPanda network.

The first proposed sighash mode is **ALL**: every input and every output is
committed. No partial-input or partial-output modes are proposed for v1.

## Proposed preimage layout

The candidate message is the following concatenation, in exactly this order:

1. ASCII domain tag `SleepPanda/TxSig/v1\0`.
2. A fixed 32-byte network identifier, assigned and published before network
   launch. It must be distinct for mainnet, test networks, and regtest.
3. Transaction version as an unsigned 32-bit little-endian integer.
4. Input count as an unsigned 32-bit little-endian integer.
5. For each input, in transaction order:
   - previous transaction identifier: exactly 32 bytes;
   - previous output index: unsigned 32-bit little-endian;
   - sequence: unsigned 32-bit little-endian.
6. Output count as an unsigned 32-bit little-endian integer.
7. For each output, in transaction order:
   - value: unsigned 64-bit little-endian atomic units;
   - locking-script length: unsigned 32-bit little-endian;
   - locking-script bytes.
8. Transaction lock time as an unsigned 32-bit little-endian integer.
9. Input index being authorized as an unsigned 32-bit little-endian integer.
10. Referenced previous output value as unsigned 64-bit little-endian atomic
    units.
11. Referenced previous output locking-script length as an unsigned 32-bit
    little-endian integer, followed by the exact locking-script bytes.
12. Sighash mode byte: `0x01` for ALL.

The input section intentionally omits unlocking data. The preimage commits to
all outpoints and sequences, all outputs, lock time, and the specific input's
previous-output value and locking condition. Input order remains significant.

## Ed25519 operation

Under this proposal, the signing operation is ordinary Ed25519 over the exact
preimage bytes:

`signature = Ed25519.Sign(private_key, signing_preimage)`

Verification passes those same exact bytes to the existing strict verifier.
This proposal does not hash the preimage first and does not select Ed25519ph.
If a prehash mode is ever considered, it must be reviewed and specified as a
separate cryptographic mode rather than being substituted implicitly.

## Validation requirements

Before constructing or verifying the message, a validator must:

- decode the transaction canonically and enforce the final size/count limits;
- ensure the input index is in range;
- resolve that input's outpoint to the exact previous UTXO;
- ensure the UTXO is present and spendable under the applicable consensus rules;
- use the resolved UTXO value and locking script, not values supplied by the
  transaction being authorized;
- reject unsupported sighash mode bytes;
- reject any non-canonical or truncated field encoding.

The same previous-output context must be used by the signer and validator.
A signature does not itself prove that the referenced output exists or remains
unspent; those are chainstate-validation responsibilities.

## Security properties intended

- **Transaction integrity:** changing any input outpoint, input sequence,
  output value, output script, transaction version, or lock time changes the
  signed bytes.
- **Input binding:** the input index and previous-output data bind the signature
  to one specific spend.
- **Network separation:** a signature made for one network is invalid on a
  network with a different network identifier.
- **Domain separation:** the fixed tag distinguishes transaction authorization
  from other Ed25519 uses.
- **No circularity:** unlocking data and signatures are omitted from the
  preimage, so the message does not depend on the signature being generated.

These properties depend on the final encoding being unique and on validators
deriving previous-output context from validated chainstate.

## Published signing known-answer vector

The following deterministic vector exercises the exact preimage layout and ordinary Ed25519 operation. The network identifier and key are test fixtures only; the repeated-byte network ID is **not** a proposed or assigned mainnet identifier. The private seed is the public RFC 8032 test seed and must never be used for funds.

- Transaction: the two-input, two-output fixture in `src/signing.rs`'s `sample_transaction` test helper, with first input unlocking data `de ad`.
- Input index: `1`.
- Resolved previous output: value `5000` atomic units; locking script `a1 a2 a3`.
- Test network identifier: 32 bytes of `99`.
- Ed25519 private seed: `9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60`.
- Public key: `d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a`.
- Signing preimage (195 bytes, hexadecimal):

```text
536c65657050616e64612f54785369672f76310099999999999999999999999999999999999999999999999999999999999999990200000002000000111111111111111111111111111111111111111111111111111111111111111103000000feffffff222222222222222222222222222222222222222222222222222222222222222207000000fdffffff02000000e8030000000000000100000051d0070000000000000200000052532a00000001000000881300000000000003000000a1a2a301
```

- Signature (64 bytes, hexadecimal):

```text
6754987c8684f96d5cc00ceb3b4102ed33229418832183e9054c410d64e335c84ad7af2a925033ec9dff8bf664e139345925141bd211adfffc3b8fe3139cbd0e
```

The unit test `published_ed25519_signing_known_answer_vector_matches` checks the preimage, public key, and signature against these constants. The expected signature was independently generated with Python's `cryptography` Ed25519 implementation. This vector checks byte-level agreement; it does not assign network IDs or activate consensus rules.

## Remaining protocol decisions before consensus activation

1. Approve or replace the exact tag bytes and network-identifier size/source.
2. Approve the field order and integer widths.
3. Set strict maximum transaction, input, output, and script sizes.
4. Decide whether the current transaction version and serialization layout
   should be retained or replaced before launch.
5. Define the supported locking-script template and canonical unlocking-data
   encoding.
6. Decide whether sequence and lock time are active consensus fields or must
   be fixed to neutral values in the first release.
7. Approve the ALL-only sighash byte and prohibit unknown values.
8. Finalize TxId/AuthId and key-hash algorithms separately in the hash-suite
   specification; this signing preimage proposal does not settle them.

## Required known-answer tests

Before activation, publish complete test vectors containing the transaction,
resolved previous output, input index, network identifier, complete preimage
hex, public key, signature, and expected verification result. Negative vectors
must change one field at a time, including each output, each input, input index,
previous-output amount/script, network identifier, transaction version, and
lock time. Include malformed/truncated encodings and unsupported sighash modes.

At least two independent implementations should produce byte-identical
preimages and verification results on Linux, Windows, and macOS.

## Relationship to the current prototype

The existing `Transaction::serialize` method includes unlocking data and is
not this signing-message serializer. The current transaction module also does
not yet enforce canonical decoding, protocol size limits, UTXO existence,
signature validation, or complete spend rules. Do not treat this proposal as
implemented functionality.
