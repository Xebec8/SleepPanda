# Security and test-network readiness review

**Status: not ready for public test-network deployment.** This is a source-level engineering review, not an independent security audit. It does not establish consensus correctness, production safety, or operational readiness.

## Controls verified in the current source

- Peer framing rejects empty and oversized frames before buffering the declared body. The default frame budget is 4 MiB; message envelopes apply a second payload limit.
- Peer sessions enforce protocol versions and handshake ordering, reject application traffic before establishment, and fail closed on framing, envelope, or handshake errors.
- TCP reads use a caller-sized buffer. Outbound writes use a bounded per-connection queue, preserve frame order, and expose backpressure.
- The peer runtime enforces a configured peer-count ceiling, handshake and idle expiry, and closes sockets when peers are disconnected or rejected.
- Wire codecs bound header locators, header batches, transaction inventories, block requests, and encoded block/transaction bodies. Sync helpers validate requested block membership and duplicate responses before returning bodies for consensus admission.
- UTXO snapshot and journal readers enforce file-size limits while reading. Journal appends are synced before success is reported; snapshot publication uses a same-directory temporary file, file sync, rename, and parent-directory sync on Unix.
- The UTXO snapshot checksum is an accidental-corruption check, not authentication.

## Release blockers

1. **No complete node executable or supervised event loop.** The repository exposes caller-owned runtime components. It does not yet provide a daemon that owns listener lifecycle, outbound dialing, timers, message dispatch, chainstate persistence/recovery, and orderly shutdown as one tested process.
2. **No frozen network profile.** Network identity, genesis, proof-of-work/difficulty schedule, consensus validation limits, and storage recovery policy must come from a reviewed, immutable network profile. Operational CLI/config parsing is not a substitute.
3. **No end-to-end public test-network qualification.** Existing tests cover independent chainstate synchronization/reorganization and TCP peer message exchange, but do not demonstrate multiple complete node processes syncing, mining, restarting, and recovering under adversarial or lossy network conditions.
4. **No global resource budget.** Frame and write-queue limits are per connection and the peer count is bounded, but there is no single enforced budget for aggregate buffered bytes, decoded message work, block/transaction validation cost, disk growth, or mining CPU across the process.
5. **Incomplete peer abuse controls.** The runtime has handshake/idle expiry and bounded queues, but the reviewed path does not provide a complete operator policy for inbound connection rate limits, per-peer message/request quotas, misbehavior scoring, bans, or address reputation.
6. **Storage operations need crash/recovery qualification.** The snapshot and journal primitives have useful durability bounds, but a full daemon-level startup, replay, compaction, backup, disk-full, and crash-injection qualification is still required.

## Required work before test-network launch

- Freeze and review the complete network profile, including genesis and all consensus parameters; add compatibility tests that fail closed on profile mismatch.
- Implement the node executable and supervise peer, chainstate, mempool, mining, storage, and shutdown lifecycles.
- Add process-wide memory, CPU, disk, and validation-work budgets, plus per-peer request and message quotas.
- Add inbound connection throttling, peer scoring/ban policy, and operational observability for rejected messages, timeouts, queue pressure, and storage failures.
- Run multi-process tests covering initial sync, competing branches/reorgs, transaction relay, mining, disconnect/reconnect, restart/replay, malformed peers, slow peers, and resource exhaustion.
- Perform crash-injection and disk-full tests for journal append, snapshot publication, recovery, and reorganization commits.
- Obtain independent consensus and security review before exposing a public network.

## Scope and limitations

This review inspected peer framing/session/runtime, the bounded write queue, block-sync helpers, UTXO persistence primitives, and node configuration documentation. It is not a line-by-line audit of every consensus, cryptographic, or storage module. No local build, benchmark, fuzzing campaign, sanitizer run, or penetration test was performed as part of this review.
