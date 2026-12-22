# Genesis profile decision record

**Status: partial owner decisions recorded; no complete launchable genesis profile is defined.** The exact canonical genesis coinbase transaction encoding, timestamps, zero-allocation policy, target policy, and nonce-search procedure are approved. Numeric mainnet/testnet targets, generated genesis headers/nonces, and final independently verified genesis identifiers remain unresolved.

## What is already fixed by the approved v1 baseline

- Genesis is height 0; its first child is height 1.
- The block header is exactly 116 bytes, with the field layout and byte order specified in Section 2.1 of the consensus spec.
- The block identifier is the RandomX digest of those exact 116 serialized header bytes, stored in natural byte order. The core RandomX v1 profile is approved; independent vectors, cross-platform equivalence, reproducible-build evidence, and independent review remain verification gates.
- The header Merkle root commits to the ordered transaction TxIds using the domain-separated Merkle rule in Section 3.
- Every block contains at least one transaction. A v1 coinbase is at transaction index zero and has the reserved null outpoint described in Section 4.
- Genesis timestamps are owner-approved fixed Unix-second values: mainnet `1798761600` (2027-01-01T00:00:00Z), testnet `1798761601` (2027-01-01T00:00:01Z), and regtest `1798761602` (2027-01-01T00:00:02Z). These are constants, never generated at startup.
- Each network needs its own fixed genesis identity, mapped to its distinct 16-byte network ID.
- The monetary schedule defines a 22,000,000 SPND subsidy-issuance cap, a 3,000,000 SPND initial tranche, 50 SPND initial subsidy, and 1 SPND later subsidy. The owner has approved zero spendable genesis allocation on mainnet, testnet, and regtest. Genesis creates no spendable SPND and contributes zero to cumulative subsidy issuance; the first ordinary block at height 1 is eligible for the normal 50 SPND initial subsidy, subject to the usual reward cap and validation rules.
- Chainstate recovery currently accepts a trusted genesis hash and delegates genesis validation to a caller-provided validator. There is no canonical genesis constructor or production profile in `src/node_chainstate.rs`.

## Recorded decisions and remaining per-network items

Mainnet, testnet, and regtest each require a complete, immutable genesis manifest. The following genesis transaction structure is already owner-approved; the remaining work is derivation, network binding, and independent verification:

1. **Genesis transaction set (approved exact encoding):** exactly one version-1 coinbase transaction and no additional transactions. It has one null-outpoint input with empty unlocking data and final sequence, and exactly one output with value zero and locking script exactly `6a` (`OP_RETURN`); lock time is zero. The canonical serialized bytes are determined by the v1 transaction serializer.
2. **Genesis allocation policy (approved):** zero spendable genesis allocation is approved for all three networks. The approved single zero-value unspendable coinbase output creates no spendable value, and genesis contributes zero to cumulative subsidy issuance. The first ordinary block at height 1 follows the normal 50 SPND initial subsidy schedule.
3. **Coinbase encoding:** the exact genesis coinbase bytes, including the one-byte `6a` script and empty unlocking data, are approved. The ordinary-block committed extra-nonce rule is separate and does not alter the genesis encoding.
4. **Header fields:** version 1 and a 32-byte all-zero previous-block identifier are fixed by the v1 header/genesis convention. The owner approved fixed timestamps: mainnet `1798761600`, testnet `1798761601`, regtest `1798761602` (UTC 2027-01-01 00:00:00, 00:00:01, and 00:00:02 respectively). Target policy is approved: mainnet/testnet initial targets and PoW limits are to be calibrated from documented RandomX hashrate benchmarks for the 60-second block interval; regtest uses the maximum 256-bit target (`ff` repeated 32 bytes) for easy local mining. Final mainnet/testnet numeric targets and nonce values remain unresolved. Timestamp values MUST be serialized as unsigned 64-bit little-endian Unix seconds.
5. **Proof-of-work procedure:** the final RandomX release/build profile and genesis key/seed interpretation. Genesis nonce search is approved: for each network, start at nonce zero and test successive unsigned 64-bit values in ascending order against that network's approved target; choose the first valid nonce. Do not wrap. If the nonce space is exhausted, fail and revisit the profile rather than silently changing another header field. The all-ones target is permitted only for regtest/easy local mining; it MUST NOT be used for mainnet or testnet. Mainnet/testnet initial targets must be benchmark-calibrated and independently reviewed.
6. **Network binding:** the exact 16-byte network ID, profile version, genesis header bytes, and resulting 32-byte genesis identifier for that network.
7. **Distribution and reproducibility:** the canonical manifest location, deterministic generation procedure, and independent implementation/vector review.

Testnet and regtest may intentionally use different parameters or allocations, but their choices must be explicit and their network IDs and genesis identifiers must not collide with mainnet or each other.

## Required derivation and acceptance checks

For every network, publish a machine-readable manifest and a human-readable review record containing at least:

- profile name and version;
- fixed 16-byte network ID;
- complete ordered genesis transaction encodings;
- each genesis output's amount and locking data;
- total genesis-created value and its issuance-accounting treatment;
- exact 116-byte serialized header;
- transaction IDs and independently calculated Merkle root;
- RandomX profile identifier, key/seed inputs, and resulting 32-byte digest;
- fixed genesis block identifier and expected target comparison;
- explicit statement of whether genesis-created value is spendable, and under what rules.

Independent implementations must reproduce, byte-for-byte, the transaction IDs, Merkle root, serialized header, RandomX digest, and genesis identifier. Negative vectors must reject altered transaction order, altered output amount/script, changed timestamp/nonce/target, wrong network ID, and any noncanonical encoding. Startup must fail closed if a configured genesis manifest, computed identifier, or network identity does not match the compiled/approved profile.



## Approved genesis RandomX key

The project owner approved this deterministic genesis-only key rule on 2026-12-19:

`genesis_key = SHA256("SleepPanda/RandomX/genesis-key/v1\\0" || network_id)`

Here `network_id` is the exact 16-byte network-specific signing ID already approved in `network-id-assignment-record.md`; the domain string is the exact ASCII byte sequence including its terminating NUL. The resulting 32 digest bytes are used directly as the RandomX key. This rule applies only to height-zero genesis hashing. For every non-genesis candidate, the approved schedule remains unchanged: use the raw 32-byte identifier of the scheduled ancestor on the candidate's exact parent branch. No extra hashing or transformation is applied to that ancestor identifier.

## Current implementation gap

`NodeChainstateConfig` requires the caller to provide a 32-byte genesis hash, while `NodeChainstate::recover_with_consensus` delegates genesis validation to a callback. This is a useful trust boundary, not a canonical network definition: a caller can currently supply values, but the repository does not establish which values are authoritative. A production daemon must load only a complete, approved, versioned network profile and verify its genesis manifest before opening chainstate.

## Approved canonical genesis coinbase encoding

The project owner approved the following exact structural encoding on 2026-12-19, using the canonical v1 transaction serializer (all integers and lengths little-endian u32/u64 as defined in `src/transaction.rs`):

- Transaction version: `1`.
- Exactly one input. Its previous transaction ID is 32 zero bytes and output index is `0xffffffff` (the null coinbase outpoint).
- Input unlocking data: empty (serialized length `0`).
- Input sequence: `0xffffffff`.
- Exactly one output: value `0` atomic units; locking script is exactly the single byte `6a` (`OP_RETURN`).
- Lock time: `0`.
- No other genesis transactions.

This is an unspendable zero-value output and creates no spendable issuance. The coinbase's empty unlocking data is a genesis-specific fixed encoding; it does not define or replace the still-open committed extra-nonce format for ordinary mining templates. The canonical serializer determines the count and length fields; implementations MUST NOT introduce alternate encodings.

## Approved canonical genesis manifest format

The project owner approved one canonical JSON manifest per network at `networks/<network>/genesis-v1.json`, with `<network>` exactly `mainnet`, `testnet`, or `regtest`. The manifest is the version-controlled source of truth; generated Rust constants and runtime profile values must be derived from it, never maintained as independent competing definitions.

The schema is fixed as follows:

- UTF-8 JSON, deterministic pretty-printing, stable field order, and a trailing newline; no comments, duplicate keys, floating-point values, or unknown fields.
- `schema_version` is integer `1`; `profile_version` is an explicit string; `network` is the exact directory name.
- All byte strings are lowercase, even-length hexadecimal without a `0x` prefix. Numeric consensus values are unsigned decimal JSON integers. Timestamps are Unix seconds.
- Required sections: `network_identity` (16-byte signing ID and 4-byte P2P magic), `consensus` (header version, genesis timestamp, previous ID, RandomX release/commit, genesis-key rule, ordinary key schedule, target/PoW-limit policy), `genesis_transaction` (canonical serialized transaction bytes, TxId), and `genesis_header` (serialized 116-byte header, Merkle root, target, nonce, RandomX digest, block ID).
- Fields not yet approved or computed are explicitly `null`; each such field is listed in a top-level `unresolved_fields` array. A manifest containing any unresolved consensus or derived field is a draft and MUST NOT be loaded by a production node.
- Derived fields are verified by recomputation. A mismatch, noncanonical encoding, unknown field, or unresolved required field MUST fail closed.

The three manifests may be drafted now, but remain non-authoritative until targets, nonce search results, complete header/block identifiers, and independent vectors are finalized. Independent implementations must parse the schema and reproduce all derived values byte-for-byte.

## PoW target calibration procedure

The reproducible benchmark and exact-integer target derivation are specified in [`pow-target-calibration-protocol.md`](pow-target-calibration-protocol.md). No reference machine has been selected and no mainnet/testnet benchmark has been run; numeric targets and PoW limits remain unresolved.

## Owner decisions still outstanding

- Benchmark and approve numeric mainnet/testnet targets; execute the approved ascending nonce search for each network and approve the resulting nonce and complete header; fixed timestamps and the canonical genesis coinbase encoding are approved as recorded above.
- Obtain independent byte-level and consensus review before treating any genesis identifier as authoritative.

Until these decisions and the other profile blockers are resolved, no production genesis constants or `NetworkProfile::*` constructors should be added. Test fixtures are not production genesis definitions.
