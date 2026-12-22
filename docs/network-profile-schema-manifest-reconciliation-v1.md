# Network profile schema-to-manifest reconciliation v1

**Status: structural decisions approved; draft JSON Schema checked in; canonical serializer, strict validator, and production profile loader not implemented.**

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
5. Machine-readable schema and canonical serializer contract, including duplicate-key detection and integer bounds. A structural draft schema now exists at `schemas/network-profile-v2-draft.schema.json`; canonical serialization and strict parsing remain unimplemented.
6. Reference hardware and numeric mainnet/testnet target/PoW limits, plus consensus resource limits.
7. Independent canonicalization and genesis known-answer vectors.

## Readiness statement

The three checked-in network manifests remain drafts. This reconciliation does not change them, compute a fingerprint, establish production-loadability, implement a validator, or claim tests/benchmarks. Step 2 remains open until the profile values, schema, genesis vectors, and independent verification gates are resolved and explicitly approved.

## Approved schema v2 structural decisions

The project owner approved the following six structural choices on 2026-12-22. This approves the structure only, not every field identifier or numeric consensus parameter.

1. **Version boundary (revised to preserve the approved manifest envelope):** retain top-level `schema_version: 1` because the owner-approved canonical genesis-manifest format explicitly fixes that field to integer 1. Add a distinct top-level `consensus_profile_schema_version: 2` to identify the expanded ten-group consensus-profile structure. Keep `profile_version: "v1"` for the consensus rule set. This separates manifest serialization compatibility from the consensus-profile schema. Existing draft manifests lacking the new profile-schema discriminator remain non-loadable until explicitly reconciled; no implicit conversion or compatibility fallback is permitted. The discriminator's exact canonical preimage placement must be fixed by the canonical serializer specification.
2. **Genesis context placement:** put `genesis_height`, `genesis_timestamp_unix_seconds`, and `previous_block_id` together in an ordered `consensus.genesis_context` object. The values are explicit trusted profile inputs. The serialized genesis header remains a derived known-answer vector and MUST be parsed/recomputed to prove that its height context, timestamp, and previous ID match those fields. Do not repeat these values as separately authoritative fields elsewhere in the canonical preimage.
3. **Single target authority:** `consensus.proof_of_work.initial_target` is the sole authoritative genesis/initial target, and `network_pow_limit` is the sole authoritative maximum. Retain `genesis_header.target` in the human/machine manifest only as a derived assertion for header inspection; exclude that duplicate field from canonical preimage bytes and require exact equality with `initial_target`. This prevents two competing target authorities while preserving the approved manifest's useful vector field.
4. **Derived genesis vectors:** retain the serialized transaction, TxId, Merkle root, serialized header, nonce, RandomX digest, and block ID as explicit expected vectors. Recompute each from its authoritative inputs and reject any mismatch. Their inclusion in the profile fingerprint commits the approved known-answer values; it does not replace independent recomputation.
5. **Storage identity:** include a fixed `activation.storage_schema_identifier` value (proposed exact value: `spnd-chainstate-v1`) in the canonical profile preimage. Treat it as a distinct namespace from `schema_version`, `profile_version`, and the profile fingerprint. The data-directory marker must store both the profile fingerprint and this storage identifier; startup must compare both before journal replay, snapshot recovery, or mutation. No automatic migration or downgrade is allowed.
6. **Draft-only unresolved values:** represent unresolved mainnet/testnet target and PoW-limit values, and the six benchmark-selected variable resource limits, as null only in non-loadable review artifacts. Production canonical preimages contain no nulls. Do not substitute CI-runner measurements or guessed limits.

### Remaining review gates

Owner approval has been recorded for the six structural choices above. Remaining review gates are the complete ordered ten-group field list and each stable identifier's exact semantics. Numeric target/PoW-limit and resource-limit decisions remain separate evidence-based gates. The checked-in JSON Schema is deliberately structural: it rejects unknown object members and constrains types/shapes, but it does not enforce canonical key order, duplicate-key rejection, cross-field equality, genesis recomputation, or production loadability. Those require a separately implemented strict parser/validator and canonical serializer. Before a production fingerprint or loader is implemented, publish and independently verify the canonical byte contract and known-answer vectors.

Until the remaining field/identifier review and independent canonicalization vectors exist, do not change the checked-in genesis manifests, generate production fingerprints, implement a permissive profile loader, or enable normal daemon startup. This records structural approval and implementation status; it does not claim tests, benchmarks, or independent verification were run in this pass.

