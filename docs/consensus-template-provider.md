# Consensus-derived mining template provider

Status: implementation gate and architecture draft. This document does not define new consensus parameters and does not claim that a block-template provider exists.

## Purpose

A miner must receive work that was constructed by the node from its validated candidate-parent branch. A caller-supplied header, RandomX key, target, or reward is not a trusted template. The existing `NodeWorkRegistry` is only a lifecycle and candidate-checking boundary; it cannot establish that published work is consensus-correct.

The next implementation milestone is a provider that derives every consensus-sensitive field from a single immutable view of validated chain state, then publishes the resulting `MiningWork` snapshot.

## Required inputs and derivations

| Template field | Trusted source / required derivation | Current repository status |
|---|---|---|
| Parent block hash and candidate height | Exact active/selected parent from validated block index; height is parent height + 1 | Chainstate journal records tip metadata, but no integrated validated block index or branch selector |
| Cumulative subsidy already issued | Parent's validated chainstate metadata | `ChainTip` stores cumulative subsidy in the journal prototype; it is not yet connected to block acceptance |
| Subsidy | `subsidy_for_next_block(parent.cumulative_subsidy_issued)` | Monetary schedule exists |
| Transaction fees | Sum of input-minus-output fees from transactions independently validated for this candidate block | No integrated block/mempool selection and fee-validation pipeline |
| Reward transaction | Subsidy + validated fees, with a canonical coinbase/reward transaction encoding | Reward limit validation exists; block/coinbase construction does not |
| Transaction Merkle root | Canonical transaction IDs and a frozen Merkle construction, including odd-leaf and empty-block rules | Transaction IDs exist; block/Merkle hashing is explicitly deferred |
| Timestamp | Node clock constrained by the chain's finalized timestamp policy, including median-time-past and future-time bounds | Header stores timestamp; no timestamp consensus validator |
| Target | Derived from the candidate parent's ancestry and the approved retarget algorithm, including first-interval and reorg behavior | Arithmetic prototype exists; history lookup, MTP, branch/reorg integration, and initial-target constants are not frozen |
| RandomX key | Resolve `key_block_height(candidate_height)` on the candidate parent's ancestry, then use that ancestor's canonical block ID as key material | Height schedule exists; block-ID derivation and branch-aware ancestor lookup are not integrated |
| Header version and nonce | Version from approved activation rules; nonce initialized by node and changed only by miner | Header codec exists; version activation rules are not frozen |

## Required provider boundary

The provider should accept one read-only, internally consistent chain view rather than independent caller-provided values. The view must be pinned to a specific parent hash and expose verified ancestor lookup, target history, cumulative subsidy, and the selected validated transactions. It must not combine a parent from one branch with timestamps, key ancestors, or difficulty history from another branch.

The provider should:

1. Verify the parent is still eligible as the selected candidate tip.
2. Derive candidate height with checked arithmetic.
3. Resolve the RandomX key ancestor on that exact parent branch.
4. Derive the target from that branch's required history.
5. Choose a timestamp under the eventual timestamp consensus rules.
6. Select only transactions already validated against the candidate parent's UTXO view; calculate fees itself.
7. Construct the reward transaction under the subsidy-plus-fees limit.
8. Compute the transaction commitment using the frozen transaction/Merkle rules.
9. Construct and serialize the header, then build `MiningWork` with a bounded attempt budget.
10. Publish through a node-owned authority that is not exposed to untrusted peers.
11. Invalidate the work snapshot whenever the selected parent changes, a reorganization changes its ancestry, or shutdown begins.

The provider must fail closed if any required rule or state lookup is unavailable. It must never fall back to a miner-supplied target, key, parent, fee total, or transaction root.

## Consensus decisions that must be frozen before implementation

These are protocol decisions, not implementation details. The provider must not silently choose them:

- Genesis block ID and exact proof-of-work limit / easiest target.
- Block-ID hashing and transaction Merkle construction, including empty and odd-leaf behavior.
- Timestamp validation policy (median-time-past window, maximum future drift, and genesis behavior).
- Difficulty initialization and retarget boundary semantics, including how timestamps are sampled and how a reorganization recomputes history.
- RandomX key schedule activation/version and the canonical bytes used as key material.
- Block version/activation policy.
- Canonical reward transaction format and how subsidy issuance is updated on connect/disconnect.

Existing draft constants and prototypes are not automatically final consensus merely because code and tests exist.

## Safety and test requirements

Before work can be served to miners, tests must demonstrate:

- The provider rejects a parent that is not the selected validated tip.
- Every derived field is bound to the same parent branch.
- A reorganization cannot leave work using an ancestor from the old branch.
- Difficulty and RandomX key lookups use branch ancestry, not height-only active-chain lookups.
- Fees are calculated from validated transactions and cannot be inflated by a miner.
- The reward never exceeds subsidy plus valid fees and cumulative subsidy never exceeds the hard cap.
- Transaction commitment is deterministic for empty, single-transaction, odd-count, and reordered transaction sets.
- Invalid/missing history, overflow, invalid timestamps, and unresolved consensus versions prevent publication.
- Parent change invalidates old work before candidate acceptance.
- Candidate submission is followed by full block validation; a valid header/PoW alone is not block acceptance.

## Scope boundary

This provider is not a replacement for full block validation, fork choice, mempool policy, P2P transport, peer authentication, or durable chainstate. The current work protocol and registry prototypes do not supply those systems. The offline `spnd-mine` utility remains a nonce scanner for caller-supplied data, not a production node-connected miner.
