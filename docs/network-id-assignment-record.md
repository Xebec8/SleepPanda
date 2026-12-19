# Network identifier assignment decision record

**Status: width approved by the v1 design baseline; identifier values remain unassigned.** The signing preimage implementation uses a fixed 16-byte field, as required by `docs/consensus-v1-spec.md` §10. This record does not invent or assign mainnet, testnet, or regtest identifiers.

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

## Owner decision still required

The owner must select and approve three concrete 16-byte values and their corresponding canonical genesis/profile mappings. Until then, network identity is structurally specified but no production network profile can be frozen.
