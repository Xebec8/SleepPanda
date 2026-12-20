# Network profile independent checks

**Status: partial verification only; not a network activation approval.**

This report records checks reproduced outside the Rust consensus implementation using Python's standard-library SHA-256 and explicit byte construction. It deliberately separates values independently reproduced here from values that still require the pinned RandomX implementation and a qualified reference host.

## Independently reproduced

### Network identity

The following values were recomputed as SHA-256 over the documented domain separator, NUL byte, and lowercase ASCII network name. The signing ID is the first 16 digest bytes; P2P magic is the first 4 digest bytes.

| Network | Signing network ID | P2P magic |
|---|---|---|
| mainnet | 1f05f4b25881dd13b269b674da8e3296 | 2fe36333 |
| testnet | bdbe803bd825db694a5bdd494d44214a | 7c1b532a |
| regtest | c03507aefea229ae79184803d24ad8fa | ac1771d3 |

### Genesis coinbase TxId

The checked-in canonical genesis transaction bytes were parsed according to the transaction model. The independent unsigned serialization omits the unlocking-data length and bytes, as required by the TxId definition:

`01000000010000000000000000000000000000000000000000000000000000000000000000000000ffffffffffffffff010000000000000000000000010000006a00000000`

This is 69 bytes. Applying SHA-256 to the TxId domain tag followed by those bytes reproduces:

`8250667ee4386f8fdab1c4aeb2042bcae03a76834c5fc51d858b6a812a5aed3e`

The result matches the checked-in genesis transaction TxId and the one-leaf Merkle root rule.

### Genesis RandomX keys

The three genesis keys were independently recomputed as SHA-256 of the genesis-key domain tag, NUL byte, and the corresponding 16-byte signing network ID:

| Network | Genesis RandomX key |
|---|---|
| mainnet | cfc058edc41a0c820556840935d9770e2dfc1aa7b1680de998d0f82b0959acb6 |
| testnet | 2c22ede6921c00054ffe163fe5a7376c34e8e149d56cc26c71534bd6795a9017 |
| regtest | c71f37915f501530f3b06a35052e4af75fbc51c4d7da7f8f0390f2f324bfbf29 |

## Not yet independently reproduced

- RandomX digest for any serialized genesis header, selected nonce, or resulting block ID.
- Numeric mainnet/testnet initial target and network PoW limit.
- Mainnet/testnet 60-second calibration on the proposed AMD EPYC 7313P reference profile.
- Numeric benchmark-selected block, transaction, count, and coinbase serialization limits.
- Complete canonical profile fingerprint against a finalized, complete consensus schema.
- Full consensus parameter set and storage/profile compatibility behavior.

The current GitHub benchmark workflow has been changed to measure sustained full-memory RandomX hashing rather than only dataset initialization. Its hosted runner is variable and exploratory; it cannot substitute for the named reference host. The workflow and benchmark source still require compilation and execution evidence.

## Verification boundary

These checks validate specific encodings and SHA-256 derivations only. They do not constitute an independent implementation of RandomX, a complete independent consensus implementation, or an external security review. Draft manifests remain non-loadable until every required field is resolved and independently checked.
