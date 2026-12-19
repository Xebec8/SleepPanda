# Transaction and script validation decision record

**Status: partially implemented prototype; not yet a complete, frozen consensus rule set.** This audit compares the current transaction path with the approved v1 baseline in `docs/consensus-v1-spec.md`. It records what code currently enforces and what must be approved or completed; it does not silently promote prototype behavior into consensus.

## Implemented components found

| Area | Current implementation | Remaining qualification |
|---|---|---|
| Canonical transaction encoding | `src/transaction.rs` encodes fixed-width integers and little-endian lengths, rejects truncation/trailing bytes, and supports caller-supplied bounds. | The module's top-level comments still describe transaction-ID hashing as deferred, which is stale relative to the approved hash suite. Verify all decoders/hashers use the same canonical encoding and final network limits. |
| TxId/AuthId/public-key hash | `src/transaction_hash.rs` implements the approved domain-separated SHA-256 functions; TxId excludes unlocking data and AuthId includes it. | Add independent cross-implementation vectors and enforce one frozen set of numeric limits throughout block, mempool, wallet, and mining paths. |
| Signature primitive | `src/signature.rs` uses strict Ed25519 verification. `src/signing.rs` builds a domain-separated transaction preimage using a 16-byte network ID. | Network ID values remain unassigned. Cross-network positive/negative vectors and independent signing-preimage vectors are still required. |
| Spend authorization | `src/spend_validation.rs` recognizes one exact locking condition: `SPND/Ed25519/v1\0` followed by a 32-byte public key; unlocking data must be exactly one 64-byte signature. It checks duplicate/missing inputs and verifies each signature against the resolved UTXO. | This is a narrow single-key template, not a general script virtual machine. The approved consensus spec does not yet fully specify this script language/template as the sole normative spend condition. Explicit owner approval and a complete byte-level rule set are required before treating it as consensus. |
| Block transaction structure | `src/block_transactions.rs` enforces transaction version 1, coinbase position/null outpoint, ordinary input/output presence, reserved-outpoint exclusion, lock_time zero, and final sequences. | Confirm exact coinbase unlocking-data constraints once the numeric resource profile and committed extra-nonce format are approved. |
| UTXO transition | `src/block_transaction_transition.rs` stages ordinary transactions in order, verifies authorization, applies same-block dependencies sequentially, calculates fees, and commits only after preflight succeeds. Contextual mode enforces coinbase maturity. | This component explicitly leaves canonical TxId derivation, Merkle checks, block limits, and other block-context validation to callers. End-to-end composition must be proven rather than inferred from this module alone. |

## Owner decision proposal

The minimal v1 spend-language proposal is [`v1-spend-template-approval-proposal.md`](v1-spend-template-approval-proposal.md). It recommends freezing the existing single-key Ed25519 template only, with unknown scripts rejected and no general script VM in v1. This is a proposal, not owner approval; the implementation and independent conformance gates remain open.

## Consensus decisions still required

1. **Normative locking conditions:** approve whether v1 supports only the current single-key Ed25519 template or a defined script language. Specify exact locking bytes, public-key encoding, unlocking-data format, signature rules, failure behavior, and version/upgrade policy.
2. **Signature message:** freeze the exact preimage fields, byte order, domain separation, network binding, input-index semantics, and previous-output commitment. The existing code is a candidate implementation; independent vectors must pin every byte.
3. **Transaction versions and finality:** the approved spec requires ordinary transactions to have `lock_time == 0` and every input sequence equal to `0xffffffff`; the structural validator implements these rules. Confirm the supported transaction version and coinbase-specific exceptions in the canonical profile.
4. **Coinbase authorization exception:** coinbase input is not signature-authorized. Define the final committed extra-nonce/template mutation format without changing the approved TxId commitment implicitly.
5. **Value and issuance accounting:** ensure all ordinary input/output sums, fee totals, subsidy deltas, coinbase outputs, and cumulative issuance use checked arithmetic and the exact parent-branch state. Genesis allocation treatment is separately unresolved in `docs/genesis-profile-decision-record.md`.
6. **Resource policy:** select and benchmark maximum block/transaction bytes, input/output counts, locking-script bytes, unlocking-data bytes, and coinbase data bytes. Apply identical limits before allocation and across every ingress/egress path.
7. **Complete composition:** the production acceptance path must derive TxIds itself, verify transaction order and Merkle root, enforce exact-branch UTXO and maturity rules, validate scripts/signatures, calculate fees and reward cap, and stage an atomic state transition. Callers must not be able to supply arbitrary transaction IDs or bypass a validation stage.
8. **Independent conformance:** publish positive and negative vectors for canonical encodings, TxId/AuthId, signature preimages, valid/invalid signatures, malformed scripts, duplicate/missing inputs, double spends, same-block dependencies, finality, fees, coinbase reward limits, and maturity boundaries. Obtain independent review.

## Specific audit findings and cautions

- The current `spend_validation.rs` documentation itself calls the single-key rule a proposed template/prototype. Do not treat its existence as approval of a general script system or of the only permitted production script.
- The transaction data model stores locking and unlocking scripts as opaque byte vectors. No general opcode interpreter, script execution budget, stack/element limit, or script-version dispatch is present in the inspected path.
- Strict Ed25519 verification is a useful primitive, but it does not define the complete spend language or make arbitrary script bytes valid.
- `block_transaction_transition.rs` accepts transaction IDs from its caller. The caller's obligation to supply canonical IDs must be removed or enforced at the production consensus boundary.
- The spec's Section 12 requires the complete signature/script, duplicate-input, UTXO, and same-block dependency checks to be composed before block acceptance. Existing modules cover meaningful pieces but their module-level contracts explicitly leave important checks to callers.
- This is a source-level audit of the inspected modules, not a claim that every call site or every consensus edge case has been independently verified.

## Freeze gate

Do not declare transaction/script consensus complete, enable public-network transaction validation, or expose a production wallet format until the owner approves the normative spend template/script rules and network IDs, numeric resource limits are selected, all checks are composed behind one fail-closed validation boundary, and independent vectors/review pass.
