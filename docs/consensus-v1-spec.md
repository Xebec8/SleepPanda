# SleepPanda v1 block-consensus specification

**Status: Approved design baseline; not yet launch-ready.** This document records the ten recommendations approved by the project owner on 2026-12-10. It is the authoritative design baseline for v1 block-validation work. It does not activate a network or resolve the separately listed launch parameters.

## 1. Scope and terminology

- Amounts are integer atomic units: 1 SPND = 100,000,000 atomic units.
- Subsidy issuance follows the existing monetary schedule: 50 SPND per block until 3,000,000 SPND of cumulative subsidy has been issued, then 1 SPND per block, with the final subsidy truncated to the exact remaining amount and no subsidy after the 22,000,000 SPND cap.
- Transaction fees transfer existing value and do not count as newly issued subsidy.
- Heights are zero-based: genesis is height 0; its first child is height 1.
- A candidate block at height H extends exactly one parent at height H-1.
- Hashes and identifiers are represented as 32 raw bytes. For proof-of-work comparison, digest and target bytes are unsigned big-endian integers.
- Consensus validation is performed against the exact parent branch, never a global height-only view.

The words MUST, MUST NOT, and SHOULD describe requirements for a conforming v1 implementation.

## 2. Block header, identifier, and proof of work

### 2.1 Header encoding

The v1 header is exactly 116 bytes:

| Offset | Length | Field | Encoding |
|---:|---:|---|---|
| 0 | 4 | version | unsigned 32-bit little-endian |
| 4 | 32 | previous block identifier | raw bytes |
| 36 | 32 | transaction Merkle root | raw bytes |
| 68 | 8 | timestamp | unsigned Unix seconds, 64-bit little-endian |
| 76 | 32 | target | unsigned 256-bit big-endian |
| 108 | 8 | nonce | unsigned 64-bit little-endian |

No padding, optional fields, alternate encodings, or trailing bytes are permitted. A decoder MUST reject any header whose length is not exactly 116 bytes.

### 2.2 Block identifier

The canonical block identifier is the 32-byte RandomX proof-of-work digest of the exact serialized 116-byte header. There is no second SHA-256 block-ID hash in v1.

A validator MUST recompute the digest. It MUST interpret the digest and target as unsigned big-endian integers and accept proof of work only if the digest integer is less than or equal to the target integer.

The digest bytes are stored and transmitted unchanged; they are not reversed for display, parent references, or index keys.

The v1 RandomX profile selection is approved as follows: upstream RandomX v2.0.1 at immutable commit `aaafe71322df6602c21a5c72937ac284724ae561`; the exact 116-byte canonical header is the hash input; the key is the raw 32-byte block identifier at the scheduled ancestor height, with no additional hashing or byte transformation; key epochs are 2,048 blocks with a 64-block activation lag and genesis-key behavior before the first activation; ancestor selection is from the candidate's exact parent branch. Light mode and full-memory mode are both permitted implementations and MUST produce byte-identical 32-byte digests for every identical key/input pair, including after rekeying. A node MUST treat RandomX initialization or execution failure as a validation/operational error and MUST NOT accept the block or substitute another algorithm. Independent known-answer vectors and cross-platform equivalence remain mandatory verification gates; this profile selection does not claim those gates have passed.

### 2.3 Target validation

A header target MUST be nonzero, MUST NOT exceed the network proof-of-work limit, and MUST equal the independently calculated expected target for the candidate height and exact parent branch. A miner-supplied target is never authoritative.

The owner-approved target-selection policy is: mainnet and testnet initial targets/network PoW limits MUST be calibrated from documented RandomX hashrate benchmarks on named reference hardware to target the 60-second block interval, then independently reviewed before activation. No numeric mainnet/testnet target or PoW limit is approved yet. Regtest uses the maximum unsigned 256-bit target, encoded as 32 bytes of `0xff` (`2^256 - 1`), for easy local mining only. At this value every possible 256-bit RandomX digest satisfies `digest <= target`; it MUST NOT be used for mainnet or testnet. Genesis target fields MUST equal their respective network's approved initial target/limit. The numeric mainnet/testnet values remain launch gates; retarget-boundary semantics are specified normatively in Section 11.2.

### 2.4 Genesis nonce selection

For each network's genesis header, nonce search MUST start at unsigned 64-bit value zero and test successive nonce values in ascending order, using the network's approved genesis target and the approved RandomX genesis-key procedure. The selected nonce is the first value whose RandomX digest, interpreted as an unsigned big-endian integer, is less than or equal to that target. Search MUST NOT wrap after `2^64 - 1`. If no nonce satisfies the target, genesis generation MUST fail; implementations MUST NOT silently alter the timestamp, transaction set, Merkle root, target, or any other header field to obtain a match. The complete resulting header and digest MUST be independently reproduced before the genesis identifier is made authoritative.

## 3. Transaction identifiers and Merkle commitment

### 3.1 Transaction identifiers

The previously approved transaction hash suite remains in force:

- TxId = SHA256(SleepPanda/TxId/v1 followed by a NUL byte, then canonical unsigned transaction encoding). Unlocking-data lengths and bytes are excluded.
- AuthId = SHA256(SleepPanda/AuthId/v1 followed by a NUL byte, then canonical full transaction encoding). Unlocking data is included.
- Public-key hash = SHA256(SleepPanda/PubKeyHash/v1 followed by a NUL byte, then raw 32-byte Ed25519 public key).
- Each digest is 32 bytes, stored in natural byte order. No byte reversal is applied.

The canonical transaction encodings and caller-supplied resource limits are defined by the approved hash-suite implementation and its tests. Consensus network limits still need to be selected and supplied by network configuration.

### 3.2 Merkle tree

Every block MUST contain at least one transaction. Every transaction, including the coinbase, appears exactly once in the Merkle leaves and in block order.

- Each leaf is the raw 32-byte TxId. Leaves are not pre-hashed.
- For each parent node, calculate SHA256 over the exact byte sequence: SleepPanda/MerkleNode/v1, one NUL byte, the 32-byte left child, then the 32-byte right child.
- If a level has an odd number of nodes, duplicate its final node as its right sibling.
- If there is exactly one transaction, the Merkle root is that transaction's raw TxId, unchanged.
- The header's Merkle-root field MUST equal the resulting 32-byte root.

### 3.3 Merkle known-answer vectors

The following vectors use these raw 32-byte TxId leaves:

- A = 0000000000000000000000000000000000000000000000000000000000000001
- B = 0000000000000000000000000000000000000000000000000000000000000002
- C = 0000000000000000000000000000000000000000000000000000000000000003

Expected results:

| Input leaves | Expected Merkle root |
|---|---|
| A | 0000000000000000000000000000000000000000000000000000000000000001 |
| A, B | 840fee9199d11e6ce08a3cf84993af065309b4e466ea278d1d7e608283f0603c |
| A, B, C | d9326916006b022e5dc65e4b4b710aab4f21fd9e7afbe638b6148378b8e7b1c0 |

For three leaves, the first level is H(A,B) and H(C,C); the root is H(H(A,B),H(C,C)). Here H(L,R) is the domain-separated internal-node function defined in Section 3.2. These vectors MUST be embedded in independent implementations before consensus activation.

## 4. Coinbase and block reward

### 4.1 Coinbase structure

A v1 block MUST contain exactly one coinbase transaction at transaction index zero. The coinbase reuses the existing transaction structure and MUST have exactly one input whose previous outpoint is reserved:

- previous transaction ID: 32 zero bytes;
- previous output index: 0xffffffff.

No ordinary transaction may use this reserved null outpoint. The coinbase input is not signature-authorized. Coinbase unlocking data is bounded by the final network transaction/block limits. The coinbase may create one or more ordinary outputs.

The coinbase TxId is calculated with the approved unsigned transaction encoding; its unlocking data is therefore excluded from TxId and from the Merkle commitment. For every non-genesis v1 block, the coinbase MUST have at least two outputs: output 0 is the miner payout; output 1 MUST have value zero and locking script exactly 26 bytes, encoded as `6a18` followed by the 16 ASCII bytes `SPND/CBExtra/v1` plus NUL, followed by an unsigned 64-bit extra-nonce value in little-endian. The initial extra nonce is zero. No other output is an extra-nonce commitment. This output is unspendable and MUST be excluded from the UTXO set and spendable reward accounting. Coinbase unlocking data MUST be empty. Genesis is exempt and MUST retain its separately specified single zero-value output with locking script `6a`.

The node exclusively owns the extra-nonce counter; workers receive immutable work. The counter advances by checked increment only after exhaustion of the 64-bit header nonce space. The node MUST retire the old job, rebuild the coinbase/TxId/Merkle root/header, assign a strictly greater job ID, and publish new work. Neither counter may wrap. If both counters are exhausted, mining MUST stop explicitly. Restart may reset the extra nonce only if all prior jobs are invalidated. A block validator MUST independently parse and enforce the exact commitment encoding. The 26-byte script counts against all applicable transaction, block, and coinbase resource limits. AuthId is not used as the block's transaction commitment.

**Nonce constraint and status:** changing only coinbase unlocking data does not change TxId or the Merkle root. The committed extra-nonce format defined above is the approved v1 solution for nonce-space rollover; it does not change the TxId rule. Production readiness still requires implementation, exact parsing, and independent vectors for values 0, 1, and u64::MAX, rollover, stale-job rejection, and restart/job invalidation. These are verification and implementation gates, not unresolved format-design decisions.

### 4.2 Genesis coinbase

For mainnet, testnet, and regtest, the genesis block MUST contain exactly one transaction: its coinbase. That coinbase MUST contain exactly one output with value zero and locking script exactly the single byte `6a` (`OP_RETURN`). Its input MUST use the reserved null outpoint, empty unlocking data, and final sequence; its transaction version MUST be 1 and lock time MUST be zero. Genesis MUST contain no additional transactions and MUST create no spendable value or subsidy issuance. The first ordinary block at height 1 follows the normal 50 SPND initial subsidy schedule, subject to the cumulative issuance cap and ordinary reward validation. This exact canonical encoding was owner-approved on 2026-12-19 and is recorded in `docs/genesis-profile-decision-record.md`; it is not an unresolved script-template choice. Independent reproduction of the serialized transaction, TxId, and per-network genesis vectors remains a verification gate.

### 4.3 Reward limit

The sum of coinbase output values MUST NOT exceed:

subsidy_for_next_block(cumulative_subsidy_issued_before_candidate) + fees_from_valid_ordinary_transactions

The subsidy component is newly issued value and is capped by the 22,000,000 SPND lifetime issuance limit. Fees are existing value transferred to the miner and do not increase cumulative subsidy issuance.

Cumulative subsidy state MUST be derived from the validated parent branch. A block MUST NOT be accepted using a miner-declared subsidy total.

## 5. Coinbase maturity

A coinbase output created in block height H is spendable in a candidate block only if:

candidate_height >= H + 100

The height addition MUST be checked for integer overflow. The maturity check is applied to every coinbase output spent by an ordinary transaction. Non-coinbase outputs are not subject to this maturity rule.

## 6. Timestamp validity

For a candidate extending a parent at height H-1:

1. Collect timestamps from up to the 11 most recent ancestors on that exact parent branch, starting at the parent and walking backward. Use all available ancestors if fewer than 11 exist.
2. Calculate the median of those timestamps.
3. The candidate timestamp MUST be strictly greater than that median.
4. The candidate timestamp MUST NOT be more than 7,200 seconds (2 hours) ahead of the validating node's adjusted wall clock.

The genesis timestamp is fixed by the network's genesis definition. Timestamp validation for a candidate uses the candidate's parent branch, including during fork validation.

The future-time check affects initial relay/acceptance and is node-clock-sensitive. Implementations SHOULD use documented adjusted-time handling. A node MUST NOT permanently invalidate an already stored block solely because its local wall clock later changes. The retarget sampling convention is separate from median-time-past and remains subject to Section 11.

## 7. Same-block transaction dependencies

Ordinary transactions are processed sequentially in block order after the coinbase has been structurally checked:

- An ordinary transaction MAY spend an output created by an earlier ordinary transaction in the same block.
- It MUST NOT spend an output created by a later transaction.
- It MUST NOT spend an output created by the current block's coinbase.
- Duplicate inputs and double spends are invalid.

Validation MUST use a staged, evolving UTXO view so that earlier ordinary transactions' outputs become available to later ordinary transactions. If any transaction or block-level check fails, no partial chainstate changes may be committed.

## 8. Transaction finality

For v1, every ordinary transaction MUST have lock_time == 0. Every input of every ordinary transaction MUST have sequence == 0xffffffff.

Nonzero lock times and non-final sequences are invalid in v1. Absolute and relative timelocks are not supported. Coinbase fields are governed by the coinbase-specific rules and are not treated as ordinary transaction finality fields.

## 9. Resource limits

Numeric resource limits are deliberately **not** selected by intuition. Before mainnet activation, the project MUST benchmark serialization/decoding, signature verification, RandomX validation, peak memory, and block propagation on documented modest reference hardware, then publish explicit values in a versioned network configuration.

At minimum, the configuration MUST define:

- maximum serialized block bytes;
- maximum serialized transaction bytes;
- maximum transactions per block;
- maximum inputs and outputs per transaction;
- maximum locking-script bytes;
- maximum unlocking-data bytes;
- maximum coinbase data bytes.

Parsers MUST enforce per-field and aggregate limits before allocating large buffers. The same values MUST be applied consistently by block validation, transaction relay, wallet construction, and mining-template creation. A node MUST reject a block exceeding any configured limit.

## 10. Network identity

Mainnet, testnet, and regtest MUST use the following distinct, fixed 16-byte transaction-signature network identifiers and 4-byte P2P handshake magic values, approved by the project owner on 2026-12-19:

| Network | Signing network ID (16 bytes) | P2P magic (4 bytes) |
|---|---|---|
| mainnet | `1f05f4b25881dd13b269b674da8e3296` | `2fe36333` |
| testnet | `bdbe803bd825db694a5bdd494d44214a` | `7c1b532a` |
| regtest | `c03507aefea229ae79184803d24ad8fa` | `ac1771d3` |

The constants were assigned by taking the leading bytes of SHA-256 over the exact ASCII domain tag including its NUL terminator (`SleepPanda/network-id/v1\\0` for signing IDs; `SleepPanda/p2p-magic/v1\\0` for handshake magic), followed by the lowercase ASCII network name (`mainnet`, `testnet`, or `regtest`). This derivation is a one-time assignment procedure; conforming nodes MUST use the fixed constants above and MUST NOT derive them dynamically at runtime.

Network identity is selected from trusted local configuration or an explicitly selected network profile. A peer-supplied identifier MUST NOT override local network configuration. Each ID/magic pair still requires binding to its canonical genesis identifier, profile version, and activation policy. Independent positive and negative cross-network signing/handshake vectors remain required.

## 11. Fork choice, difficulty, and other launch-gate parameters

### 11.1 Fork choice

Among fully valid candidate chains, the preferred chain is the one with the greatest cumulative work. For a block with target T, per-block work is:

floor(2^256 / (T + 1))

where T is the unsigned integer represented by the 32-byte big-endian target. Cumulative work is the exact mathematical sum of per-block work for every block from genesis through the tip; implementations MUST use overflow-safe arithmetic and MUST NOT silently wrap or saturate.

Equal-work tips may be selected using a deterministic local tie-break, such as lexicographic ordering of the raw 32-byte block identifiers. The tie-break is a local selection policy, not a validity rule, and peers cannot dictate it.

A reorganization MUST disconnect the old branch and connect the new branch using validated undo data. Chainstate changes and the active-tip update MUST be committed atomically and be recoverable after a crash. A block may contribute work only after full contextual validation.

### 11.2 Parameters not settled by the ten approvals

#### Approved retarget sampling convention

The approved v1 difficulty profile uses Option A, the Bitcoin-style boundary convention:

- A retarget is due when the candidate height is an exact multiple of the interval (currently 2,016).
- For candidate height 2,016, the measured endpoints are the timestamp of its parent at height 2,015 and the timestamp of the ancestor at height 0.
- The measured elapsed time therefore covers 2,015 timestamp gaps, while the current target-timespan proposal is 2,016 × 60 = 120,960 seconds.
- The same pattern repeats at later boundaries. Timestamp selection follows the candidate's exact parent branch.

This is the familiar Bitcoin boundary convention: the interval constant describes the number of blocks in the epoch, while the timestamp difference between the sampled endpoint blocks spans one fewer gap. It is not an arithmetic off-by-one in the timestamp subtraction. Nevertheless, it is a consensus choice and must not be frozen merely because the prototype currently implements it.

The alternative is to define retarget epochs by exactly 2,016 elapsed gaps. One straightforward formulation would place the first retarget at candidate height 2,017, measuring from parent height 2,016 back to height 0, and then repeat every 2,016 candidates. That shifts the first boundary by one block and changes all later boundary heights relative to the current prototype.

The project owner approved Option A and the complete arithmetic package on 2026-12-19. The normative rules are: candidate heights divisible by 2,016 are retarget boundaries; the first retarget is candidate height 2,016, sampling parent height 2,015 and ancestor height 0; target spacing is 60 seconds and denominator is 120,960 seconds; measured elapsed time is clamped to [30,240, 483,840] seconds; the new target is floor(previous target × clamped elapsed / 120,960), capped at the network PoW limit; a zero result is invalid; no retarget occurs before the first boundary; missing sampled ancestry is invalid; and sampling follows the candidate's exact parent branch. Every adjacent timestamp in the sampled branch span MUST be nondecreasing. This timestamp restriction is an explicit v1 consensus rule, additional to median-time-past and the future-time bound. Implementations MUST reject a retarget sample containing a decreasing adjacent timestamp. Tests MUST pin the first two boundaries and at least one fork-specific boundary. The final network PoW limit remains a separate launch gate; the approved RandomX profile's independent vectors and cross-platform equivalence remain verification gates.

The following remain separate decisions or engineering launch gates and are not invented by this document:

- benchmark and independent review of numeric mainnet/testnet initial targets and PoW limits for the 60-second block interval; regtest alone uses `ff` repeated 32 bytes as its intentionally trivial local-mining target;
- independent RandomX known-answer vectors, cross-platform light/full-memory equivalence, and documented build/flag reproducibility;
- genesis header, genesis transaction set, genesis timestamp, and fixed network-specific genesis identifiers; zero spendable genesis allocation is approved for all three networks, with no genesis subsidy issuance and the ordinary initial subsidy schedule beginning at height 1;

- numeric resource limits resulting from benchmark evidence;
- implementation and independent verification of the approved committed coinbase extra-nonce representation compatible with the TxId rule;
- activation/versioning rules and network upgrade policy;
- persistent full-block validation, atomic reorganization, and crash-recovery implementation.

These items MUST be resolved and independently tested before mainnet activation. This document is an approved design baseline, not a claim that a complete node or launch-ready consensus implementation exists.



## 16. Canonical genesis manifest

Each network MUST have exactly one canonical JSON manifest at `networks/<network>/genesis-v1.json`, where the network is `mainnet`, `testnet`, or `regtest`. This manifest is the sole version-controlled source of truth for the network's genesis definition; generated source constants MUST be derived from it.

The v1 manifest uses UTF-8 JSON with deterministic stable field order and a trailing newline. It MUST contain integer `schema_version: 1`, an explicit `profile_version`, the network name, network identity (16-byte signing ID and 4-byte P2P magic), consensus/RandomX parameters, canonical serialized genesis transaction bytes and TxId, and genesis header fields including the serialized 116-byte header, Merkle root, target, nonce, RandomX digest, and block identifier. Byte strings MUST be lowercase even-length hex without a prefix. Numeric consensus values MUST be unsigned decimal integers; timestamps are Unix seconds. No comments, duplicate or unknown keys, floating-point numbers, or alternate encodings are permitted.

Unapproved or uncomputed fields MUST be JSON `null` and enumerated in `unresolved_fields`. Such a draft manifest MUST NOT be accepted by a production node. Production loading MUST reject missing, null, unknown, noncanonical, or inconsistent fields and MUST recompute and compare all derived values. The three manifests are independently reviewed and reproduced before they become authoritative.

## 15. Genesis RandomX key

For height-zero genesis hashing only, implementations MUST derive the 32-byte RandomX key as `SHA256("SleepPanda/RandomX/genesis-key/v1\\0" || network_id)`, where `network_id` is the network's exact approved 16-byte signing ID and the domain is the literal ASCII bytes including the trailing NUL. Use the 32 digest bytes directly as the key. This special case does not alter the ordinary block key schedule: non-genesis candidates use the raw 32-byte identifier of the scheduled ancestor on the candidate's exact parent branch, without additional hashing or transformation. Implementations MUST publish independent known-answer vectors for all three network IDs and genesis headers.

## 12. Required implementation and review gates

Before a block can be accepted by a production node, the implementation must compose, in a deterministic order:

1. bounded canonical block decoding;
2. parent lookup and exact branch/height checks;
3. expected-target calculation and target-field equality;
4. RandomX digest recomputation and proof-of-work comparison;
5. timestamp checks;
6. transaction count/order and Merkle-root validation;
7. coinbase structure, reserved-outpoint, and maturity rules;
8. ordinary transaction finality, signature/script, duplicate-input, UTXO, and same-block dependency checks;
9. fee calculation and coinbase reward cap;
10. staged UTXO/undo construction, cumulative-work update, and atomic persistence/fork-choice update.

Each stage needs positive and negative tests, malformed-input/resource-exhaustion tests, fork-specific tests, and independent known-answer vectors. Existing modules are prototypes and must not be mistaken for a complete block acceptance pipeline.


## 13. Genesis issuance and allocation

The project owner approved zero spendable genesis allocation for mainnet, testnet, and regtest on 2026-12-19. A genesis block MUST NOT create spendable SPND value, and genesis contributes zero to cumulative subsidy issuance. The normal subsidy schedule applies beginning with the first ordinary block at height 1; that block is eligible for the 50 SPND initial subsidy, subject to the cumulative issuance cap and the ordinary coinbase reward rules. The owner also approved the exact genesis coinbase encoding on 2026-12-19: version 1; exactly one input with a 32-byte zero previous transaction ID, output index `0xffffffff`, empty unlocking data, and sequence `0xffffffff`; exactly one output of value zero with locking script exactly `6a` (`OP_RETURN`); and lock time zero. This is the only transaction in the genesis block. All counts and lengths use the canonical v1 serializer's little-endian u32 encoding. This fixed genesis unlocking data does not settle the separate committed extra-nonce format for ordinary mining templates. Implementations MUST reproduce the exact serialized bytes and TxId.


## 14. Fixed genesis timestamps

The project owner approved these immutable v1 genesis timestamp constants on 2026-12-19:

| Network | UTC timestamp | Unix seconds |
|---|---|---:|
| mainnet | 2027-01-01 00:00:00 UTC | `1798761600` |
| testnet | 2027-01-01 00:00:01 UTC | `1798761601` |
| regtest | 2027-01-01 00:00:02 UTC | `1798761602` |

These values MUST be embedded as fixed network-profile constants and serialized as unsigned 64-bit little-endian Unix seconds. They MUST NOT be generated from wall-clock time at startup. The genesis header version is 1 and its previous-block identifier is 32 zero bytes. Network-specific target and nonce values remain unresolved; no genesis hash or profile may be treated as final until those fields and the remaining coinbase encoding are fixed and independently reproduced.

## 13. Activation, versioning, and storage compatibility

V1 consensus rules apply from each network's trusted genesis block (height 0) and to every descendant unless a later separately approved consensus deployment specifies otherwise. V1 defines no generic threshold, miner-signaling, or peer-negotiated activation mechanism. Every future consensus change requires a separately reviewed deployment specification identifying affected networks, a fixed candidate activation height for each network, exact-parent-branch transition semantics, fork behavior, compatibility/downgrade behavior, and independent boundary vectors. If fixed-height activation is unsuitable, the deployment must specify and review a complete alternative state machine; no implicit alternative is defined.

Activation is evaluated using candidate height on its exact parent branch, not wall-clock time, software version, peer claims, or a global height detached from ancestry. A transition block is validated wholly under the rules explicitly assigned to that candidate height. Header, transaction, script, signature-domain, P2P envelope, network magic, miner-work, RandomX, profile, and storage versions are separate namespaces; changing one never implicitly changes another. Unknown consensus or protocol versions fail closed unless a future deployment explicitly defines them. P2P peers and miner clients never select or override local consensus rules; the node validates all data against its locally selected canonical profile.

Persistent chainstate MUST be bound to a canonical profile fingerprint and explicit storage schema version. The fingerprint MUST cover at least network name, genesis identifier, profile version, and all consensus-critical parameters. A mismatch or unsupported schema MUST fail closed before replay or mutation. V1 permits no automatic in-place migration or downgrade. Any future migration requires a separately versioned, crash-safe, reviewed procedure with backup/restore and rollback boundaries. Software release versions are not profile fingerprints.

The policy was approved by the project owner on 2026-12-19. Encoding the fingerprint, implementing storage binding/refusal, and independent compatibility/transition verification remain launch gates.

## 14. V1 ordinary spend authorization

The project owner approved the following normative v1 spend template and signature message on 2026-12-19. V1 supports exactly one ordinary-output locking condition: a single Ed25519 public-key authorization. The locking script MUST be exactly 48 bytes: ASCII `SPND/Ed25519/v1`, one NUL byte, and the raw 32-byte Ed25519 public key. Unlocking data MUST be exactly 64 bytes containing one canonical Ed25519 signature. Verification MUST use strict Ed25519 verification and the exact preimage below. Any other locking-script prefix, length, content, or unlocking-data encoding is invalid; unknown scripts fail closed. V1 has no general script VM, branches, stack, multisig, hashlocks, timelocks, or script-upgrade opcodes. Such features require a separately versioned and activated consensus change. The genesis one-byte `6a` output remains separately defined and unspendable.

For each input, the signature message is the concatenation of: (1) ASCII `SleepPanda/TxSig/v1` plus NUL; (2) the locally selected 16-byte network signing ID; (3) transaction version as little-endian u32; (4) input count as little-endian u32, then each input's raw 32-byte previous TxId, output index little-endian u32, and sequence little-endian u32; (5) output count as little-endian u32, then each output's value little-endian u64, locking-script length little-endian u32, and locking-script bytes; (6) lock time little-endian u32; (7) the signed input's zero-based index little-endian u32; (8) the referenced previous output's value little-endian u64, locking-script length little-endian u32, and locking-script bytes, resolved only from validated exact-branch UTXO state; and (9) the single sighash byte `0x01` (SIGHASH_ALL). Unlocking data is excluded. No alternate sighash modes exist in v1.

Ordinary transactions MUST be version 1, contain at least one input and one output, have lock_time zero and all input sequences `0xffffffff`. Relative/absolute timelocks are unsupported. The reserved null outpoint is coinbase-only. Blocks have exactly one coinbase at index zero. Ordinary transactions cannot spend outputs created by the current block; coinbase maturity is 100 blocks. Duplicate/missing inputs, unsupported scripts, malformed signatures, invalid signatures, overflow, double spends, and value creation are invalid. All value arithmetic is checked; fees are input value minus output value; coinbase spendable outputs cannot exceed branch-derived subsidy plus valid fees, and total subsidy remains capped at 22,000,000 SPND.

The owner-approved spend-template decision freezes the policy, not production completeness. The validator must derive TxIds/AuthIds, verify the Merkle root, enforce limits, resolve branch-specific UTXOs, verify every signature, process same-block dependencies in order, calculate fees/reward, and stage state changes atomically. Independent vectors and review remain required.
