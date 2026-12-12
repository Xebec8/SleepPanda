# SleepPanda block header and proof-of-work — proposal

**Status:** Engineering proposal only. This document does not activate consensus rules and is not a mainnet specification. The proof-of-work algorithm and target limit remain unselected.

## Goals

- Make the bytes hashed by every node unambiguous.
- Ensure miners cannot choose an easier target for their own blocks.
- Keep the header small and straightforward to serialize.
- Keep proof-of-work algorithm selection separate from header structure until it has been reviewed and tested.

## Proposed fixed header layout

The proposed header is exactly 116 bytes, serialized in this order:

| Offset | Length | Field | Encoding |
|---:|---:|---|---|
| 0 | 4 | version | unsigned 32-bit little-endian |
| 4 | 32 | previous block hash | raw 32-byte digest, unchanged |
| 36 | 32 | transaction Merkle root | raw 32-byte digest, unchanged |
| 68 | 8 | timestamp | unsigned Unix seconds, 64-bit little-endian |
| 76 | 32 | target | unsigned 256-bit integer, 32-byte big-endian |
| 108 | 8 | nonce | unsigned 64-bit little-endian |

No padding, optional fields, alternate encodings, or trailing bytes are permitted in this version. A future header format must use an explicit version/activation rule; nodes must not silently reinterpret old headers.

### Why store the full target?

A 32-byte target is less compact than Bitcoin's 4-byte compact representation, but it avoids compact-target normalization and overflow edge cases in the first implementation. Nodes must independently calculate the expected target from validated chain history and reject a header whose target field differs. A miner therefore cannot set its own easier target.

This is a proposal; compact encoding can be considered later if bandwidth measurements justify the added consensus complexity.

## Proposed proof-of-work verification

The final hash algorithm is not selected yet. Once selected, its exact version and parameters must be frozen.

For a candidate header, the eventual verifier must:

1. Serialize the header using the exact 116-byte layout above.
2. Compute the selected proof-of-work function over those exact bytes, with no implicit text encoding or platform-dependent fields.
3. Obtain exactly 32 digest bytes.
4. Interpret the digest as an unsigned 256-bit big-endian integer.
5. Interpret the header target as an unsigned 256-bit big-endian integer.
6. Accept proof of work only when the digest integer is less than or equal to the target integer.
7. Separately verify that the target equals the consensus-required target for this block height and parent chain, and is nonzero and no greater than the network proof-of-work limit.

The proof-of-work digest is proposed as the block identifier as well. This must be confirmed when the hash algorithm is selected. Transaction IDs and Merkle-tree hashing require their own explicit, domain-separated rules; they must not be assumed to use the block-header hash procedure.

## Target and difficulty rules

- The network proof-of-work limit is a fixed consensus constant, but its numeric value is not selected in this proposal.
- The initial target is exactly that limit (normalized launch difficulty 1).
- The target in each block must equal the result of the deterministic retarget calculation for its height and parent chain.
- The proposed retarget interval is 2,016 blocks, target spacing 60 seconds, target timespan 120,960 seconds, and elapsed-time clamp one-quarter to four-times.
- Retarget ancestor timestamp selection, median-time-past, future-time limits, and boundary-height convention must be finalized together before code integration.
- No per-block target changes or miner-selected minimum-difficulty exception are proposed for mainnet.

## Nonce exhaustion

The nonce is 64-bit unsigned. A miner that exhausts the nonce space must change the coinbase extra-nonce or another explicitly specified transaction field, which changes the Merkle root, then resume searching. The coinbase format and extra-nonce rules are not yet specified; miners must not mutate arbitrary header bytes or transaction ordering outside consensus rules.

## Timestamp validation

A timestamp is not trusted merely because it appears in a header. The final consensus specification must define:
- Median-time-past calculation and the exact ancestor window.
- Whether a candidate timestamp must be strictly greater than median-time-past.
- The maximum permitted future offset and how node clocks are handled.
- Timestamp behavior at retarget boundaries and during reorganizations.

Until those rules are frozen, the timestamp field is a serialization proposal, not a complete validation rule.

## Algorithm selection: open

RandomX is still a candidate, not a finalized decision. Before choosing it (or another algorithm), compare:
- Independent implementations and reproducible known-answer test vectors.
- Exact version, parameters, memory requirements, initialization, and seed/key schedule.
- Deterministic behavior across supported CPU architectures and operating systems.
- Dependency maintenance, licensing, security review, and denial-of-service considerations.
- Mining performance on ordinary consumer hardware and the effect of memory requirements.
- Whether the selected function safely supports the exact 116-byte header input.

Do not advertise the chain as RandomX-secured or release a miner until these points are settled and implemented.

## Required tests before consensus integration

- Byte-for-byte serialization vectors for every field and the full header.
- Reject truncated, oversized, and malformed headers.
- Target integer boundary vectors, including zero, one, the proof-of-work limit, and values above the limit.
- Proof-of-work comparison vectors for digest just below, equal to, and just above target.
- Reject a valid digest paired with a miner-chosen target that differs from the expected target.
- Verify target calculation at every retarget boundary, including reorganizations.
- Cross-platform known-answer vectors for the selected proof-of-work algorithm.
- Verify nonce rollover and coinbase extra-nonce behavior.

## Launch gate

This proposal must not be treated as launch-ready. Mainnet requires a selected and audited proof-of-work algorithm, a numeric proof-of-work limit, frozen timestamp and retarget boundary rules, canonical serialization test vectors, complete node validation, and independent review.

## Header target validation prototype

`BlockHeader::validate_target` now rejects a zero network limit, a zero header target, and a target above the configured network limit. `BlockHeader::validate_expected_target` additionally compares the header field byte-for-byte with an independently calculated expected target and rejects a miner-selected easier or otherwise different target. The caller must derive that expected target from validated parent-chain history; these methods do not calculate difficulty, validate timestamps, verify proof of work, or establish that the supplied parent is valid. The target remains a full 32-byte big-endian integer as specified above.

## Parent-derived target validation prototype

The difficulty module now converts between the header's canonical 32-byte big-endian target and its internal four-limb arithmetic representation. `expected_target_for_candidate_branch` reads the previous block's committed target from the branch index, checks it against the configured proof-of-work limit, verifies the candidate height, and either inherits that target or computes the boundary retarget from timestamps on the exact parent branch. `validate_candidate_header_target` then requires the candidate header to carry that exact result.

These are integration primitives, not a complete consensus validator. The index must contain only fully validated blocks; the caller must supply the network's frozen retarget parameters and limit. The proposal's retarget boundary convention and timestamp policy remain open, and the helper does not verify proof-of-work hashes, median-time-past, future-time limits, transactions, or fork choice. In particular, it must not be used as a substitute for full block validation.
