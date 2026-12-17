# Miner candidate validation (prototype)

The node must treat every miner response as untrusted. The helper in
`src/candidate_validation.rs` implements the first validation boundary for a
candidate header against the exact `MiningWork` snapshot the node issued.

## Checks performed

1. The candidate job identifier must match the issued job.
2. The issued nonce-attempt budget must be nonzero.
3. The submitted nonce must be in the half-open range
   `[work.header.nonce, work.header.nonce + work.max_attempts)`, without
   arithmetic wraparound.
4. Every header field except the nonce must exactly match the issued template.
5. The node recomputes RandomX using the issued key and canonical serialized
   candidate header; it does not trust the digest supplied by the miner.
6. The supplied digest must equal the recomputed digest, and the recomputed
   digest must meet the issued header target under the issued proof-of-work
   limit.

The helper distinguishes stale jobs, malformed nonce ranges, changed header
fields, false digest claims, insufficient work, and PoW-engine failures.

## Important boundary

This is not block acceptance. The helper can only be safe when the node itself
created the work snapshot from validated chain state. Before accepting a block,
the node must additionally check the active parent/tip, expected target and
difficulty history, timestamp rules, RandomX key selection against the
candidate's parent chain, transaction Merkle root, block structure, coinbase
subsidy plus fees, every transaction and signature, UTXO state transition,
duplicate/spent inputs, and chain selection rules. The `CandidateBlock` protocol message carries the job ID, header, and claimed
digest; the in-process submission service receives the complete transaction
body separately. This is not a network submission endpoint: there is still no
transport, authenticated miner session, job expiry, or replay protection.
The prototype must not be exposed as a public mining service.

## In-process block-submission integration

The `mining_service::accept_miner_candidate` path now joins the issued-work
check to complete block acceptance. It first validates the candidate against
the node-owned active work registry, then passes the candidate header and the
separately supplied complete transaction body through
`NodeChainstate::accept_block`. That second step repeats consensus validation;
a successful header check alone never commits a block. The registry is
invalidated only after chainstate acceptance succeeds, so a rejected block
does not consume the active job.

The `accept_miner_candidate_with_mempool` wrapper additionally revalidates
the mempool after the block has committed and returns the transaction IDs
dropped during that refresh. If registry invalidation fails because its lock
is poisoned after the chainstate commit, the accepted block remains
authoritative and the result reports `work_invalidated = false`; callers
must not interpret that condition as a rolled-back block.

This is an in-process integration only. It does not add transport,
authentication, job expiry, or a remotely reachable submission endpoint.


## Consensus-target gate

The additional `validate_candidate_with_expected_target` entry point accepts
an expected target and network proof-of-work limit supplied by trusted node
code. It first requires the issued work's proof-of-work limit to equal the
configured network limit, then checks that the work header's target exactly
matches the independently derived expected target and lies within the network
limit. Only after those checks does it run the existing nonce/template/RandomX
candidate validation.

The expected target must be calculated from the candidate's exact parent
branch using the branch-aware difficulty helpers. This function deliberately
does not choose a parent, calculate retarget history, or validate a complete
block. Callers must not pass a target or proof-of-work limit supplied by a
miner or peer. Tests cover the matching-target path, a miner-selected target,
and a work snapshot carrying a different proof-of-work limit.


## Parent-branch difficulty entry point

The `validate_candidate_for_branch` entry point removes one important caller
foot-gun: rather than accepting an arbitrary expected target, it derives the
expected target itself from the candidate header's parent hash and a
`BranchBlockIndex` of previously validated blocks. It checks the candidate
height against that exact parent, applies the configured retarget interval,
timespan, clamp factor, and network proof-of-work limit, then runs the
consensus-target gate and RandomX candidate checks.

The caller must supply the active consensus parameters from trusted local
configuration and an index populated only after full block validation. This
does not make the index a validator, and it does not validate timestamp
policy, block body, transactions, reward, or UTXO transitions. Tests cover
successful branch-derived target validation, an unknown parent, and a
candidate-height mismatch.
