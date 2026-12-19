# Canonical network-profile fingerprint proposal

**Status: engineering proposal; not yet owner-approved or implemented.**

## Purpose

Bind persistent chainstate and every daemon subsystem to one exact, fully resolved network profile. A software release string, peer handshake, network name, or genesis hash alone is not a sufficient compatibility identifier.

## Proposed fingerprint

The profile fingerprint is:

`SHA256(ASCII("SleepPanda/NetworkProfile/v1") || 0x00 || canonical_profile_bytes)`

The result is the raw 32-byte SHA-256 digest, represented in manifests and storage metadata as 64 lowercase hexadecimal characters without a prefix. It is an identity/checksum, not a signature or authenticity proof; the profile must still come from a trusted local distribution.

## Canonical preimage

1. Start from the schema-version-1 network manifest.
2. Remove only the top-level mutable metadata fields `status`, `unresolved_fields`, and `profile_fingerprint`. The latter is the output field and is excluded to avoid self-reference.
3. Serialize every remaining field, including the complete network identity, consensus parameters, RandomX configuration/schedule, genesis transaction bytes and identifiers, and complete genesis header/digest/block identifier.
4. Use UTF-8 JSON with no byte-order mark, no insignificant whitespace, fixed schema-defined key order at every object level, lowercase hex strings, decimal integer notation, no escaped non-ASCII unless required by JSON, and exactly one trailing newline excluded from the hash preimage.
5. Arrays retain schema-defined order. No unknown keys, duplicate keys, floating-point values, noncanonical integer spellings, uppercase hex, or alternate encodings are accepted.
6. Every required consensus/profile field must be present and resolved. Any null consensus field, unresolved field, draft status, or missing genesis vector makes the profile non-loadable and fingerprint generation for production purposes fail.

The canonical serializer must be implemented from the schema, not by hashing arbitrary input file bytes. A loader must parse, validate, re-serialize canonically, and compare the stored fingerprint before opening or mutating chainstate.

## Storage binding

- Persist both the 32-byte profile fingerprint and an explicit storage schema identifier (initial proposal: `spnd-chainstate-v1`) in the data-directory metadata.
- On startup, compare both identifiers before journal replay, snapshot loading, repair, truncation, or any other mutation.
- Missing, malformed, or mismatched identifiers cause a hard startup refusal with an actionable diagnostic. Never guess, auto-adopt, rewrite, or silently migrate.
- V1 provides no in-place migration or downgrade. A future migration requires a separately reviewed tool/specification, explicit backup and rollback procedure, and test vectors.
- The profile fingerprint is immutable for the lifetime of a chainstate directory. A profile change requires a separate data directory or an explicit future migration procedure.

## Required compatibility tests

Publish independent implementations/vectors proving:
- identical manifests with different whitespace produce the same fingerprint;
- changing each consensus-critical field changes the fingerprint;
- changing only excluded draft metadata does not change the canonical preimage, while draft/unresolved profiles remain rejected;
- field reordering in source JSON is either normalized by the schema serializer or rejected consistently;
- unknown/duplicate fields, null required fields, invalid hex, floats, and noncanonical encodings fail closed;
- wrong network, genesis, RandomX commit/schedule, target, retarget parameter, transaction rule, or resource limit produces a different fingerprint;
- missing, wrong, truncated, and unsupported storage metadata refuses startup before any storage mutation;
- profile fingerprint and storage-schema matches permit normal recovery.

## Open review points

A proposed field order and type contract is documented in `network-profile-canonical-schema-v1.md`; it still needs owner approval and a machine-readable schema/validator. The initial storage schema identifier must be checked against actual storage formats, and the canonical serializer and vectors require independent implementation/review. This proposal does not make current draft manifests production-loadable and does not complete daemon storage binding.
