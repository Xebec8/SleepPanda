# Network profile schema v1: canonical field order

**Status: schema proposal; not owner-approved, not implemented, and not a production loader contract.**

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
3. `target` — exactly 32 bytes, lowercase hex; must equal the network initial target and proof-of-work limit policy.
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
- **Consensus resource limits:** maximum serialized block and transaction bytes, transaction count per block, input/output counts, and serialized coinbase maximum. The v1 fixed ordinary script bounds (48-byte locking script and 64-byte signature unlocking data) also need explicit representation. Values still unselected must remain unresolved and prevent production loadability.
- **Fork choice:** exact cumulative-work formula and equal-work local tie-break classification; consensus work formula must be encoded, while the local tie-break should be explicitly classified as non-consensus and excluded from fingerprint if it does not affect validity or shared chain rules.
- **Version/activation:** v1-from-genesis rule and explicit version namespace identifiers. Future activation schedules are absent in v1, but the policy defining fail-closed unknown versions and no peer-selected rules must be represented as a fixed schema constant or policy identifier.

This audit is a schema completeness checklist, not an assertion that all values are finalized. Some of these values are approved in the design spec, some are numeric launch gates, and some have required independent vectors. The canonical schema must distinguish fixed approved values from unresolved values; any unresolved consensus field blocks production loading and fingerprint generation for production use.

A revised schema should define nested ordered objects for these rule groups, then add a coverage table mapping each normative consensus-spec paragraph to one canonical profile field or an explicit schema constant. Approval should be sought only after that mapping is complete and reviewed.


The section-by-section crosswalk is maintained in `network-profile-consensus-coverage-v1.md`. The crosswalk is a review aid and does not approve the expanded schema.
