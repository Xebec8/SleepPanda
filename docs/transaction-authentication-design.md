# Transaction authentication and signature-validation design

**Status:** Design proposal. The repository contains a strict Ed25519 verification primitive, RFC 8032 known-answer test, and an implementation of the repository-owner-approved signing preimage format in `src/signing.rs`. Nothing in this document is activated consensus. Transaction signing remains incomplete until hash/key-hash/transaction-ID rules, script rules, size limits, and full spend validation are specified and reviewed. Do not use the current transaction prototype for real funds or a public network.

## Why this is the next milestone

The current `Transaction` type serializes inputs and outputs, but its own module explicitly defers transaction IDs, signatures, scripts, and complete validation. The UTXO transition code also documents that callers remain responsible for script/signature validation and canonical transaction IDs. Those responsibilities must be specified before a node can safely accept a spend.

This proposal narrows the first implementation to one simple, auditable spend type rather than introducing a general-purpose scripting language.

## Recommended first-version scope

1. One standard single-key output type: pay-to-public-key-hash (P2PKH-like).
2. Ed25519 public keys and signatures, using a maintained Rust implementation and strict verification.
3. No script virtual machine, multisignature, timelocks, or arbitrary script opcodes in the first version.
4. Unknown or non-standard output types are not spendable under the first-version rules.
5. Consensus validation is deterministic and separate from mempool policy.

These are recommendations for review, not frozen decisions. Ed25519 is proposed because it has compact keys/signatures and broad implementation support. The exact crate/version, key encoding, address encoding, and signature domain must be reviewed and pinned before implementation.

## Proposed standard output and spend

A standard locking condition commits to a 32-byte Ed25519 public-key hash. The unlocking data contains exactly the public key and 64-byte signature in a canonical encoding. The verifier:

- rejects incorrect lengths and non-canonical encodings;
- hashes the supplied public key using the specified key-hash function and compares it byte-for-byte with the output commitment;
- verifies the signature against the exact per-input signing message;
- rejects any alternative encoding or trailing bytes.

The address format is a separate user-facing encoding of the network/version prefix and key hash, with a checksum. Address text is never used directly as a consensus input. The checksum and human-readable prefix must be fixed before wallets are released.

## Signature message format

The repository-owner-approved candidate format is implemented in `src/signing.rs` and specified in `docs/signing-message-proposal.md`. The builder accepts the network identifier and the referenced previous output as caller-supplied context; callers must obtain that previous output from validated chainstate. The builder does not hash the preimage or verify the UTXO. The following requirements explain the security intent and remaining validation obligations.

## Signature message requirements

The signature must authorize the transaction's complete economic effect and be bound to the specific input being spent. The signing message should commit to:

- a fixed SleepPanda transaction-signature domain tag and signature-version number;
- transaction version and lock time;
- every input outpoint and sequence, in canonical order;
- every output value and locking script, in canonical order;
- the index of the input being authorized;
- the referenced previous output's value and locking script;
- an explicit sighash mode (initially, all inputs and all outputs only).

The signing preimage must exclude the unlocking data/signatures themselves to avoid circular signing. Do not use ambiguous concatenation: use the frozen canonical serialization or explicit length prefixes. A signature from another chain, protocol, transaction version, input, or sighash mode must not be valid.

The first release should support only the all-inputs/all-outputs mode. Partial-output or anyone-can-pay modes add complexity and should not be introduced until there is a concrete requirement and a separate review.

## Hashing and transaction identifiers

The transaction ID algorithm is still open. Before implementation, select a collision-resistant hash construction and specify:

- exact algorithm and version;
- domain separation between transaction IDs, public-key hashes, signature messages, Merkle leaves, and Merkle internal nodes;
- exact byte order and display convention;
- whether the transaction ID includes unlocking data.

A reasonable proposal is to derive the txid from the canonical transaction serialization with unlocking data excluded, and separately derive a witness/authentication hash from the full serialization. This reduces txid changes caused by signature encoding while retaining a commitment to the full transaction. This choice affects Merkle roots, block IDs, wallets, and storage; it must be frozen consistently across all implementations before activation.

No code should silently substitute SHA-256, double-SHA-256, or another hash without a documented consensus decision and known-answer vectors.

## Required transaction validation order

For each non-coinbase transaction, a block validator should:

1. Enforce canonical decoding, size/count limits, and supported transaction version.
2. Reject empty inputs/outputs and duplicate input outpoints.
3. Resolve every input against the UTXO view that includes earlier transactions in the same block, but excludes outputs spent earlier.
4. Reject missing, already-spent, immature, or otherwise unspendable inputs.
5. Enforce the supported output/script templates and canonical unlocking-data format.
6. Verify every input signature against its referenced UTXO and the same transaction-wide signing message rules.
7. Sum input and output values with checked arithmetic; reject value creation.
8. Apply lock-time/sequence rules only after their exact semantics and comparison rules are specified. Until then, do not pretend these fields enforce a lock.
9. Compute the canonical transaction identifier and reject duplicate transaction IDs/output collisions.
10. Apply all spends and creates atomically; calculate fees only from validated input/output values.

A failure at any step must leave the active UTXO state unchanged. Coinbase validation remains a separate path and must not accept ordinary input signatures as a substitute for reward validation.

## Malleability and encoding rules

- Use one canonical serialization for each valid transaction.
- Reject non-minimal or alternate encodings rather than normalizing attacker-provided bytes silently.
- Fix the public-key encoding and reject invalid curve points.
- Use strict signature verification; do not accept malformed or non-canonical signatures.
- Bind signatures to SleepPanda and the signature version with domain separation.
- Decide whether witness data is excluded from txid before implementing Merkle commitments.
- Ensure a transaction cannot be reinterpreted differently by different supported platforms.

## Test vectors required before activation

- Valid signature and public-key-hash spend.
- Wrong key, wrong signature, modified output, modified input order, modified sequence, modified lock time, and wrong previous-output value/script.
- Cross-network and cross-protocol signature replay attempts.
- Invalid public keys, malformed signatures, truncated/oversized unlocking data, and trailing bytes.
- Duplicate inputs, missing inputs, double spends, output collisions, and checked-arithmetic overflow.
- Canonical serialization and txid/witness-hash vectors.
- Atomic rollback when any input in a multi-input transaction fails.
- Identical results across Linux, Windows, and macOS builds.

## Open decisions for review

| Decision | Current recommendation | Must be settled before |
|---|---|---|
| Signature algorithm | Ed25519 (provisionally approved; verifier prototype added) | Signing-message and wallet integration |
| First spend template | Single-key public-key-hash | Wallet/address work |
| Script VM | None in v1 | Any script execution |
| Sighash mode | All inputs + all outputs | Signing implementation |
| Transaction ID | Canonical non-unlocking serialization | Merkle/block integration |
| Authentication hash | Full serialization, separately domain-tagged | Witness storage/relay |
| Lock-time semantics | Defer; reject unsupported use or require neutral values | Lock-time activation |
| Address encoding | Versioned network prefix + checksum | Public wallet release |

## Security and launch gate

This design is not a security audit. Before mainnet, the chosen cryptographic library and protocol must receive independent review; consensus test vectors must be published; fuzzing and cross-platform tests must pass; and the complete node must validate signatures before changing chainstate. A passing Rust unit-test suite alone is not evidence that the network is safe for real funds.
