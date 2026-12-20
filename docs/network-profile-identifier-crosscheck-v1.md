# Canonical profile identifier cross-check v1

**Status: Step 2 review finding; no schema approval or consensus-rule change.**

This review compared the proposed identifiers and ordered fields in `network-profile-canonical-schema-v1.md` with the normative design baseline in `consensus-v1-spec.md` and the current profile blocker/reconciliation records. It is a semantic documentation cross-check, not independent implementation verification.

## Matches at the design level

The proposed identifiers for the 116-byte header, RandomX digest block ID, network-derived genesis key, scheduled ancestor key, branch selection, retarget Option A arithmetic, timestamp rules, transaction finality, Ed25519 spend template, issuance schedule, and fail-closed activation generally describe the approved rules in the consensus specification. Their exact encoding strings remain proposals until the schema is approved and vectors pin their meaning.

## Concrete consistency issue: coinbase extra nonce

The consensus spec has contradictory launch-gate status for the ordinary coinbase extra-nonce commitment:

- §4.1 normatively defines the 26-byte OP_RETURN commitment, output index 1, 24-byte payload, initial value zero, checked rollover and job retirement, and says a validator MUST enforce the exact encoding.
- The same §4.1 later says the committed extra-nonce sub-format is “still required” and “intentionally left as a launch-gate item.”
- §11.2 again lists the committed coinbase extra-nonce representation as a separate unresolved decision.
- The expanded schema proposes `op-return-spnd-cbextra-v1-u64le` and fixed rollover identifiers as though the format is frozen.

These statuses cannot all be true. The profile schema must not encode this field as both approved/fixed and unresolved. Reconcile the spec status text with the previously approved commitment decision, then require the implementation and vectors as verification gates (not as a pending design decision), if that reflects owner intent.

## Additional schema precision items

1. **Work formula identifier:** §11.1 defines per-block work exactly as `floor(2^256 / (T + 1))`, exact cumulative sum, no wrap/saturation. `target-derived-integer-work-v1` is directionally consistent but the identifier needs a normative mapping/vector so it cannot be interpreted differently.
2. **Storage schema binding:** activation policy requires profile fingerprint plus explicit storage schema version and fail-closed refusal. The expanded `activation.storage_binding` identifier expresses refusal/no migration, but does not name the concrete schema ID (`spnd-chainstate-v1`) discussed in the fingerprint proposal. Decide whether the storage schema ID is separately committed/configured or included in this canonical field; ensure it is not omitted from the startup compatibility contract.
3. **Consensus limits:** schema includes eight fields, but their numeric values are launch-gated; production-loadability must remain blocked while any are unresolved. Fixed ordinary script/signature sizes are 48/64 bytes, not benchmark-dependent.
4. **Genesis header duplicates:** serialized header, explicit timestamp/previous ID, and target duplication require the canonical placement/equality policy already noted in the manifest reconciliation. Derived header fields must be recomputed rather than treated as independent authority.

## Step 2 disposition

The canonical schema is not ready for approval/freeze. The extra-nonce status contradiction is a specific spec cleanup prerequisite. Other open blockers remain: named benchmark hardware and mainnet/testnet initial targets/PoW limits; numeric consensus resource limits; complete schema placement/version decisions and machine-readable canonicalization; computed genesis headers/nonces/digests; independent vectors and review. This review did not edit consensus rules, manifests, or code, and did not run builds/tests/benchmarks.
