# Consensus activation and versioning decision record

**Status: v1 activation and compatibility policy approved; implementation and independent verification remain open.**

This record audits the current v1 design baseline and implementation. It does not select activation heights, signaling thresholds, upgrade mechanisms, or network-profile values.

## 1. Current implementation

| Surface | Current behavior | What this does not define |
|---|---|---|
| Block header | The canonical header is fixed at 116 bytes and contains a 32-bit version field. Contextual block validation accepts exactly version 1 and rejects every other value. | How a later header format or consensus version activates, whether old nodes reject or understand it, and how activation is tied to a network profile. |
| Transactions | Block transaction structure validation accepts exactly transaction version 1. | Future transaction versions, per-version field/script semantics, and activation or deprecation rules. |
| Peer message envelope | The envelope carries a 16-bit protocol version and rejects a version other than the configured version. The current version constant is 1. | Version negotiation, capability negotiation, minimum supported versions, downgrade behavior, and coordinated network upgrades. |
| Peer handshake | The Version payload contains a four-byte network magic and an eight-byte nonce. The current tests use `SPND` as the magic. | Production per-network magic assignments and a binding from the handshake identity to the complete canonical network profile/genesis. This four-byte magic is distinct from the 16-byte transaction-signature network ID. |
| Transaction authorization | The signing preimage uses the `SleepPanda/TxSig/v1\0` domain and a 16-byte network ID. The prototype single-key spend tag is `SPND/Ed25519/v1\0`. | Rules for introducing new signature domains, script versions, key types, or authorization semantics, including their activation and replay-protection policy. |
| RandomX | The repository pins a v2.0.1 candidate and a proposed 2,048-block key epoch with 64-block lag. | Approval of the algorithm profile and any future algorithm change, activation boundary, transition validation, or cross-version fork behavior. |
| Miner work protocol | The separate `SPNW` work protocol has its own version byte, currently 1, and rejects unknown versions. | Compatibility and upgrade policy for miner interfaces; this is not itself a block-consensus activation mechanism. |
| Persistent state | Storage configuration accepts caller-supplied network and validation parameters. | A canonical profile-version identifier, on-disk compatibility contract, migration rules, and safe refusal behavior for incompatible databases. |



## Owner approval proposal

See [`v1-activation-compatibility-approval-proposal.md`](v1-activation-compatibility-approval-proposal.md) for the recommended v1-from-genesis policy, fixed-height future deployments, fail-closed unknown-version handling, peer downgrade rules, and profile-bound storage refusal. This is a proposal only; owner approval is pending.

## 2. Owner-approved v1 activation and compatibility policy

The project owner approved the policy in `v1-activation-compatibility-approval-proposal.md` on 2026-12-19. V1 rules apply from each network's trusted genesis. V1 defines no generic signaling or peer-negotiated consensus activation. Every future consensus change requires a separately reviewed deployment specification, with a network-specific fixed candidate height and exact-parent-branch transition semantics (or a separately specified and reviewed alternative where fixed height is unsuitable). Unknown consensus and protocol versions fail closed; peers and software versions never select local consensus rules. Persistent chainstate MUST be bound to a canonical profile fingerprint and explicit storage schema; mismatches fail closed before replay or mutation. V1 has no automatic in-place database migration or downgrade.

This approves policy only. A proposed canonical fingerprint encoding and storage-binding contract is documented in `network-profile-fingerprint-proposal.md`. Owner approval, schema implementation, compatibility vectors, migration procedures for any future version, and independent review remain open verification/engineering gates.

## 3. Remaining decisions and verification gates

The project owner and consensus reviewers must decide and document:

1. **V1 activation scope:** whether version 1 is valid from genesis for the entire initial network profile, and the exact genesis/profile mapping to which that rule applies.
2. **Header upgrades:** whether future consensus upgrades use the existing 32-bit header version, a separately committed deployment signal, or another mechanism. Define reserved/unknown version handling.
3. **Activation mechanism:** select and specify the mechanism for each class of consensus change (for example, fixed height, median-time boundary, or a threshold-based deployment). Do not assume one mechanism is suitable for every change.
4. **Transition semantics:** define the exact first block at which new rules apply, whether validation is based on candidate height or parent state, and how competing branches crossing the boundary are validated.
5. **Compatibility and downgrade policy:** define behavior for old nodes, new nodes, peers advertising unsupported versions, and mixed-version operation. Specify whether and when old versions must stop relaying, serving, or accepting blocks.
6. **Transaction and script evolution:** define version dispatch, unknown-version behavior, signature-domain evolution, script-version selection, and replay protection across networks and upgrades.
7. **Proof-of-work algorithm changes:** approve the initial RandomX profile separately, then define how any later algorithm/key-schedule change is signaled and validated without ambiguous transition blocks.
8. **Network identity:** bind each network's fixed 16-byte transaction-signature ID, P2P magic, genesis identifier, consensus profile version, and activation schedule into one canonical trusted profile. Peer-provided fields must never choose local consensus rules.
9. **Storage compatibility:** define a persisted profile/schema identifier, startup mismatch behavior, backup/rollback expectations, and explicit migration procedures. A software version string alone is not a consensus or database compatibility identifier.
10. **Test vectors:** publish positive and negative vectors immediately before, at, and after each activation boundary; include forks that cross the boundary, mixed-version peer behavior, downgrade attempts, and database reopen/migration cases.

## 4. Implementation gaps and guardrails

- The existing strict version-1 checks are useful fail-closed behavior for the prototype. They are not an upgrade policy.
- The peer envelope version, four-byte P2P network magic, 16-byte transaction-signature network ID, header version, transaction version, script tag, RandomX candidate version, and storage schema are separate namespaces. They must not be conflated or implicitly incremented together.
- A P2P handshake success does not establish that a peer is running the correct consensus profile. The eventual node must compare its locally selected profile and genesis identity and must validate all received blocks under local rules.
- No consensus version or activation value should be inferred from software release numbers, peer claims, or test fixture constants.
- Do not add a permissive “accept unknown version” fallback. Unknown consensus versions must have explicitly specified behavior before implementation.
- This record is an audit, not an independent consensus review. No local build, test suite, fuzzing, or cross-version network test is claimed.

## 5. Required deliverables

Before marking activation/versioning resolved:

- An owner-approved activation and compatibility policy, with a versioned decision history.
- A canonical network-profile schema binding genesis, identifiers, consensus parameters, activation rules, and storage compatibility.
- Explicit validation dispatch for every supported block, transaction, script, and proof-of-work version.
- Independent transition-boundary and cross-version test vectors.
- A documented upgrade, rollback, and database migration procedure reviewed by an independent consensus/security reviewer.

The policy decision is approved, but activation/versioning remains a launch blocker until profile fingerprint encoding, storage schema binding/refusal, compatibility vectors, upgrade/rollback procedures, and independent review are implemented and verified.
