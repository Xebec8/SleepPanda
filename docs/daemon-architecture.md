# Node daemon architecture and implementation gates

**Status: partial process shell implemented; supervised daemon remains future work.** The `spnd-node` executable now provides help/version output and `--check-config` for operational settings. Normal startup deliberately fails closed because no reviewed network profile or profile-bound chainstate recovery lifecycle is available. The current crate still provides library components and caller-driven runtime APIs; this executable is not yet a running node.

## Process boundary

The future `spnd-node` binary should be a thin process adapter over the existing library. It must not contain consensus rules or silently supply consensus defaults. Its responsibilities are limited to configuration, resource ownership, lifecycle supervision, event-loop scheduling, signal handling, and operator-facing diagnostics.

The process should own these long-lived resources:

- A validated, immutable network profile selected explicitly at startup.
- A recovered `NodeChainstate`, opened using that profile's genesis, network identifier, consensus validation parameters, decoding limits, and recovery budgets.
- A `NodeRuntime` and its peer TCP runtime, mempool, request trackers, relay state, and mining coordinator.
- The bound nonblocking listener, outbound connection-attempt state, and peer connection factory derived from the same profile.
- A shutdown coordinator and process-wide resource-budget counters.

No resource may be opened using a guessed genesis, network ID, difficulty schedule, RandomX schedule, or consensus limit. Until a reviewed profile is checked into the repository and selected explicitly, the daemon must fail closed rather than start with placeholder consensus settings.

## Startup sequence

1. Parse CLI/configuration and reject unknown, duplicate, or invalid options.
2. Resolve an explicitly named network profile; verify its identity and profile version before touching chainstate.
3. Create/open the configured data directory with restrictive permissions and acquire an exclusive process lock.
4. Recover block storage and chainstate using profile-defined, bounded recovery limits. Abort on profile mismatch, corrupt journal state, or ambiguous recovery.
5. Construct the peer protocol factory, `NodeRuntime`, mining services, and listener from the validated profile and operational settings.
6. Publish readiness only after recovery and listener binding both succeed.

Operational flags (listen address, peer ceiling, poll cadence) must remain separate from consensus parameters. CLI overrides must never mutate the selected network profile.

## Supervised event loop

The initial implementation should use one owning thread and a bounded polling loop, matching the synchronous APIs already present. Each iteration should perform bounded work in a documented order:

1. Accept no more than the configured inbound-accept budget.
2. Advance a bounded number of outbound connection attempts with deadlines and retry backoff.
3. Poll peer reads and writes using fixed per-iteration byte/message budgets.
4. Expire handshake, idle, block-request, and transaction-request deadlines.
5. Dispatch received application messages through `NodeRuntime`; consensus admission must remain in the chainstate validation path.
6. Drain bounded chain/mempool notifications and schedule mining work only within an explicit CPU budget.
7. Persist/flush any required state and update health counters.
8. Wait for the configured poll interval, interruptible by shutdown.

A per-peer limit is not a process-wide limit. Before public test-network use, the supervisor must enforce aggregate bounds for open sockets, queued and decoded bytes, outstanding requests, validation work, mempool bytes/count, block storage growth, and mining CPU. If a budget is exhausted, behavior must be explicit (backpressure, reject, disconnect, or stop); it must not silently grow memory or skip consensus validation.

## Shutdown contract

Shutdown should be staged and idempotent:

1. Stop accepting inbound connections and starting new outbound attempts.
2. Stop publishing new mining jobs and cancel active jobs.
3. Stop admitting new peer-originated work; flush or explicitly abandon bounded outbound queues according to a documented deadline.
4. Disconnect peers and release all sockets.
5. Flush durable chainstate/storage using the journal's documented sync guarantees.
6. Release the data-directory lock and exit with a status that distinguishes clean shutdown from persistence or recovery failure.

A forced deadline may terminate network draining, but it must not report a clean shutdown if required durable writes failed.

## Required tests before calling it a daemon

- CLI/config/profile mismatch and fail-closed startup tests.
- Startup recovery against empty, valid, truncated, corrupt, and over-budget stores.
- A process-level test launching two independent binaries and exercising handshake, block sync, reorg, transaction relay, mining, disconnect/reconnect, and restart/replay.
- Signal-driven shutdown tests, including pending writes and storage failures.
- Resource-exhaustion tests proving aggregate memory, queue, request, validation, disk, and mining budgets are enforced.
- Crash-injection and disk-full tests around journal append, snapshot publication, and reorganization commits.

Unit tests of the library runtime are necessary but do not substitute for process-level tests.

## Implementation order and blockers

1. **Network profile first:** define and independently review genesis, network identity, proof-of-work and difficulty schedules, RandomX activation/configuration, consensus validation parameters, protocol compatibility, and storage recovery limits. Add immutable profile fixtures and mismatch tests.
2. **Storage lifecycle:** define data-directory layout, locking, startup recovery, flush semantics, and failure handling.
3. **Process shell:** add the `spnd-node` binary, argument/help output, structured startup errors, and signal handling without inventing profile defaults.
4. **Supervisor:** own listener, outbound dialing, bounded polling, dispatch, timers, mining lifecycle, and staged shutdown.
5. **Process-level qualification:** implement the multi-process and fault-injection tests listed above.

The profile is a hard dependency for opening consensus chainstate. Do not bypass that dependency to make a demo binary appear to start. Until all required tests and the independent consensus/security review pass, the project remains unsuitable for public test-network deployment.

## Resource budget accounting primitive

The library now exposes `NodeResourceBudget` in
`sleeppanda_consensus::node_resource_budget`. It tracks aggregate reservations
for peer connections, queued bytes, outstanding requests, validation units,
block-storage bytes, and mining CPU milliseconds. Reservations are checked
against operator-supplied limits, and invalid releases leave usage unchanged.

This is an accounting primitive, not yet an enforced daemon policy. The future
supervisor must reserve before admitting work, release on every retirement and
error path, derive limits from explicit operational configuration, and test
that all runtime allocation/admission paths participate. Until that integration
is complete, do not claim process-wide resource ceilings are enforced.

## Existing per-cycle bounds versus process-wide budgets

The library polling APIs already bound individual operations, but those bounds
must not be mistaken for a process-wide resource budget. In particular, the
current integration has these caller-configured ceilings:

| Resource or operation | Existing bound | Remaining process-level requirement |
| --- | --- | --- |
| Inbound accepts per cycle | At most the peer manager's currently available slots, and no more than the supplied protocol states | Configure a smaller accept-per-cycle budget when needed; add connection-rate and per-source limits |
| Outbound dials per cycle | At most the configured outbound-attempt count and available peer slots | Bound aggregate connection setup work and enforce deadlines/backoff in the supervisor |
| Socket reads per cycle | One bounded read per registered peer, using the peer runtime's configured read-buffer size | Account for all peer/session buffers and cap aggregate decoded-message work |
| Socket writes per cycle | One bounded write chunk per registered peer | Account for aggregate queued bytes across all peers, not only each peer's queue ceiling |
| Queued peer output | Each PeerConnection has its own configured byte ceiling | Enforce a process-wide sum and define backpressure/disconnect policy when it is reached |
| Block and transaction handling | Caller-supplied decoding, response, and entry limits | Combine per-message limits with aggregate validation, mempool, and outstanding-request budgets |

Let P be the maximum registered peers, R the configured read-buffer bytes per
peer, W the write chunk bytes per peer per cycle, and Q the maximum queued
output bytes per peer. The socket I/O contribution is bounded by at most
one transient R-byte read allocation at a time in the current
synchronous read path (plus peer/session decoder state), at most P * W bytes
offered to writes per cycle, and at most P * Q bytes of
queued output only if every peer is constructed with the same known Q. These
are accounting formulas, not configured safe defaults or a claim that all
process memory is covered.

Before a daemon can claim an aggregate resource ceiling, startup must validate
the actual peer queue and buffer settings against a process budget, and the
supervisor must reserve/release budget as peers and work items are admitted and
retired. Until that accounting exists, this library cycle is bounded per peer
and per operation, not globally budget-enforced. Do not infer public-testnet
readiness from the current per-peer limits.
