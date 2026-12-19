# V1 activation and compatibility policy approval proposal

**Status: proposed for owner approval; not normative.** This proposal freezes a conservative initial policy without inventing activation heights or future upgrade parameters.

## 1. Initial v1 activation

- Each network's v1 consensus rules apply from its trusted genesis block (height 0) and to every descendant unless a later, separately approved consensus deployment says otherwise.
- The canonical network profile is selected locally by the operator/configuration. Its network name, 16-byte signing ID, four-byte P2P magic, genesis block identifier, profile version, consensus parameters, and storage schema identity form one trusted binding.
- Peer messages, peer software versions, miner work messages, and data found in the database MUST NOT select or override local consensus rules.
- Header version 1, transaction version 1, the approved v1 spend template, coinbase format, and approved RandomX profile are interpreted only under that selected v1 profile.

## 2. Future consensus upgrades

- V1 defines no automatic, threshold-based, miner-signaling, or peer-negotiated consensus activation mechanism.
- Every future consensus change requires a separately reviewed deployment specification before implementation. That specification MUST identify the affected network(s), a fixed activation height for each network, the exact first candidate height using the new rules, parent-branch transition semantics, rollback/fork behavior, and independent vectors immediately before/at/after activation.
- Activation is evaluated from the candidate's height on its exact parent branch, never from wall-clock time, local software version, peer claims, or a global height detached from the branch.
- A block at the activation height is validated wholly under the explicitly specified new rules; its parent and all earlier blocks remain validated under the prior rules. No block may be accepted under a mixture chosen opportunistically by the node.
- If a future change cannot safely use a fixed-height boundary, its deployment proposal must define a different explicit mechanism and its complete state machine; no fallback is implied by this policy.

## 3. Version namespaces and unknown values

Header version, transaction version, script tag/version, signature domain, P2P envelope version, P2P network magic, miner-work protocol version, RandomX profile, canonical network-profile version, and storage schema version are separate namespaces. Updating one MUST NOT implicitly update another.

- Unknown header or transaction versions are invalid unless a future activation specification explicitly defines their meaning at that height.
- Unknown or unsupported script templates remain invalid to spend under v1; no permissive fallback is allowed.
- Unknown P2P envelope versions are rejected and the peer connection is closed. There is no downgrade retry to an older envelope version unless a future peer-protocol specification explicitly defines safe negotiation.
- The four-byte network magic selects the expected P2P network namespace only. It does not prove consensus compatibility or authorize peer-provided consensus settings. The node continues to validate every block under its locally selected profile.
- The 16-byte signing network ID remains bound into transaction authorization and MUST NOT be changed as an incidental protocol or software upgrade.
- Unknown miner-work protocol versions are rejected; miner protocol compatibility does not alter block consensus.

## 4. Storage compatibility

- Every persistent chainstate database MUST be bound to a canonical profile fingerprint and an explicit storage schema version.
- The fingerprint MUST cover at least the network name, genesis identifier, profile version, and consensus-critical parameter set. A database opened with a different fingerprint or unsupported schema MUST fail closed before replay or mutation.
- There is no automatic in-place migration or downgrade in v1. A future migration requires a separately versioned procedure, backup/restore instructions, crash-safe staging, validation against the target profile, and an explicit rollback boundary.
- Software release versions are not profile fingerprints and MUST NOT be used as substitutes.

## 5. Compatibility behavior

A node that does not implement the locally required consensus rules MUST NOT accept blocks using those rules, advertise itself as consensus-compatible, or silently downgrade validation. A peer that cannot speak the configured P2P envelope version or selected network is disconnected. Nodes may retain old immutable block data for diagnostics, but it cannot be treated as valid chainstate under an unsupported profile.

## 6. Required verification

Before profile freeze, publish independent vectors for each network's profile fingerprint and genesis binding, wrong-network signing/handshake rejection, unsupported header/transaction/script/envelope/work versions, and database mismatch refusal. For every future upgrade, add branch-specific tests at activation-1, activation, and activation+1; forks with different ancestry across the boundary; mixed-version peers; downgrade attempts; interrupted migration; backup restore; and rollback refusal/success cases.

## Owner decision requested

Approve or reject this conservative policy: v1 applies from each network's genesis; no generic signaling/negotiation activates consensus changes; each future change requires an explicit network-specific fixed-height deployment specification (unless it separately defines and reviews another mechanism); unknown consensus/protocol versions fail closed; peers never choose local consensus rules; and persistent storage is bound to a profile fingerprint/schema with mismatch refusal and no automatic migration.
