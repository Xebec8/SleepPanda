# Network profile schema v1: canonical field order

**Status: owner-approved canonical profile structure and identifier contract (2026-12-22); serializer, strict validator, and runtime loader are not yet implemented.**

This document makes the current three draft manifests' field order and types explicit so the fingerprint proposal can be reviewed without guessing. The fingerprint proposal remains in `network-profile-fingerprint-proposal.md`.

## Canonical object order

The canonical consensus preimage contains exactly these top-level fields, in this order:

1. `schema_version` — unsigned integer, exactly 1.
2. `profile_version` — string, exactly `v1`.
3. `network` — lowercase ASCII string, one of `mainnet`, `testnet`, `regtest`.
4. `network_identity` — object in the order below.
5. `consensus` — object in the order below.
6. `genesis_transaction` — object in the order below.
7. `genesis_header` — object in the order below.

The source manifest's mutable `status` and `unresolved_fields` are not part of the canonical preimage. `profile_fingerprint`, if stored in a future manifest, is also excluded to avoid self-reference. Their exclusion never makes a draft or unresolved manifest loadable.

### network_identity

1. `signing_network_id` — exactly 16 bytes, lowercase 32-character hex.
2. `p2p_magic` — exactly 4 bytes, lowercase 8-character hex.

### consensus

1. `header_version` — unsigned 32-bit integer.
2. `genesis_height` — unsigned integer; exactly zero.
3. `genesis_timestamp_unix_seconds` — unsigned 64-bit integer.
4. `previous_block_id` — exactly 32 bytes, lowercase 64-character hex.
5. `header_length_bytes` — unsigned integer; exactly 116 for v1.
6. `block_identifier` — fixed schema constant describing the RandomX digest of the exact serialized header, stored in natural byte order.
7. `proof_of_work` — object in the order below.
8. `ordinary_randomx_key_schedule` — object in the order below.

#### consensus.proof_of_work

1. `algorithm` — fixed string `RandomX v2.0.1`.
2. `upstream_commit` — fixed 40-character lowercase commit identifier.
3. `genesis_key_derivation` — fixed schema constant identifying the domain-separated SHA-256 derivation from the network signing ID.
4. `target` — exactly 32 bytes, lowercase hex; required and non-null for production profiles.
5. `target_policy` — fixed schema-defined policy identifier, not free-form prose.
6. `network_pow_limit` — exactly 32 bytes, lowercase hex; required and non-null for production profiles.

#### consensus.ordinary_randomx_key_schedule

1. `epoch_length_blocks` — unsigned integer; exactly 2048 in v1.
2. `activation_lag_blocks` — unsigned integer; exactly 64 in v1.
3. `key` — fixed schema constant specifying the raw 32-byte scheduled ancestor block ID on the candidate parent branch.

### genesis_transaction

1. `count` — unsigned integer; exactly 1 in v1 genesis.
2. `version` — unsigned 32-bit integer; exactly 1.
3. `serialized_transaction_hex` — canonical serialized transaction bytes, lowercase even-length hex.
4. `txid` — exactly 32 bytes, lowercase hex; must be independently recomputed.
5. `structure` — fixed schema identifier for the approved one-input, one-zero-value-OP_RETURN-output genesis coinbase; not free-form prose.

### genesis_header

1. `serialized_header` — exactly 116 bytes, lowercase hex; required and non-null for production profiles.
2. `merkle_root` — exactly 32 bytes, lowercase hex; must equal the independently computed transaction Merkle root.
3. `target` — exactly 32 bytes, lowercase hex; must equal `consensus.proof_of_work.target` and must not exceed `consensus.proof_of_work.network_pow_limit`.
4. `nonce` — unsigned 64-bit integer.
5. `randomx_digest` — exactly 32 bytes, lowercase hex; independently recomputed from the serialized header and genesis key.
6. `block_id` — exactly 32 bytes, lowercase hex; equal to the RandomX digest in v1.

## Canonical JSON encoding

- UTF-8, no BOM; object members appear only in the order above.
- No insignificant whitespace; no whitespace outside strings.
- Strings use JSON escaping only where required; all schema constants are ASCII.
- Integers use base-10 digits, no leading plus sign, no leading zero except the value zero, and no exponent/fraction notation.
- Byte strings use lowercase hexadecimal, no prefix, even length, exact widths where specified.
- No null values, duplicate keys, unknown keys, omitted required keys, floats, or non-finite numbers in a production profile.
- No arrays are currently part of the canonical preimage.
- The canonical preimage is the UTF-8 encoding of the compact JSON object with no trailing newline. A checked-in manifest may have one final LF for file hygiene; that LF is not hashed.

## Production-loadability predicate

A profile is production-loadable only when:
- its schema and profile versions are supported exactly;
- its network name, network ID, and P2P magic match the locally selected trusted network;
- every required field above is present, typed, canonical, and resolved;
- target and PoW limit satisfy the reviewed network policy;
- transaction, Merkle, header, genesis key, RandomX digest, nonce, and block ID are independently reproduced;
- the profile fingerprint matches the canonical preimage;
- the storage schema identifier is supported and matches the data directory before any storage replay or mutation.

A profile with `status: draft`, unresolved-field metadata, any null, or incomplete genesis vectors MUST be rejected before chainstate is opened.

## Open items

This schema proposal still needs owner approval, cross-checking against the final consensus spec and manifest generator, a machine-readable schema/validator, independent canonicalization vectors, and a separately reviewed storage-schema identifier. It does not authorize replacing the current draft manifests or starting the daemon.

## Draft-manifest normalization mapping (proposal)

The checked-in draft manifests currently encode several schema constants as descriptive prose. That representation is not canonical: prose can vary without changing semantics. Before a production serializer or fingerprint is implemented, these fields must be normalized to exact identifiers. The following identifiers are proposed, not owner-approved:

| Field | Proposed canonical string | Meaning |
|---|---|---|
| `consensus.block_identifier` | `randomx-header-digest-v1` | Block ID is the RandomX digest of the exact 116-byte header, represented in natural byte order. |
| `consensus.proof_of_work.genesis_key_derivation` | `sha256-network-signing-id-v1` | SHA-256 over the approved domain tag, NUL separator, and 16-byte signing network ID. |
| `consensus.proof_of_work.target_policy` | `benchmark-60s-v1` | Mainnet/testnet target and limit are benchmark-calibrated for 60-second blocks; still unresolved until numeric values and reference hardware are approved. |
| `consensus.proof_of_work.target_policy` | `max-uint256-v1` | Regtest target and PoW limit are the maximum unsigned 256-bit value. |
| `consensus.ordinary_randomx_key_schedule.key` | `scheduled-ancestor-block-id-v1` | Ordinary candidate key is the raw 32-byte scheduled ancestor ID selected on the candidate parent branch. |
| `genesis_transaction.structure` | `genesis-coinbase-op-return-v1` | One null-outpoint input and one zero-value OP_RETURN output under the approved exact serialization. |

This normalization changes only the encoding of descriptive profile metadata; it does not authorize any consensus-rule change. A production profile generator must use the identifiers exactly as selected by the final approved schema and must not fingerprint the current free-form strings as though they were canonical.

The draft manifests' `status` and `unresolved_fields` remain outside the canonical preimage, and their presence continues to make those files non-loadable. Do not rewrite the manifests to these proposed identifiers until the schema and fingerprint policy receive explicit approval.

## Consensus-field coverage audit (proposal gap)

A profile fingerprint must commit to every consensus-critical value, not only the genesis header and RandomX schedule. Comparing this proposed shape against `docs/consensus-v1-spec.md` reveals that the field list above is incomplete. Before approval or implementation, the canonical schema must account for at least the following additional rule groups (exact names and ordering are still proposed):

- **Difficulty retarget:** interval, target spacing, target-timespan denominator, clamp minimum and maximum, arithmetic rounding, zero-target behavior, first boundary and sampled heights, early-history/missing-ancestor behavior, branch-selection rule, and the approved nondecreasing sampled-timestamp condition.
- **Timestamp validity:** median-time-past window, strict comparison, future-time allowance, and the branch sampling rule. The adjusted-clock source is node-operational rather than a fixed consensus profile value, but the consensus bound itself must be fingerprinted.
- **Issuance and rewards:** atomic units per coin, initial and later subsidy amounts, issuance tranche threshold, lifetime cap, truncation rule, genesis issuance/allocation rule, fee accounting and reward ceiling.
- **Transaction/block validity:** coinbase maturity, transaction version/finality, reserved outpoint, same-block dependency rules, duplicate-input behavior, exact spend-template and signature-message version identifiers, sighash mode, coinbase extra-nonce commitment tag/width/position and rollover semantics.
- **Consensus resource limits:** six variable values—maximum serialized block bytes, maximum serialized transaction bytes, maximum transactions per block, maximum inputs per transaction, maximum outputs per transaction, and maximum serialized coinbase transaction bytes—plus three fixed format lengths that must be represented explicitly: 48-byte ordinary locking script, 64-byte ordinary signature unlocking data, and 0-byte coinbase unlocking data. Only the six variable values are benchmark-selected; any unresolved variable value blocks production loadability.
- **Fork choice:** exact cumulative-work formula and equal-work local tie-break classification; consensus work formula must be encoded, while the local tie-break should be explicitly classified as non-consensus and excluded from fingerprint if it does not affect validity or shared chain rules.
- **Version/activation:** v1-from-genesis rule and explicit version namespace identifiers. Future activation schedules are absent in v1, but the policy defining fail-closed unknown versions and no peer-selected rules must be represented as a fixed schema constant or policy identifier.

This audit is a schema completeness checklist, not an assertion that all values are finalized. Some of these values are approved in the design spec, some are numeric launch gates, and some have required independent vectors. The canonical schema must distinguish fixed approved values from unresolved values; any unresolved consensus field blocks production loading and fingerprint generation for production use.

A revised schema should define nested ordered objects for these rule groups, then add a coverage table mapping each normative consensus-spec paragraph to one canonical profile field or an explicit schema constant. Approval should be sought only after that mapping is complete and reviewed.


The section-by-section crosswalk is maintained in `network-profile-consensus-coverage-v1.md`. The crosswalk is a review aid and does not approve the expanded schema.

## Expanded ordered consensus object (approved profile schema v2)

**Approved structure and identifiers (2026-12-22).** The ten consensus groups and the field names/order below are the canonical profile schema v2 contract. Nested objects emit compactly in exactly the listed order. Types are unsigned integers unless specified. Draft files may retain nulls for unresolved numeric values; production canonical profiles may not.

### consensus (expanded order)

1. header:
   - version: u32, 1
   - serialized_length_bytes: u32, 116
   - field_encoding: fixed identifier header-fields-v1-le-target-be
   - block_identifier: fixed identifier randomx-header-digest-v1
   - pow_digest_byte_order: fixed identifier unsigned-big-endian-v1
2. proof_of_work:
   - algorithm: fixed identifier randomx-v2.0.1
   - upstream_commit: approved lowercase commit hex
   - header_input: canonical-116-byte-header-v1
   - genesis_key_derivation: sha256-network-signing-id-v1
   - ordinary_key_schedule object ordered as epoch_length_blocks (u32, 2048), activation_lag_blocks (u32, 64), key (scheduled-ancestor-block-id-v1), branch_selection (candidate-parent-branch-v1), preactivation_key (genesis-derived-key-v1)
   - execution_modes: light-full-byte-identical-v1
   - failure_policy: validation-error-no-fallback-v1
   - target_comparison: digest-le-target-unsigned-be-v1
   - initial_target: 32-byte hex; unresolved mainnet/testnet, all-ff regtest
   - network_pow_limit: 32-byte hex; unresolved mainnet/testnet, all-ff regtest
   - target_policy: benchmark-60s-v1 (mainnet/testnet), max-uint256-v1 (regtest)
   - genesis_nonce_search: ascending-u64-first-match-no-wrap-v1
3. difficulty:
   - retarget_interval_blocks: u32, 2016
   - target_spacing_seconds: u32, 60
   - target_timespan_seconds: u32, 120960
   - clamp_min_seconds: u32, 30240
   - clamp_max_seconds: u32, 483840
   - first_retarget_height: u64, 2016
   - sampled_parent_height: fixed identifier candidate-height-minus-one-v1
   - sampled_ancestor_height: fixed identifier boundary-minus-interval-v1 (first boundary samples height 0)
   - arithmetic: integer-floor-multiply-divide-v1
   - zero_result: reject-v1
   - early_history: no-early-retarget-v1
   - missing_history: reject-missing-ancestor-v1
   - branch_selection: candidate-parent-branch-v1
   - sample_timestamp_order: adjacent-nondecreasing-v1
4. timestamps:
   - median_time_past_window_blocks: u32, 11
   - median_comparison: candidate-strictly-greater-v1
   - future_time_allowance_seconds: u32, 7200
   - ancestry: candidate-parent-branch-v1
5. transactions:
   - txid_domain: txid-domain-v1
   - authid_domain: authid-domain-v1
   - pubkey_hash_domain: pubkeyhash-domain-v1
   - merkle_rule: merkle-node-domain-odd-duplicate-single-leaf-v1
   - ordinary_version: u32, 1
   - lock_time: u32, 0
   - sequence: u32, 4294967295
   - reserved_null_outpoint: coinbase-only-v1
   - same_block_dependencies: earlier-transaction-outputs-only-v1
   - duplicate_inputs: reject-v1
   - spend_template: single-ed25519-v1
   - signature_message: network-bound-sighash-all-v1
   - unknown_scripts: fail-closed-v1
6. coinbase:
   - position: u32, 0
   - input_count: u32, 1
   - unlocking_data: empty-v1
   - maturity_blocks: u32, 100
   - extra_nonce_output_index: u32, 1
   - extra_nonce_initial_value: u64, 0
   - extra_nonce_script: op-return-spnd-cbextra-v1-u64le
   - utxo_accounting: commitment-output-unspendable-excluded-v1
   - rollover: checked-u64-after-header-nonce-exhaustion-retire-job-v1
   - genesis_exception: single-zero-value-op-return-output-v1
7. issuance:
   - atomic_units_per_coin: u64, 100000000
   - initial_subsidy_atomic_units: u64, 5000000000
   - initial_tranche_atomic_units: u64, 300000000000000
   - later_subsidy_atomic_units: u64, 100000000
   - lifetime_cap_atomic_units: u64, 2200000000000000
   - truncation: remaining-cap-exact-v1
   - genesis_issuance: zero-v1
   - first_subsidy_height: u64, 1
   - fees: transferred-value-not-new-issuance-v1
   - reward_limit: subsidy-plus-valid-fees-v1
8. fork_choice:
   - work_formula: target-derived-integer-work-v1 (floor(2^256 / (target + 1)); verified against the normative spec; implementation and independent vectors remain gates)
   - cumulative_work: checked-exact-sum-no-wrap-v1
   - candidate_validity: contextual-validity-required-v1
   - equal_work_tiebreak: local-policy-non-consensus-v1; excluded from shared consensus semantics
9. resource_limits:
   - max_block_bytes, max_transaction_bytes, max_transactions_per_block, max_inputs_per_transaction, max_outputs_per_transaction, max_coinbase_transaction_bytes: unsigned integers; six benchmark-selected values, unresolved for mainnet/testnet until measured and approved.
   - max_locking_script_bytes: u32, exactly 48; fixed ordinary v1 spend-template length, not benchmark-selected.
   - max_unlocking_data_bytes: u32, exactly 64; fixed ordinary v1 Ed25519 signature length, not benchmark-selected.
   - coinbase_unlocking_data_bytes: u32, exactly 0; fixed empty v1 coinbase input unlocking data, not benchmark-selected.
10. activation:
   - v1_activation: genesis-v1
   - future_deployments: network-specific-fixed-height-reviewed-v1
   - transition_branch: candidate-parent-branch-v1
   - unknown_versions: reject-v1
   - peer_rule_selection: local-consensus-only-v1
   - storage_binding: profile-fingerprint-and-schema-refusal-no-v1-migration

### Qualification

This ordered shape makes proposed field names and identifiers concrete for review. Some identifiers remain candidates. The fork-choice work formula identifier is aligned with the normative specification's floor(2^256 / (target + 1)) definition; source implementation and independent arithmetic vectors remain verification gates. The schema also requires reconciliation with genesis manifest layout and fingerprint proposal. This draft implies no approval, fingerprint generation, manifest rewrite, production loader, tests, or benchmarks.


The manifest-by-manifest reconciliation is documented in `network-profile-schema-manifest-reconciliation-v1.md`; it records field mappings, absent consensus groups, and unresolved canonical preimage choices. This is review material, not approval.


## Approved canonical envelope and preimage contract

The owner approved the expanded ten-group schema and its identifier mappings on 2026-12-22, resolving the prior structure/identifier review gate. The canonical profile object has exactly this top-level order:

1. `schema_version`: integer 1 (manifest serialization format).
2. `consensus_profile_schema_version`: integer 2 (consensus-profile field schema).
3. `profile_version`: string `v1` (consensus ruleset).
4. `network`: one of `mainnet`, `testnet`, `regtest`.
5. `network_identity`: `signing_network_id`, then `p2p_magic`.
6. `consensus`: `genesis_context`, `header`, `proof_of_work`, `difficulty`, `timestamps`, `transactions`, `coinbase`, `issuance`, `fork_choice`, `resource_limits`, `activation`, in that order.
7. `genesis_transaction`: `count`, `version`, `serialized_transaction_hex`, `txid`, `structure`.
8. `genesis_header`: `serialized_header`, `merkle_root`, `nonce`, `randomx_digest`, `block_id`.

The following are source-manifest metadata and are excluded from canonical bytes: `status`, `unresolved_fields`, and `profile_fingerprint`. The derived assertion `genesis_header.target` is also excluded; it MUST equal the authoritative `consensus.proof_of_work.initial_target`. Genesis context fields are authoritative only in `consensus.genesis_context`; their serialized-header copies are derived and MUST be checked for equality. No other unknown or omitted field is accepted.

The fingerprint preimage is the compact UTF-8 JSON encoding of the ordered canonical object above, with no BOM, whitespace, or trailing newline. Integers are unsigned decimal with no leading zero except zero. Hex is lowercase and exact-width where specified. Duplicate keys, unknown keys, missing keys, nulls, floats, and noncanonical encodings are rejected. The fingerprint is `SHA256(ASCII("SleepPanda/NetworkProfile/v1") || 0x00 || canonical_profile_bytes)`, rendered as 64 lowercase hex characters. It is an identity checksum, not a signature.

### Frozen identifier semantics

The identifiers in the expanded schema are normative names, not descriptive labels. Their meanings are fixed as follows:

- `header-fields-v1-le-target-be`: version u32 LE, previous block ID 32 raw bytes, Merkle root 32 raw bytes, timestamp u64 LE, target 32-byte unsigned BE, nonce u64 LE; exactly 116 bytes.
- `randomx-header-digest-v1`: the RandomX digest of the exact serialized header is the block ID, with digest bytes retained in natural order.
- `unsigned-big-endian-v1`: compare digest and target as unsigned 256-bit big-endian integers.
- `canonical-116-byte-header-v1`: the exact 116 serialized header bytes are the RandomX input.
- `sha256-network-signing-id-v1`: SHA-256 of ASCII `SleepPanda/RandomX/genesis-key/v1`, NUL, and the raw 16-byte signing network ID; use all 32 digest bytes as the genesis key.
- `scheduled-ancestor-block-id-v1`: ordinary RandomX key is the raw 32-byte scheduled ancestor block ID on the candidate's exact parent branch, without hashing or transformation.
- `candidate-parent-branch-v1`: ancestry and all branch-dependent samples are taken only from the candidate's exact parent branch.
- `genesis-derived-key-v1`: before ordinary key-schedule activation, use the network-specific genesis key.
- `light-full-byte-identical-v1`: permitted RandomX light/full modes MUST produce identical 32-byte digests for identical key/input.
- `validation-error-no-fallback-v1`: RandomX initialization/execution failure is an error; no alternate algorithm or fallback is permitted.
- `digest-le-target-unsigned-be-v1`: proof of work succeeds only when the unsigned big-endian digest is less than or equal to the unsigned big-endian target.
- `ascending-u64-first-match-no-wrap-v1`: genesis nonce search starts at zero, tests ascending u64 values, selects the first match, and never wraps.
- `candidate-height-minus-one-v1` and `boundary-minus-interval-v1`: retarget samples parent height H-1 and ancestor height H-2016 for candidate height H divisible by 2016.
- `integer-floor-multiply-divide-v1`: retarget is floor(previous_target × clamped_elapsed / 120960), then capped at the network PoW limit.
- `reject-v1`: a zero calculated target is invalid; reject it.
- `no-early-retarget-v1`: retain prior target before the first boundary at height 2016.
- `reject-missing-ancestor-v1`: reject a retarget when required sampled ancestry is unavailable.
- `adjacent-nondecreasing-v1`: every adjacent timestamp in the sampled retarget span must be nondecreasing.
- `candidate-strictly-greater-v1`: candidate timestamp must be strictly greater than median time past.
- `txid-domain-v1`, `authid-domain-v1`, and `pubkeyhash-domain-v1`: respectively use the exact NUL-terminated domains `SleepPanda/TxId/v1`, `SleepPanda/AuthId/v1`, and `SleepPanda/PubKeyHash/v1` with the input bytes defined in §3.1 of `consensus-v1-spec.md`.
- `merkle-node-domain-odd-duplicate-single-leaf-v1`: raw TxId leaves in block order; domain-separated Merkle parent hash; duplicate an odd final node; a one-leaf root is that leaf.
- `coinbase-only-v1`: the all-zero TxId / output-index ffffffff outpoint is reserved exclusively for coinbase.
- `earlier-transaction-outputs-only-v1`: ordinary transactions may spend only earlier ordinary transactions in the same block, never later transactions or the current coinbase.
- `reject-v1` (duplicate-input rule): duplicate inputs and double spends are invalid.
- `single-ed25519-v1`: exactly the 48-byte v1 Ed25519 locking template and one canonical 64-byte Ed25519 signature; no script VM or alternate template.
- `network-bound-sighash-all-v1`: the exact v1 signature message in §14 of `consensus-v1-spec.md`, bound to local network ID, referenced UTXO, and SIGHASH_ALL byte 0x01.
- `fail-closed-v1`: unsupported script or encoding is invalid; no fallback.
- `empty-v1`: coinbase unlocking data has zero bytes.
- `op-return-spnd-cbextra-v1-u64le`: 26-byte output script 6a18 || ASCII `SPND/CBExtra/v1` || NUL || u64 extra nonce LE, at output index 1 with value zero.
- `commitment-output-unspendable-excluded-v1`: extra-nonce commitment output is unspendable and excluded from UTXO and spendable reward accounting.
- `checked-u64-after-header-nonce-exhaustion-retire-job-v1`: after header nonce exhaustion, checked-increment the node-owned u64 extra nonce, retire old work, rebuild coinbase/TxId/Merkle/header, publish a higher job ID, and never wrap.
- `single-zero-value-op-return-output-v1`: genesis coinbase is the sole transaction and has one zero-value OP_RETURN output, with the approved exact genesis input/serialization.
- `remaining-cap-exact-v1`: truncate the final subsidy to the exact remaining lifetime issuance cap and issue no subsidy thereafter.
- `zero-v1`: genesis creates no spendable value and contributes zero subsidy issuance.
- `transferred-value-not-new-issuance-v1`: fees are input value minus output value and do not increase cumulative subsidy issuance.
- `subsidy-plus-valid-fees-v1`: coinbase spendable outputs cannot exceed branch-derived subsidy plus fees from valid ordinary transactions.
- `target-derived-integer-work-v1`: per-block work is exactly floor(2^256 / (T+1)) for unsigned big-endian target T.
- `checked-exact-sum-no-wrap-v1`: cumulative work is the exact sum; overflow must be represented safely and may not wrap or saturate.
- `contextual-validity-required-v1`: only fully contextually validated blocks contribute work or enter fork choice.
- `local-policy-non-consensus-v1`: equal-work tie-break is local selection policy, not shared validity or fingerprinted consensus semantics.
- `genesis-v1`: v1 consensus applies from trusted genesis.
- `network-specific-fixed-height-reviewed-v1`: future deployments require a separately reviewed network-specific fixed-height activation specification.
- `reject-v1` (unknown versions): unknown consensus/protocol versions fail closed.
- `local-consensus-only-v1`: peers and miner clients cannot select or override locally configured consensus rules.
- `profile-fingerprint-and-schema-refusal-no-v1-migration`: persistent chainstate must match both profile fingerprint and the separately committed storage schema identifier; mismatch fails before replay/mutation, with no automatic migration/downgrade.
- `spnd-chainstate-v1`: the fixed storage schema identifier.

Where an identifier name is reused in separate fields (for example `reject-v1`), its meaning is field-scoped exactly as defined above. The six variable resource limits remain profile values: Regtest may use the explicitly provisional ceilings already recorded in its draft; mainnet/testnet remain unresolved. None of these provisional values constitutes benchmark evidence or authorizes production loading.

This approval freezes profile structure and identifier semantics only. It does not approve production resource limits, mainnet/testnet targets or PoW limits, unresolved genesis vectors, production-loadability, or normal daemon startup. The strict serializer, validator, known-answer vectors, and independent verification remain implementation gates.
