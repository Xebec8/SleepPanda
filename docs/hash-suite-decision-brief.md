# Hash-suite decision and implementation record

**Status:** Owner-approved decisions implemented as a reusable prototype in `src/transaction_hash.rs`. This does not activate a complete transaction consensus rule or finalize network-specific resource limits.

## Approved v1 decisions

The owner approved all five recommendations:

1. SHA-256, one invocation, 32-byte output for transaction IDs, authentication IDs, and public-key hashes.
2. TxId excludes unlocking data; AuthId includes the complete unlocking data.
3. Exact domain tags:
   - `SleepPanda/TxId/v1\0`
   - `SleepPanda/AuthId/v1\0`
   - `SleepPanda/PubKeyHash/v1\0`
4. Display 32 digest bytes as lowercase hexadecimal in natural byte order, without reversal.
5. Defer block-ID and Merkle hashing to a separate specification.

The NUL terminator is one literal zero byte in each domain tag.

## Canonical transaction encodings

Both encodings use little-endian integers and fixed field order.

Unsigned transaction encoding:

1. Version: `u32`.
2. Input count: `u32`.
3. Per input: previous transaction ID (32 bytes), output index (`u32`), sequence (`u32`). Unlocking data is omitted entirely, including its length.
4. Output count: `u32`.
5. Per output: value (`u64`), locking-script length (`u32`), exact locking-script bytes.
6. Lock time: `u32`.

Full authenticated encoding uses the same order, but for each input includes unlocking-data length (`u32`) and bytes after output index and before sequence. It matches the existing full transaction serializer.

## Implementation

`src/transaction_hash.rs` now provides:

- `serialize_unsigned_transaction`
- `serialize_full_transaction`
- `transaction_id`
- `authentication_id`
- `public_key_hash`

SHA-256 is provided by the `sha2` crate. All three hash functions use the exact approved domain tags. Public-key hashing accepts exactly 32 raw Ed25519 public-key bytes.

Serialization requires an explicit `TransactionEncodingLimits` argument. This intentionally avoids silently inventing consensus limits for maximum transaction bytes, input/output counts, script sizes, or unlocking-data sizes. Each field is checked against the caller-supplied limits before it is appended to the encoded buffer. The caller must supply trusted limits from its network configuration.

The module includes independent SHA-256 known-answer values computed with Python's standard `hashlib.sha256` for a fixed sample transaction and public key. Tests also cover unlocking-data exclusion from TxId, inclusion in AuthId, equality of the full encoding with the existing serializer, and limit enforcement.

## Known-answer vectors

For the fixed sample transaction in `src/transaction_hash.rs`:

| Result | Expected lowercase hex |
| --- | --- |
| TxId | `72bc1361bdc4d836e2ccf3bd04ce36d02f0149ef232af2502195e1a4dc0aab9a` |
| AuthId | `8ee13512623f542c8370bbed5ca80875e46ba5217e9ddee7a866c854c46243e5` |
| PubKeyHash of 32 bytes `0x42` | `645332a7292e5072bbf6a3a06a6ab9ad91c841f63b24c527de3c28550502cd4f` |

These vectors freeze the byte-level examples for the prototype; they are not a substitute for cross-language review before mainnet.

## Still not implemented or approved

- Mainnet, testnet, and regtest network-ID byte values.
- Final consensus transaction-size, input/output-count, and script-size limits.
- Canonical transaction decoder and rejection of trailing/truncated wire encodings.
- Replacing caller-supplied transaction IDs in UTXO, block, mempool, journal, and wallet paths.
- Block IDs, Merkle leaves/nodes, and block commitment rules.
- Address prefixes, checksums, and address serialization.
- End-to-end integration into block validation and transaction relay.

Do not treat these primitives as production consensus until those remaining rules are specified, independently reviewed, and integrated consistently.
