# Canonical profile identifier cross-check v1

**Status: Step 2 review finding; no schema approval or consensus-rule change.**

This review compared the proposed identifiers and ordered fields in `network-profile-canonical-schema-v1.md` with the normative design baseline in `consensus-v1-spec.md` and the current profile blocker/reconciliation records. It is a semantic documentation cross-check, not independent implementation verification.

## Matches at the design level

The proposed identifiers for the 116-byte header, RandomX digest block ID, network-derived genesis key, scheduled ancestor key, branch selection, retarget Option A arithmetic, timestamp rules, transaction finality, Ed25519 spend template, issuance schedule, and fail-closed activation generally describe the approved rules in the consensus specification. Their exact encoding strings remain proposals until the schema is approved and vectors pin their meaning.

## Resolved consistency issue: coinbase extra nonce

The initial cross-check identified contradictory status text in `consensus-v1-spec.md`: §4.1 specified the 26-byte commitment and rollover policy normatively while also describing the format as a launch-gate decision, and §11.2 repeated it as unresolved. The spec has since been reconciled in commit `555716afdeb19ac26d465916bd463d7992764043`: the commitment format is approved; implementation, exact parser enforcement, and independent vectors remain verification/engineering gates. The canonical schema may represent the rule as fixed, while production-loadability remains blocked until those gates and other profile parameters are satisfied.

## Additional schema precision items

1. **Work formula identifier:** §11.1 defines per-block work exactly as `floor(2^256 / (T + 1))`, exact cumulative sum, no wrap/saturation. `target-derived-integer-work-v1` is directionally consistent but the identifier needs a normative mapping/vector so it cannot be interpreted differently.
2. **Storage schema binding:** activation policy requires profile fingerprint plus explicit storage schema version and fail-closed refusal. The expanded `activation.storage_binding` identifier expresses refusal/no migration, but does not name the concrete schema ID (`spnd-chainstate-v1`) discussed in the fingerprint proposal. Decide whether the storage schema ID is separately committed/configured or included in this canonical field; ensure it is not omitted from the startup compatibility contract.
3. **Consensus limits:** the profile requires six benchmark-selected variable values plus three fixed format lengths (48-byte ordinary locking script, 64-byte ordinary signature unlocking data, and zero-byte coinbase unlocking data). Only the six variable values are unresolved launch gates; production-loadability remains blocked while any is unresolved.
4. **Genesis header duplicates:** serialized header, explicit timestamp/previous ID, and target duplication require the canonical placement/equality policy already noted in the manifest reconciliation. Derived header fields must be recomputed rather than treated as independent authority.

## Step 2 disposition

The canonical schema is not ready for approval/freeze. The extra-nonce status contradiction is a specific spec cleanup prerequisite. Other open blockers remain: named benchmark hardware and mainnet/testnet initial targets/PoW limits; numeric consensus resource limits; complete schema placement/version decisions and machine-readable canonicalization; computed genesis headers/nonces/digests; independent vectors and review. This review did not edit consensus rules, manifests, or code, and did not run builds/tests/benchmarks.
