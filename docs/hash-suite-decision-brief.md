# Hash-suite decision brief

**Status:** Decision brief only. No hash choice in this document is active consensus, and no transaction-ID or address hash implementation is authorized by this draft.

SleepPanda needs stable identifiers before transactions can safely be placed in blocks, referenced by later spends, or used by wallets. The existing \`Transaction::serialize()\` includes unlocking data, so it must not be hashed as a transaction ID if the intended rule is that signatures do not change the transaction ID.

## Recommended v1 decisions for owner review

| Purpose | Recommendation | Reason |
| --- | --- | --- |
| Digest primitive for identifiers | SHA-256, one invocation, 32-byte output | Widely implemented, easy to test independently, and avoids adding an unnecessary second hash invocation |
| Transaction ID (TxId) | \`SHA256("SleepPanda/TxId/v1\\0" || canonical unsigned transaction)\` | Stable when unlocking signatures change; supports references to outputs |
| Authentication ID (AuthId) | \`SHA256("SleepPanda/AuthId/v1\\0" || canonical full transaction)\` | Distinguishes different authenticated serializations without changing TxId |
| Public-key hash | \`SHA256("SleepPanda/PubKeyHash/v1\\0" || raw 32-byte Ed25519 public key)\` | Fixed-size input and explicit purpose separation |
| Display convention | 32 digest bytes shown as lowercase hex in byte order, without reversing | Avoids importing Bitcoin's historical display-byte reversal convention |
| Block ID / Merkle hashing | Defer separate specification | Must be designed together with header serialization and RandomX PoW validation; do not reuse TxId by assumption |

The proposed TxId and AuthId tags are exact ASCII bytes followed by one NUL byte. They are not human-readable prefixes and are not interchangeable.

## Required canonical transaction encodings

The unsigned transaction encoding should contain, in order:

1. Transaction version: \`u32\` little-endian.
2. Input count: \`u32\` little-endian.
3. For each input: 32-byte previous TxId, output index (\`u32\` little-endian), and sequence (\`u32\` little-endian). Unlocking data is excluded.
4. Output count: \`u32\` little-endian.
5. For each output: value (\`u64\` little-endian), locking-script length (\`u32\` little-endian), then exact locking-script bytes.
6. Lock time: \`u32\` little-endian.

The full authenticated encoding uses the same field order but includes each input's unlocking-data length (\`u32\` little-endian) and unlocking-data bytes after its output index and before its sequence, matching the current \`Transaction::serialize()\` layout.

All counts and lengths must be bounded by protocol limits before allocation or hashing. The current prototype's \`u32\` representability checks are not a substitute for final consensus size limits. Canonical decoding must reject trailing bytes, truncated fields, and alternate encodings.

## Compatibility and security boundaries

- SHA-256 here is an identifier primitive only. It does not replace RandomX proof of work and does not change the mining hash.
- Ordinary Ed25519 continues to sign the exact approved signing preimage; do not silently prehash it or switch to Ed25519ph.
- Domain separation does not make ambiguous serialization safe. The exact field layout, size limits, and byte order are consensus rules.
- TxId exclusion of unlocking data makes it essential to separately retain and validate the authenticated transaction bytes. AuthId is proposed for that distinct identity.
- Public-key hashes and address checksums/prefixes are separate decisions. No wallet address format is specified here.
- Block IDs and Merkle leaf/internal-node hashes must receive their own tags and test vectors; do not infer them from this recommendation.

## Implementation gate

After the owner approves the decisions above (or edits them), implementation should proceed in this order:

1. Add separate canonical unsigned and full-transaction serialization functions with explicit limits and negative tests.
2. Add SHA-256 domain-separated TxId, AuthId, and public-key-hash functions.
3. Publish known-answer vectors containing complete preimages and expected digests, generated and checked by an independent implementation.
4. Only then replace caller-supplied transaction IDs in state-transition APIs. Keep the network identifier as a separately approved, fixed 32-byte consensus parameter.
5. Integrate the same rules into block validation, mempool policy, persistence, and wallet code; do not activate one path independently.

## Owner decisions requested

Please approve or change these specific points before consensus code is written:

1. SHA-256 single invocation for TxId, AuthId, and public-key hash.
2. TxId excludes unlocking data; AuthId includes it.
3. Exact domain tags shown in the recommendation table.
4. Lowercase hex display in natural digest byte order (no byte reversal).
5. Defer block-ID and Merkle hashing to a separate proposal.

Network-ID byte values are deliberately not proposed here. They should be generated as fixed, published values for mainnet, testnet, and regtest only after the network genesis and chain-identity design are settled.
