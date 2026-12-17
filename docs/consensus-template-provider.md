# Consensus-derived mining template provider

Status: partial in-process implementation with remaining consensus and integration gates. This document does not define new consensus parameters.

## Purpose

A miner must receive work that was constructed by the node from its validated candidate-parent branch. A caller-supplied header, RandomX key, target, or reward is not a trusted template. The existing `NodeWorkRegistry` is only a lifecycle and candidate-checking boundary; it cannot establish that published work is consensus-correct.

The repository now has an in-process template-construction path: `NodeChainstate` owns the validated branch index and active chainstate; `mining_template::build_mining_work` derives the parent-bound height, timestamp validity, difficulty target, RandomX key ancestor, transaction IDs, and Merkle root; `mining_service` builds a reward transaction, selects mempool entries, and publishes the work through `NodeWorkRegistry`. This is a partial provider, not yet a single immutable-view abstraction or a complete production block-assembly pipeline.

## Required inputs and derivations

| Template field | Trusted source / required derivation | Current repository status |
|---|---|---|
| Parent block hash and candidate height | Exact active/selected parent from validated block index; height is parent height + 1 | `NodeChainstate` owns a validated `BranchBlockIndex` and exposes active/best-work tip selection |
| Cumulative subsidy already issued | Parent's validated chainstate metadata | Active tip metadata records cumulative subsidy and `build_active_coinbase` uses it |
| Subsidy | `subsidy_for_next_block(parent.cumulative_subsidy_issued)` | Monetary schedule exists |
| Transaction fees | Sum of input-minus-output fees from transactions independently validated for this candidate block | Mempool selection and fee aggregation exist in `publish_active_mempool_work`; full candidate-parent UTXO-aware assembly remains limited |
| Reward transaction | Subsidy + validated fees, with a canonical coinbase/reward transaction encoding | `build_active_coinbase` constructs the coinbase from recorded subsidy and selected validated fees; full block acceptance revalidates reward rules |
| Transaction Merkle root | Canonical transaction IDs and a frozen Merkle construction, including odd-leaf and empty-block rules | Transaction IDs and transaction Merkle-root construction are implemented and used by `build_mining_work` |
| Timestamp | Node clock constrained by the chain's finalized timestamp policy, including median-time-past and future-time bounds | Candidate timestamp validation exists and is applied during template construction |
| Target | Derived from the candidate parent's ancestry and the approved retarget algorithm, including first-interval and reorg behavior | Branch-aware target derivation is used during template construction; protocol parameter finalization remains an explicit gate |
| RandomX key | Resolve `key_block_height(candidate_height)` on the candidate parent's ancestry, then use that ancestor's canonical block ID as key material | `BranchBlockIndex` resolves the scheduled RandomX key ancestor on the selected parent branch |
| Header version and nonce | Version from approved activation rules; nonce initialized by node and changed only by miner | Template builder currently sets version 1; version activation policy remains to be frozen |

## Required provider boundary

The long-term provider should accept one read-only, internally consistent chain view rather than independent caller-provided values. The current template builder receives a branch index, consensus parameters, and an explicit parent hash; it correctly derives ancestry-sensitive fields from that parent, but the caller still supplies the transaction list and timing inputs. A future immutable view should pin UTXO state, ancestor lookup, target history, subsidy, and selected transactions together so data from different branches cannot be mixed.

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
