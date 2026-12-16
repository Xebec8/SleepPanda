# Transaction authentication and signature-validation design

**Status:** Prototype implementation exists; consensus activation is incomplete. The repository contains strict Ed25519 verification, a deterministic signing-preimage builder, single-key input authorization, an atomic authorization-plus-UTXO helper, and block/mempool paths that call the authorization validator. These are implemented prototype rules, not a frozen network consensus specification. Transaction signing remains incomplete until the network identifier, hash/key-hash/TxId/AuthId suite, canonical wire decoding and limits, script/output rules, and full block/chainstate integration are finalized and reviewed. Do not use the current prototype for real funds or a public network.

## Why this is the next milestone

The current code now has a proposed Ed25519 spend-authorization path: `validate_input_authorizations` checks each input against its referenced UTXO, and the guarded block-transaction transition and mempool admission call it. However, lower-level UTXO mutation remains deliberately authorization-agnostic, transaction IDs are still supplied or derived by separate prototype code, and the protocol constants and complete wire/consensus rules are not yet frozen. The presence of these call sites is not proof that every possible block-acceptance, recovery, import, or wallet path enforces the same rules.

This proposal narrows the first implementation to one simple, auditable spend type rather than introducing a general-purpose scripting language.

## Recommended first-version scope

1. One standard single-key output type; the current prototype embeds the raw public key in a tagged locking script, while a P2PKH-like commitment remains an alternative design requiring an explicit decision.
2. Ed25519 public keys and signatures, using a maintained Rust implementation and strict verification.
3. No script virtual machine, multisignature, timelocks, or arbitrary script opcodes in the first version.
4. Unknown or non-standard output types are not spendable under the first-version rules.
5. Consensus validation is deterministic and separate from mempool policy.

These remain proposed v1 rules, not frozen network decisions. The current prototype uses `ed25519-dalek` 2.x through the `ed25519-dalek = "2.1"` dependency declaration, strict Ed25519 verification, and a 32-byte public key. Dependency resolution must be pinned reproducibly before release. Address encoding is not implemented.

## Proposed standard output and spend

The current prototype does **not** implement the public-key-hash/unlocking-pair layout described in the earlier proposal. It currently uses a 48-byte locking script consisting of the 16-byte tag `SPND/Ed25519/v1\0` followed by the raw 32-byte Ed25519 public key; each input's unlocking data is exactly the 64-byte signature. The verifier:

- rejects incorrect lengths and non-canonical encodings;
- extracts the public key from the recognized locking-script template (no public-key-hash function is currently implemented);
- verifies the signature against the exact per-input signing message;
- rejects any alternative encoding or trailing bytes.

The address format remains unimplemented. If introduced, it should be a separate user-facing encoding with an explicit network/version prefix and checksum; address text must never be a consensus input.

## Signature message format

The candidate format is implemented in `src/signing.rs` and specified in `docs/signing-message-proposal.md`. `build_signing_preimage` accepts the network identifier and referenced previous output as context; callers must obtain that previous output from validated chainstate. It serializes but does not hash the preimage or independently prove the UTXO is valid. The current authorization validator resolves the previous output from the supplied UTXO set before building the message.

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

The transaction ID and authentication ID prototype algorithms are implemented in `src/transaction_hash.rs`, but their use is not yet a frozen network consensus decision. Before activation, select and specify:

- exact algorithm and version;
- domain separation between transaction IDs, public-key hashes, signature messages, Merkle leaves, and Merkle internal nodes;
- exact byte order and display convention;
- whether the transaction ID includes unlocking data.

The current prototype follows the split described above: TxId is derived from the transaction serialization with unlocking data excluded, while AuthId commits to the full serialized transaction. This reduces TxId changes caused by signature encoding while retaining a commitment to the full transaction. The exact hash construction, domain separation, byte/display conventions, and integration with Merkle roots, block IDs, wallets, and storage must be reviewed and frozen consistently before activation.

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

This design is not a security audit. Before mainnet, the chosen cryptographic library and protocol must receive independent review; network IDs and all hash-suite constants must be frozen; canonical decoding and resource limits must be enforced on every ingress path; consensus test vectors must be published; fuzzing and cross-platform tests must pass; and every block, recovery, reorganization, and mempool path must enforce the same spend rules before committing state. A passing Rust unit-test suite alone is not evidence that the network is safe for real funds.
