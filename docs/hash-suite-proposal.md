# SleepPanda hash-suite proposal (not consensus)

**Status:** Discussion draft only. Nothing in this document is active consensus.
The owner-review recommendations and explicit approval checklist are now in
[`hash-suite-decision-brief.md`](hash-suite-decision-brief.md). No implementation
may rely on these choices until they are reviewed, approved, and moved into the
normative protocol specification with test vectors.

## Goals

SleepPanda needs distinct, deterministic hash constructions for transaction
identifiers, authentication identifiers, public-key identifiers, and proof-of-work
inputs. The design should:

- make each purpose cryptographically distinct through domain separation;
- hash canonical byte encodings, never ambiguous concatenations;
- define byte order, lengths, versions, and excluded fields explicitly;
- provide stable test vectors before consensus code is written.

## Candidate digest primitive

Proposed primitive: **SHA-256, one application-level invocation**, producing
32 bytes. Domain separation is provided by a purpose-specific prefix in the
hashed preimage rather than by reusing one untagged digest for unrelated jobs.

This is a proposal, not a final choice. The protocol must explicitly decide
whether any construction needs double-SHA-256. Bitcoin's historical use of
double-SHA-256 is not, by itself, a reason to apply it to every SleepPanda hash.
Changing the number of hash invocations after launch would change identifiers
and potentially consensus, so the choice must be settled before use.

## Candidate domain tags

The following ASCII tags are illustrative and not frozen:

| Purpose | Candidate tag |
| --- | --- |
| Transaction identifier | `SleepPanda/TxId/v1\0` |
| Authentication identifier | `SleepPanda/AuthId/v1\0` |
| Public-key identifier | `SleepPanda/PubKeyHash/v1\0` |
| Block identifier | `SleepPanda/BlockId/v1\0` |

Each tag includes a purpose and version. The zero byte is a delimiter, not a
substitute for specifying the remaining serialization. Tags must be compared
as exact bytes and must never be inferred from display strings.

## Candidate identifier semantics

### Transaction identifier (TxId)

Candidate formula:

`SHA256(TxIdTag || CanonicalUnsignedTransaction)`

The unsigned transaction encoding would include the transaction version,
inputs, outputs, and all non-authentication consensus fields. It would exclude
unlocking data and signatures. Every variable-length field must use a
canonical, bounded length encoding. Integer widths and endianness must be fixed.

### Authentication identifier (AuthId)

Candidate formula:

`SHA256(AuthIdTag || CanonicalFullTransaction)`

The full encoding would include the same transaction fields plus all
authentication data in canonical input order. This gives a stable identifier
for the exact authenticated serialization while allowing TxId to remain
independent of signature bytes.

The protocol must decide whether AuthId is needed on the wire, for relay
deduplication, or only for diagnostics. It must also define whether any
authentication fields are normalized or excluded.

### Public-key identifier

Candidate formula:

`SHA256(PubKeyHashTag || 32-byte-Ed25519-public-key)`

This proposal hashes the raw 32-byte public key, not a textual or hexadecimal
encoding. A future address format could encode this 32-byte result, but address
versioning, network prefixes, and checksums are separate design decisions.

## Signature message: do not silently prehash

The Ed25519 verifier currently verifies the exact message bytes passed to it.
That is intentional: it does not hash or serialize a transaction itself.

Candidate signing construction:

`Ed25519.Sign(private_key, SigMsgTag || CanonicalSigningPayload)`

The signing tag and payload must be specified as exact bytes, including which
input is being authorized and which transaction fields are committed to.
A signing payload should prevent a signature for one input or network from
being replayed as authorization for another.

This proposal does **not** recommend hashing the signing payload before passing
it to ordinary Ed25519. Ed25519 and Ed25519ph are distinct modes; using a
SHA-256 digest as the message is not a substitute for selecting and specifying
Ed25519ph. If prehashing is desired, that requires a separate explicit review.

## Serialization requirements

Before any hash is consensus-active, its preimage format must define:

1. A fixed serialization version.
2. Exact tag bytes and exact field order.
3. Fixed-width integer sizes and byte order.
4. Canonical variable-length integer and byte-string encodings.
5. Maximum lengths and rejection rules for non-canonical encodings.
6. Precisely which fields are included and excluded.
7. Whether a transaction's input/output ordering is consensus-significant.
8. Known-answer test vectors containing the complete preimage and expected
   32-byte digest.

No hash function can repair ambiguous serialization. Concatenated fields must
be self-delimiting or fixed-width.

## Open decisions before implementation

- Approve SHA-256 single invocation, or select another precisely defined suite.
- Confirm the proposed domain tags and versioning convention.
- Confirm TxId excludes authentication and AuthId includes it.
- Decide whether AuthId is required in the protocol.
- Define the exact signing payload, network binding, and per-input commitment.
- Decide public-key hash and address-version formats.
- Define block-ID hashing separately from the RandomX proof-of-work digest.
- Publish independent test vectors and review cross-language implementations.

## Security and compatibility notes

Domain separation reduces accidental cross-purpose reuse; it does not replace
canonical serialization, signature validation, or protocol versioning.
A hash-suite change after launch can alter transaction identifiers, block
identifiers, wallet addresses, or consensus validation. These formats must
therefore be frozen only through an explicit protocol decision and validated
against independent implementations before mainnet activation.

The current Ed25519 verifier is only a primitive. It does not yet authenticate
transactions, define scripts, validate ownership of UTXOs, or establish a
wallet/address format.
