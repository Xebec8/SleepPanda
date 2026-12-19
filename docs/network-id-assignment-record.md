# Network identifier assignment decision record

**Status: signing IDs and P2P magic values approved by the project owner on 2026-12-19; genesis/profile bindings and independent vectors remain outstanding.** The signing preimage implementation uses a fixed 16-byte field, as required by `docs/consensus-v1-spec.md` §10. This record does not invent or assign mainnet, testnet, or regtest identifiers.

## Requirements already fixed

- Every network profile MUST contain exactly 16 identifier bytes.
- Mainnet, testnet, and regtest MUST have distinct, fixed values.
- A node selects its identifier from trusted local network configuration. A peer cannot override it.
- The transaction-signature preimage includes the identifier immediately after the domain tag `SleepPanda/TxSig/v1\0`.
- Changing the identifier changes the signing preimage and invalidates signatures made for another identifier.
- Identifier values are protocol constants once published. They must not be generated randomly at startup, derived from a mutable display name, or silently changed in a software update.

## Assignment procedure

Before assigning values, the project owner should approve a registry entry for each network containing:

| Field | Required content |
|---|---|
| Network name | Stable protocol name: mainnet, testnet, or regtest |
| Identifier | Exactly 16 bytes, shown as 32 lowercase hexadecimal characters |
| Genesis identifier | The canonical 32-byte genesis block identifier for that network |
| Profile version | Explicit initial profile/version |
| Activation | The release or activation rule that makes the mapping normative |
| Compatibility | Whether any earlier signed transactions or private test deployments require migration |

Choose values once, publish them in the versioned network-profile specification, and add them to every implementation's test vectors. Do not select identifiers from test fixtures such as repeated `99` bytes; those values exist only to make the signing known-answer vector deterministic.

## Required compatibility vectors

For each of the three identifiers, publish a complete transaction-signing vector containing the identifier, serialized transaction fixture, resolved previous output, input index, complete preimage bytes, public key, signature, and verification result. Include negative cross-network tests: a signature generated with one network ID must fail verification when the same transaction context is evaluated with either of the other IDs.

Also publish profile-level vectors binding each identifier to its genesis identifier and profile version. This prevents implementations from accidentally pairing a correct signing ID with the wrong chain parameters.

## Current implementation note

`src/signing.rs` defines `NETWORK_ID_LENGTH = 16` and accepts the identifier from its caller. The signing code deliberately does not define production network constants. The current published Ed25519 vector uses sixteen `99` bytes strictly as a test fixture. A future profile constructor must reject missing or duplicate IDs rather than fall back to test values.

## Approved deterministic identifiers

To avoid hand-picked values and keep the three networks reproducible, the following proposal derives each identifier from a fixed, domain-separated label:

- Transaction-signature network ID = the first 16 bytes of SHA-256(UTF-8("SleepPanda/network-id/v1\\0" || network-name)).
- P2P handshake magic = the first 4 bytes of SHA-256(UTF-8("SleepPanda/p2p-magic/v1\\0" || network-name)).
- `network-name` is exactly the lowercase ASCII string `mainnet`, `testnet`, or `regtest`, with no terminator or additional whitespace.
- These are one-time derivation rules for assigning fixed constants. Nodes MUST use the resulting literal constants; they MUST NOT derive them dynamically from configuration at runtime.

| Network | Proposed 16-byte signing ID | Proposed 4-byte P2P magic |
|---|---|---|
| mainnet | `1f05f4b25881dd13b269b674da8e3296` | `2fe36333` |
| testnet | `bdbe803bd825db694a5bdd494d44214a` | `7c1b532a` |
| regtest | `c03507aefea229ae79184803d24ad8fa` | `ac1771d3` |

The project owner approved the complete table and derivation byte strings on 2026-12-19. These are fixed v1 network constants. The one-time derivation procedure is SHA-256 over the exact domain tag bytes (including the NUL byte) followed by the lowercase ASCII network name; take the first 16 bytes for signing ID and first 4 bytes for P2P magic. Implementations MUST embed/use these literal values, not derive them dynamically. Genesis identifiers, profile-version mappings, and independent cross-network handshake/signing vectors remain outstanding.

## Remaining owner and verification work

The values are fixed, but each network still needs its canonical genesis identifier, profile version, activation rule, and compatibility mapping. Publish positive and negative cross-network signing and handshake vectors, then independently verify them. No complete production network profile is frozen yet.
