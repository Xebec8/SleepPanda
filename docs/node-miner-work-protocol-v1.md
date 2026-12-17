# Node-to-miner work protocol v1 (prototype)

This document describes the bounded binary codec in `src/work_protocol.rs`.
It is a serialization milestone, not a deployed peer-to-peer or RPC service.

## Frame

All integers are unsigned little-endian unless noted.

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | ASCII magic `SPNW` |
| 4 | 1 | Protocol version, currently `1` |
| 5 | 1 | Message kind: `1` work, `2` candidate |
| 6 | 4 | Payload length |
| 10 | variable | Payload |

The decoder requires exact frame length, rejects unknown versions and kinds,
and caps payloads at 256 bytes.

## Work message (kind 1)

Payload fields, in order:

1. Job identifier: 8 bytes.
2. RandomX key length: 1 byte, range 1–60.
3. RandomX key: declared number of bytes.
4. Canonical SleepPanda header: exactly 116 bytes.
5. PoW limit: 32-byte big-endian unsigned integer.
6. Maximum nonce attempts: 8 bytes.

The receiver must not treat the supplied key, target, header, or attempt count
as independently authoritative. A future node implementation must construct
the job from validated chain state, bind it to the active tip and consensus
rules, and enforce its own work limits.

## Candidate message (kind 2)

Payload fields, in order:

1. Job identifier: 8 bytes.
2. Candidate header: exactly 116 canonical bytes.
3. Claimed digest: 32 bytes.

A node must independently recompute proof of work and perform full block and
consensus validation. The digest is diagnostic data, not proof of validity.

## Security and implementation status

The codec is deterministic and length-bounded, but it provides no transport,
peer authentication, encryption, replay protection, job expiry, or rate
limiting. The current miner CLI and one-shot worker do not yet consume a live node
service. The node does now have an in-process integration boundary: trusted
code can publish validated work through `mining_service`, and a submitted
candidate plus its complete transaction body can be passed to
`accept_miner_candidate` for active-job matching, local proof-of-work
recomputation, and full chainstate validation. This is not a remote endpoint:
transport, peer authentication, replay protection, job expiry, and request
rate limiting remain unimplemented. Do not expose the codec as a public mining
API until those components are implemented and reviewed.
