# Canonical network profile: consensus coverage mapping v1

**Status: review aid; proposed, not owner-approved or implemented.** This mapping audits `docs/consensus-v1-spec.md` against the canonical schema proposal. It is intended to make omitted consensus fields visible before fingerprint approval.

A production fingerprint schema must include every shared validity rule and parameter, either as an explicit canonical field or as a fixed schema constant whose identifier/version is fingerprinted. A value may be recorded as unresolved in draft artifacts, but any unresolved consensus value prevents production loading.

| Consensus spec section | Required canonical profile coverage | Status / note |
|---|---|---|
| §1 Scope and terminology | Atomic units, height convention, branch-context rule, digest/target byte order | Design baseline specified; represent as fixed rule identifiers/constants. |
| §2.1 Header encoding | Header version, 116-byte length, field widths/order/endian identifiers | Approved design; fixed constants. |
| §2.2 Block identifier | RandomX digest-as-block-ID rule, digest byte order | Approved profile; identifier proposed as `randomx-header-digest-v1`. |
| §2.2 RandomX profile | Upstream version/commit, exact header input, key schedule, genesis-key derivation, branch selection, modes and failure rule | Owner-approved profile; independent KAT/cross-platform verification still outstanding. |
| §2.3 Target validation | Initial target, network PoW limit, target equality and digest comparison rule | Regtest target/limit approved; mainnet/testnet numeric values and benchmark hardware unresolved. |
| §2.4 Genesis nonce | Starting nonce, ascending search, first-match selection, no-wrap/failure rule | Approved fixed policy; per-network nonce/digest vectors remain uncomputed. |
| §3.1 TxId/AuthId/PubKeyHash | Domain identifiers, canonical transaction encoding, unlocking-data inclusion/exclusion | Source implements `TXID_DOMAIN`, `AUTHID_DOMAIN`, and `PUBLIC_KEY_HASH_DOMAIN`; TxId hashes the canonical unsigned encoding (unlocking data omitted), while AuthId hashes the full encoding. The genesis coinbase's exact serialized bytes and TxId now have a regression vector in `transaction_hash`; the general suite also has SHA-256 known-answer vectors. Caller-supplied encoding limits are implemented, but their consensus values remain unselected. Independent reproduction and end-to-end proof that all consensus paths derive rather than trust supplied TxIds remain outstanding. |
| §3.2–3.3 Merkle | Leaf rule, node domain, ordering, odd-leaf duplication, one-leaf behavior | Spec and sample vectors present; independent vectors/review remain gates. |
| §4.1 Coinbase | Coinbase position/outpoint, empty unlocking data, payout and commitment output structure, extra-nonce tag/size/endianness/initial value, exclusion from UTXO/reward, checked rollover/job invalidation | Policy owner-approved; implementation and vectors outstanding. |
| §4.2–4.3 Genesis/reward | Genesis transaction structure/allocation/issuance; subsidy schedule, tranche threshold, cap, truncation, fee/reward accounting | Genesis zero allocation and exact transaction structure approved; independent reproduction and reward vectors remain gates. |
| §5 Maturity | Coinbase maturity 100 blocks, checked height addition | Approved design; represent as fixed profile rule. |
| §6 Timestamp validity | MTP window 11, strict greater-than median, future bound 7,200 seconds, exact branch ancestry | Rule specified; independent compatibility vectors outstanding. Adjusted-clock mechanism is operational, not a profile consensus scalar. |
| §7 Same-block dependencies | Ordered transaction processing, earlier-output allowance, later/current-coinbase prohibition, duplicate/double-spend invalidity | Spec rule; implementation composition and vectors outstanding. |
| §8 Finality | Ordinary transaction version 1, lock_time 0, sequence ffffffff, no timelocks | Policy approved; represent fixed identifiers/values. |
| §9 Consensus resource limits | Six variable limits: block bytes, transaction bytes, transactions per block, inputs/outputs per transaction, and serialized coinbase size; plus fixed ordinary locking-script (48-byte), signature unlocking-data (64-byte), and coinbase unlocking-data (0-byte) lengths | Numeric benchmark-selected values remain unresolved for the six variable limits only. The fixed lengths are format invariants, not calibration choices. The coinbase limit is the maximum complete serialized coinbase-transaction size, including the approved extra-nonce commitment output. |
| §10 Network identity | Per-network signing ID and P2P magic, binding to selected network/profile | IDs/magic approved; bind to final genesis/profile and verify cross-network vectors. |
| §11.1 Fork choice | Per-block work is floor(2^256 / (target + 1)); cumulative work is the exact sum with no wrap/saturation; only fully contextually valid blocks contribute | Implemented in `chainwork.rs` with checked 320-bit accumulation and exact-branch ancestry; `reorganization.rs` selects strictly greater cumulative work and retains the active tip on ties. Regression tests cover target arithmetic, branch-specific work, shorter-but-harder selection, tie retention, and overflow. Independent arithmetic vectors and full persistence/reorg qualification remain outstanding. Local equal-work tie-break is non-consensus and remains separate. |
| §11.2 Retarget | Interval 2016, spacing 60, denominator 120960, clamp 30240..483840, floor arithmetic, zero rejection, first boundary/sample heights, no early retarget, missing history rejection, exact branch, nondecreasing sampled timestamps | Owner-approved Option A; independent boundary/fork vectors outstanding. |
| §12 Validation composition | Canonical bounded decode, parent/height, target/PoW/time, tx/Merkle, coinbase, UTXO/signature, fees/reward, staged atomic commit | Implementation completeness gate, not a parameter. Profile should bind validation-ruleset identifier. |
| §13 Genesis issuance/allocation | Genesis spendable allocation zero; genesis issuance zero; height-1 subsidy begins | Approved; independent issuance vectors outstanding. |
| §14 Ordinary spend authorization | Script template ID and exact length/tag, Ed25519 canonical signature policy, sighash domain and field serialization, SIGHASH_ALL only, network binding, fail-closed unknown scripts | Owner-approved policy; full validation composition and independent vectors outstanding. |
| §14 Activation/versioning policy (later duplicate heading in spec) | v1-from-genesis, fixed-height future deployment policy, exact-branch transition, unknown-version fail-closed, peer rules not authoritative, profile/schema storage binding and no automatic migration | Policy owner-approved; fingerprint/schema definition, implementation and compatibility vectors open. |
| §15 Genesis RandomX key | Domain tag and network-ID input encoding; raw digest used as key; genesis-only exception | Approved; per-network independent KATs outstanding. |
| §16 Canonical genesis manifest | Manifest schema/version, canonical field encoding, draft rejection, derived-field recomputation | Format policy recorded; proposed canonical schema needs owner approval, validator, and independent canonicalization vectors. |

## Schema design requirements inferred by this audit

1. Expand the proposed canonical `consensus` object into ordered rule groups covering: `header`, `proof_of_work`, `difficulty`, `timestamps`, `transactions`, `coinbase`, `issuance`, `fork_choice`, `resource_limits`, and `activation`. The genesis transaction/header fields and network identity remain explicit.
2. Define stable identifiers for fixed rule packages; avoid fingerprinting free-form descriptive prose.
3. Keep operational policy (peer counts, queues, logging, adjusted-clock source, disk safety quotas) separate unless it changes consensus validity.
4. Include every selected consensus scalar in the preimage. Any still-unselected consensus limit or mainnet/testnet target/PoW limit must be explicitly unresolved and block production-loadability.
5. Add a field-level crosswalk and canonicalization known-answer vectors before requesting approval. This mapping itself does not freeze field names/order or authorize changing draft manifests.

## Review status

The coverage crosswalk is documentation only. No profile fingerprint has been generated, no schema validator/loader has been implemented, no draft manifest has been rewritten, and no local tests or benchmarks are claimed.
