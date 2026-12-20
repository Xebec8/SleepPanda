# Mining through NodeRuntime

`NodeRuntime` can assemble consensus-derived work from its active chainstate and mempool, run bounded local nonce scans, and submit a candidate for full validation. This is an in-process API; it is not a standalone miner process, mining network protocol, wallet, or daemon.

## Lifecycle

1. Construct the runtime with a configured PoW engine, recovered `NodeChainstate`, chain-bound `Mempool`, and `PeerTcpRuntime`. The caller remains responsible for trusted network parameters, storage, peer setup, and event-loop policy.
2. Call `publish_mining_work` with a payout script and explicit transaction-byte, timestamp, adjusted-time, job-ID, and attempt-budget inputs. The runtime selects eligible mempool transactions, uses their validated fees to build the coinbase, derives the header/template from the active tip, publishes it to the candidate registry, and starts a cancellable `MiningJob`. The returned `MiningWork` can be distributed by caller-owned code; the returned job is for local scanning.
3. Call `MiningJob::scan_batch` with the configured `PowEngine` and a bounded hash count. Handle all outcomes: `Found` carries the solved header and digest, `Exhausted` means the range had no solution, and `Cancelled` means the job was superseded or stopped. Keep scan batches bounded so the application can respond to shutdown and new work.
4. For a found header, construct a `CandidateBlock` using the original work's `job_id`, the solved header, and the returned digest. Submit it with `accept_mined_candidate`. The runtime uses the exact transaction body retained at publication; it does not accept a miner-supplied replacement body. Registry checks and full chainstate consensus/PoW validation are repeated before durable admission. On success the mempool is reconciled and the local job is cancelled.
5. For an external worker, call `publish_mining_work_frame`, pass the returned frame to `start_external_miner`, and poll with `poll_external_miner`. Worker candidates are decoded and sent through the same full node-side validation path; worker output is never trusted directly. Call `cancel_external_miner` for operator cancellation or orderly shutdown.
6. If a peer block changes the active tip through `admit_peer_blocks`, the runtime invalidates the old work and cancels active local and external mining. A candidate based on stale work is rejected by the registry/chainstate validation path.

## Important boundaries and current limitations

- The payout script is supplied by trusted wallet/node policy; this API does not manage keys or create addresses.
- The caller supplies timestamps, adjusted time, job IDs, and resource budgets. It must apply the network's timestamp and scheduling policy.
- The runtime does not spawn worker threads for local `scan_batch` work. It can supervise one external `spnd-miner-worker` process at a time; the caller still drives its nonblocking poll lifecycle.
- A `MiningJob` is an immutable work snapshot with a shared, synchronized nonce cursor. Successive `scan_batch` calls (including calls through cloned job handles) advance through disjoint nonce ranges; concurrent calls serialize on that cursor. The cursor advances after each successfully hashed nonce, and nonce-space exhaustion is reported. When a batch returns `Exhausted`, the caller may schedule another bounded batch; once the nonce space is exhausted, it must publish fresh work with an updated template.
- The runtime retains one active transaction body in memory. Work is not persisted across restart, and there is no remote-miner authentication or transport integration here.
- The current peer-block admission path invalidates work when it observes an active-tip change. Applications that mutate chainstate outside that runtime boundary must also ensure their mining work is invalidated.
- This integration does not by itself make the repository a runnable node or establish test-network readiness.

The mining protocol types in `work_protocol` only serialize work and candidate messages. Serialization is not authentication or consensus validation. Treat remote work/candidate messages as untrusted and pass candidates through `accept_mined_candidate`.
