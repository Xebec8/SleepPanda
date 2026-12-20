# Node runtime shutdown

The library exposes `NodeRuntime::shutdown_peers` as the transport-level shutdown primitive. It is intended to be called by the process owner after the event loop has stopped scheduling new peer work.

Recommended shutdown sequence for an application embedding the runtime:

1. Stop accepting inbound connections and stop scheduling outbound connection attempts.
2. Stop issuing new block and transaction requests, and stop relay/mining work that can enqueue peer messages.
3. Stop the event-loop poll cadence so no new reads or dispatches race with shutdown.
4. Call `NodeRuntime::cancel_external_miner` and handle any reported process-cleanup error. This kills and reaps the node-owned external miner worker, if one is active.
5. Call `NodeRuntime::shutdown_peers`. The method returns the peer IDs that were registered and disconnects each transport. It also clears each peer's pending transaction requests, block requests, and relay-deduplication entries.
6. Close application-owned listeners and release application-owned resources.
7. Let the application close its storage handles according to the storage backend's durability contract.

The peer shutdown method does not attempt to drain queued peer writes: the transport sockets are closed, so queued, not-yet-written network messages may be lost. `NodeRuntime` owns and drops its external miner supervisor, which attempts cancellation on drop; applications should call `cancel_external_miner` explicitly during orderly shutdown so cleanup errors can be handled. The runtime does not own the durable chainstate store, listener, or process signal handling. Those remain the embedding application's responsibility.

Call `disconnect_peer` for an individual peer whenever possible instead of closing its socket through an unrelated path; this keeps request and relay caches consistent. If the transport was closed outside the runtime, the application must explicitly remove any peer-scoped request tracking it still owns.

This is a library integration guide, not a guarantee of daemon-grade shutdown or crash recovery.
