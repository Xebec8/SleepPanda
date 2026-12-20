# Network profile schema-to-manifest reconciliation v1

**Status: review crosswalk only; schema and fingerprint proposal are not owner-approved or implemented.**

This document reconciles the current draft files in `networks/{mainnet,testnet,regtest}/genesis-v1.json` with the proposed expanded ordered schema in `network-profile-canonical-schema-v1.md` and the canonical preimage rules in `network-profile-fingerprint-proposal.md`. It does not authorize manifest edits.

## Existing manifest fields mapped to proposed schema

| Draft manifest path | Expanded schema path | Mapping |
|---|---|---|
| `schema_version` | top-level `schema_version` | direct; integer 1 |
| `profile_version` | top-level `profile_version` | direct; `v1` |
| `network` | top-level `network` | direct |
| `network_identity.signing_network_id` | `network_identity.signing_network_id` | direct fixed 16-byte hex |
| `network_identity.p2p_magic` | `network_identity.p2p_magic` | direct fixed 4-byte hex |
| `consensus.header_version` | `consensus.header.version` | rename / nesting change |
| `consensus.header_length_bytes` | `consensus.header.serialized_length_bytes` | rename / nesting change |
| `consensus.genesis_height` | genesis fixed context / header profile | retain explicitly; exact placement needs schema decision |
| `consensus.genesis_timestamp_unix_seconds` | genesis header timestamp field | currently implicit in `genesis_header.serialized_header`; must become explicit profile field or formally fixed genesis-only input |
| `consensus.previous_block_id` | genesis header previous-block field | currently implicit in serialized header; ensure explicit or deterministically derived zero value |
| `consensus.block_identifier` | `consensus.header.block_identifier` | replace descriptive prose with approved stable identifier |
| `consensus.proof_of_work.algorithm` | `consensus.proof_of_work.algorithm` | normalize `RandomX v2.0.1` to proposed identifier |
| `consensus.proof_of_work.upstream_commit` | same | direct |
| `consensus.proof_of_work.genesis_key_derivation` | same | normalize prose to stable identifier |
| `consensus.proof_of_work.target` | `consensus.proof_of_work.initial_target` | rename; null on mainnet/testnet until calibration |
| `consensus.proof_of_work.network_pow_limit` | same | direct; null mainnet/testnet pending calibration |
| `consensus.proof_of_work.target_policy` | same | normalize prose to per-network stable identifier |
| `consensus.ordinary_randomx_key_schedule.*` | `consensus.proof_of_work.ordinary_key_schedule.*` | rename/nest and normalize `key` prose to stable ID |
| `genesis_transaction.count/version/serialized_transaction_hex/txid/structure` | same top-level object | direct except normalize `structure` prose to stable ID |
| `genesis_header.serialized_header/merkle_root/target/nonce/randomx_digest/block_id` | same top-level object | direct; all derived values must be independently recomputed |

## Fields in expanded schema not represented by the existing manifests

The following proposed consensus groups are absent from the current draft `consensus` object and would require explicit manifest/schema extension before any fingerprint could cover them:

- header byte layout and digest/target comparison rule identifiers;
- RandomX execution mode equivalence, failure behavior, branch selection, and genesis preactivation key identifier;
- retarget parameters and every retarget boundary/rounding/missing-history rule;
- timestamp validity bounds and ancestry rule;
- transaction hash domains, Merkle rule identifier, transaction finality, dependency and duplicate-input rules, spend-template/signature-message identifiers;
- coinbase position, maturity, extra-nonce commitment format, UTXO/reward exclusion, rollover and genesis exception;
- issuance/subsidy/cap/fee/reward fields;
- exact fork-choice work formula and cumulative-work overflow behavior;
- all consensus resource-limit values;
- activation/version fail-closed and storage compatibility rule identifiers.

Every value needs to be checked against the normative consensus spec and source before schema freeze. A proposal string alone is not evidence of approval or exact semantic correspondence.

## Manifest-genesis reconciliation

- Current manifests encode the genesis timestamp and previous block ID only as expected header contents, not separate fields in the `genesis_header` object. Decide whether they remain in `consensus` (recommended for explicit visibility) or move into `genesis_header` in a new schema revision. Do not duplicate them without a canonical equality rule.
- `genesis_header.target` duplicates the proof-of-work initial target. Canonical schema must define it as a required equality-checked copy or eliminate the duplicate from the canonical preimage; never allow two independently authoritative target values.
- `genesis_header.merkle_root` and `genesis_transaction.txid` are derivable from the one-transaction genesis block. Retaining them is useful as verified vectors, but they must be recomputed and consistency checked.
- The regtest genesis header, nonce (0), RandomX digest, and block ID are populated from the pinned Rust RandomX engine. **Independent verification passed in GitHub Actions run 50566755850 on commit `28609607ab9df6b6f29d7574ab1f904a3e4d3608` (2026-12-20):** the CI job generated the header with the full-memory Rust engine and confirmed the digest with the direct upstream RandomX C API verifier. The independent network/genesis transaction vectors and consensus arithmetic vectors also passed in that job. This establishes the regtest genesis known-answer vector across the two implementations; it is not a reference-hardware performance benchmark. Mainnet/testnet values remain null until their benchmark-derived targets are approved and nonce search is run. No production fingerprint can yet be generated because the canonical schema and fingerprint policy are still proposals.
- Mainnet/testnet `target` and `network_pow_limit` are null pending named reference hardware and calibration. Regtest target and limit are all-ff.
- Mutable `status` and `unresolved_fields` are excluded from fingerprint preimage per proposal but their existence means production loadability is false. Draft JSON currently has those keys.

## Canonical preimage decisions still needed

1. **Schema-version boundary (recommended, still awaiting owner approval):** the expanded ten-group consensus shape materially changes the v1 draft's `consensus` object. Treat it as a new canonical schema version (schema_version 2) rather than reusing schema_version 1. Preserve the checked-in v1 drafts and their historical proposal as non-loadable drafts; do not imply backward compatibility. The current file name ending in `-v1` is historical and should be revised only after the schema version is explicitly approved.
2. Exact field placement for genesis timestamp and previous block ID, and treatment of duplicated target fields.
3. Stable identifiers and exact semantics for every rule constant, cross-checked against spec/source.
4. Exact fork-choice work formula; do not adopt the current candidate identifier until verified.
5. Machine-readable schema and canonical serializer contract, including duplicate-key detection and integer bounds.
6. Reference hardware and numeric mainnet/testnet target/PoW limits, plus consensus resource limits.
7. Independent canonicalization and genesis known-answer vectors.

## Readiness statement

The three checked-in network manifests remain drafts. This reconciliation does not change them, compute a fingerprint, establish production-loadability, implement a validator, or claim tests/benchmarks. Step 2 remains open until the profile values, schema, genesis vectors, and independent verification gates are resolved and explicitly approved.
