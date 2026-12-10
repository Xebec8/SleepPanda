# Block Consensus Decision Brief — Draft for Owner Review

**Status: APPROVED.** The project owner approved all ten recommended choices on 2026-12-10. The authoritative consolidated design baseline is [docs/consensus-v1-spec.md](consensus-v1-spec.md). Items explicitly identified there as launch gates remain unresolved and are not silently frozen by this approval.

## Decisions requested

The goal is a small, deterministic v1 block format that is straightforward to implement independently and validate on ordinary hardware. Each item includes a recommended starting point and alternatives.

## 1. Block identifier and proof-of-work digest

**Recommendation:** use the 32-byte RandomX proof-of-work digest as the block identifier, interpreted as a big-endian integer for the target comparison. The exact RandomX version, key schedule, and header bytes must be frozen together. The digest is already recomputed by every validating node, so a second block-ID hash is unnecessary.

**Alternative:** calculate a separate domain-separated SHA-256 block ID from the serialized header, while retaining RandomX digest only as the PoW result. This separates identity from mining algorithm but adds another identifier and more implementation surface.

**Question:** should the RandomX digest itself be the canonical block hash/identifier?

## 2. Transaction Merkle commitment

**Recommendation for v1:**
- Include every transaction exactly once, in block order, including the coinbase/reward transaction.
- Start from each transaction's approved TxId bytes (the raw 32-byte digest, not its hex text).
- For each parent node calculate SHA256 with the exact prefix bytes "SleepPanda/MerkleNode/v1" followed by one NUL byte, then left and right 32-byte child hashes.
- If a level has an odd number of nodes, duplicate the final node as its right sibling.
- For a one-transaction block, use that transaction's raw TxId as the Merkle root (no extra leaf hash).
- Reject a block with zero transactions.

This uses the already approved TxId and SHA-256 suite while giving internal nodes a dedicated domain tag. It is compact and easy to test, but does not add a separate leaf hash.

**Alternative:** domain-separate leaves too, using SHA256 of "SleepPanda/MerkleLeaf/v1", one NUL byte, and TxId. This provides stronger structural separation between leaf and internal-node hashes, at the cost of an extra hash per transaction.

**Question:** approve the simple raw-TxId-leaf tree, or prefer domain-separated leaf hashes?

## 3. Coinbase/reward transaction structure

**Recommendation for v1:**
- Exactly one coinbase transaction, and it must be transaction index zero.
- It has exactly one input with a reserved null outpoint: all-zero previous TxId and output index 0xffffffff.
- Its unlocking data is bounded by the final block/transaction limits and is not signature-authorized.
- It may create one or more ordinary spendable outputs.
- Its TxId is computed using the approved unsigned transaction encoding; its AuthId is not used for block identity.
- No ordinary transaction may use the reserved null outpoint.
- Coinbase output total must not exceed newly issued subsidy plus fees calculated from valid ordinary transactions.

**Alternatives:** a dedicated coinbase data structure instead of reusing Transaction; or a coinbase extra-nonce field outside ordinary unlocking data. A dedicated type is cleaner but needs a separate canonical encoding and TxId treatment.

**Question:** reuse the existing transaction shape with a reserved null outpoint, or define a dedicated coinbase type?

## 4. Coinbase maturity

**Recommendation:** require coinbase outputs to mature after 100 confirmations before they may be spent. Define maturity precisely as: an output created in block height H is spendable in a candidate block only when candidate_height is greater than or equal to H + 100.

This is a conservative anti-reorg safeguard familiar to UTXO-chain users, but it delays miner access to rewards.

**Alternatives:** coinbase outputs spendable immediately (simpler, but exposes miners and recipients to shallow reorganizations); or choose another explicit confirmation count.

**Question:** use 100 blocks, immediate spendability, or another number?

## 5. Timestamp validity

**Recommendation:**
- Require candidate timestamp to be strictly greater than the median timestamp of the previous 11 blocks (or all available ancestors if fewer than 11 exist).
- Reject timestamps more than 2 hours ahead of the validating node's adjusted wall clock.
- Use the candidate header timestamp as the timestamp recorded in the block index.
- Keep retarget timestamp sampling separate and explicitly specified; do not treat the difficulty sampling span as the median-time-past rule.

The future-time rule is inherently node-clock-sensitive for initial relay/acceptance; implementations should document clock adjustment and avoid permanently invalidating stored blocks solely because wall-clock time later changes.

**Alternatives:** a different median window or future allowance. A stricter future limit may increase accidental rejection under clock skew.

**Question:** approve median-time-past over 11 blocks and a 2-hour future allowance?

## 6. Same-block transaction dependencies

**Recommendation:** permit an ordinary transaction to spend an output created by an earlier ordinary transaction in the same block. Do not permit spending outputs created by later transactions. Coinbase outputs from the current block are not spendable within that same block.

This makes transaction order meaningful and aligns with sequential UTXO application. Validation must resolve inputs against the evolving staged UTXO set, not only the parent snapshot.

**Alternative:** prohibit all same-block spends, simplifying validation but preventing compact dependency chains inside one block.

**Question:** permit earlier-transaction dependencies as recommended?

## 7. Transaction lock-time and sequence

**Recommendation for an intentionally simple v1:** require lock_time == 0 and sequence == 0xffffffff on every ordinary input. This disables relative/absolute timelocks until a separately reviewed upgrade defines their exact semantics.

**Alternative:** implement Bitcoin-like absolute lock-time semantics now, with explicit timestamp/height threshold and finality rules. Relative lock-time would be a further separate decision.

**Question:** keep v1 finality simple by requiring zero lock_time and final sequence?

## 8. Initial resource limits

**Recommendation:** do not choose numeric limits by intuition. First benchmark serialization, signature verification, RandomX validation, memory use, and propagation on modest reference hardware. Then publish explicit limits in a versioned network configuration.

At minimum, freeze:
- maximum serialized block bytes;
- maximum transaction bytes;
- maximum transaction count per block;
- maximum inputs and outputs per transaction;
- maximum locking and unlocking script bytes;
- maximum coinbase data bytes.

All parsers must enforce aggregate limits before allocating large buffers. The same limits must be used by block validation, transaction relay, wallet construction, and mining template creation.

**Question:** approve a benchmark-first policy rather than selecting arbitrary numbers now?

## 9. Network identity

**Recommendation:** use distinct fixed 16-byte network IDs for mainnet, testnet, and regtest. The mainnet value must be explicitly selected and recorded before signing or transaction validation is enabled on a public network. Never accept a peer-supplied network ID as authoritative.

**Question:** approve 16-byte network IDs, with values to be chosen later?

## 10. Fork choice and reorganizations

**Recommendation:** choose the valid chain with the greatest cumulative work, where each block's work is derived deterministically from its validated target. Use a deterministic tie-break only for local selection among equal-work tips; do not let a peer dictate the tie-break. Reorganization must disconnect old-branch blocks and connect new-branch blocks using validated undo data, with durable chainstate transitions committed atomically.

This is the conventional Nakamoto-style rule, but it requires careful overflow-safe cumulative-work arithmetic and crash-recovery tests.

**Question:** approve greatest cumulative work as the fork-choice rule?

---

## Approval record

All ten recommendations in this brief were approved by the project owner on 2026-12-10. They have been consolidated into [docs/consensus-v1-spec.md](consensus-v1-spec.md), including byte-level Merkle vectors and explicit launch gates. The approval does not resolve the separately listed difficulty profile, genesis, RandomX key schedule, numeric resource limits, network-ID values, or coinbase extra-nonce encoding.

## Important scope note

This brief does not decide the previously proposed 2,016-block difficulty interval, 60-second target spacing, initial PoW limit, RandomX key schedule, genesis block contents, or activation/versioning mechanism. Those remain separate consensus decisions and must be reviewed together before any public launch.
