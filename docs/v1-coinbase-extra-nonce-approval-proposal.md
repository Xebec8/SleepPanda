# V1 committed coinbase extra-nonce proposal

**Status: owner-approved v1 consensus rule (2026-12-19).** This proposal resolves the Merkle-commitment gap without changing the approved TxId rule or the v1 ordinary spend template.

## Recommended encoding

Keep the coinbase input's unlocking data empty. Add one dedicated, zero-value commitment output to every non-genesis coinbase:

- Output 0 remains the miner payout output.
- Output 1 is an unspendable commitment output with value zero.
- Its locking script is exactly 26 bytes:
  - `0x6a` (`OP_RETURN`);
  - `0x18` (direct push of 24 bytes);
  - 16 ASCII bytes `SPND/CBExtra/v1` followed by NUL;
  - an unsigned 64-bit extra-nonce value, little-endian.
- The initial extra-nonce value is zero.
- No further outputs are added by the template builder. Any future coinbase payout splitting requires a separate policy decision; if allowed, it must preserve this commitment output at index 1.
- Genesis is exempt and remains exactly the previously approved single zero-value `OP_RETURN` output with script `6a`; it has no extra-nonce commitment.

The commitment output is provably unspendable and MUST never enter the UTXO set. The coinbase TxId commits to the output script and value, so changing the extra nonce changes the unsigned serialization, TxId, and Merkle root under the already approved hash rules.

## Counter and worker ownership

The node owns the extra-nonce counter. It starts at zero for each newly assembled coinbase template and advances by one only when the header's 64-bit nonce search space for that template is exhausted.

Workers receive immutable work snapshots. They do not allocate or modify extra-nonce values. Within one job, the existing shared nonce cursor allocates disjoint header-nonce ranges. On exhaustion, the node must retire the old job, increment the extra nonce with checked arithmetic, rebuild the coinbase and all dependent commitments, issue a strictly greater job ID, and publish new immutable work.

The extra-nonce counter MUST NOT wrap. If it reaches `u64::MAX` and the header nonce space is also exhausted, mining stops with an explicit exhaustion error; the node must not mutate unrelated transaction fields or silently reuse a prior commitment.

Restarting a node may restart the counter at zero because a new job is bound to the current parent, timestamp, payout script, selected transactions, and job lifecycle. A restarted node must never accept stale work from a prior process/job. If exact job identity cannot be guaranteed across restart, persist a monotonically increasing job generation or invalidate all prior work at startup.

## Validation rules

A block validator must independently enforce, for every non-genesis coinbase:

1. Exactly one coinbase transaction at index zero and the approved null outpoint/input sequence/lock-time structure.
2. Output 1 exists, has value zero, and has the exact 26-byte script format above.
3. The pushed tag matches byte-for-byte and the extra nonce is exactly eight little-endian bytes.
4. The commitment output is excluded from the UTXO set.
5. No other output is interpreted as an extra-nonce commitment.
6. Coinbase reward accounting sums only spendable payout outputs; the zero-value commitment output contributes no reward.
7. The complete transaction encoding, TxId, and Merkle root are recomputed from the received block. Miner-supplied TxIds or Merkle roots are never trusted.

A missing, malformed, duplicated, misplaced, nonzero-valued, or unsupported commitment output is invalid. Genesis uses its separately frozen exact encoding and must not be forced to include this ordinary-block commitment.

## Rollover and stale-work handling

When the 64-bit header nonce cursor reports exhaustion, the node must atomically:
- mark the old job inactive;
- checked-increment the coinbase extra nonce;
- rebuild the coinbase and its TxId;
- recompute the ordered transaction Merkle root and mining header;
- allocate a new, strictly increasing job ID;
- publish the new immutable work snapshot.

Any candidate tied to a retired job is rejected, even if its proof of work is otherwise valid. Candidate acceptance still validates the complete block against current chainstate and consensus rules.

## Required vectors and tests

Publish exact full coinbase serialization, unsigned serialization, TxId, AuthId, Merkle root, and header bytes for extra-nonce values 0, 1, and `u64::MAX). Include malformed tag, push length, script length, output index, nonzero commitment value, missing/duplicate commitment, counter exhaustion, header nonce exhaustion, rollover, stale candidate, and restart cases. Independent implementations must reproduce every byte and digest.

## Compatibility and resource limits

This is part of the v1 coinbase format and must be frozen before mining activation. The 26-byte commitment script counts toward the existing locking-script, transaction, and block byte limits. The final network resource profile must explicitly accommodate it. The format does not change ordinary transaction signing, TxId/AuthId domains, or the exact genesis coinbase.

## Approval status

The project owner approved the dedicated second zero-value OP_RETURN output and the exact 26-byte encoding/counter rules on 2026-12-19. This document records the normative v1 decision. Production code, independent vectors, and final resource-limit values remain outstanding.
