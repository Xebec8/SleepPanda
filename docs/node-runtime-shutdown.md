# Node runtime shutdown

The application owns the process lifecycle, listener, and durable chainstate store. Once its event loop has stopped scheduling new peer work, it should call `NodeRuntime::shutdown` as the single runtime teardown entry point.

Recommended application shutdown sequence:

1. Stop accepting inbound connections and stop scheduling outbound connection attempts.
2. Stop issuing new block and transaction requests, and stop relay/mining work that can enqueue peer messages.
3. Stop the event-loop poll cadence so no new reads or dispatches race with shutdown.
4. Call `NodeRuntime::shutdown`. It revokes active mining work, cancels and reaps the node-owned external miner, and disconnects all registered peers while clearing peer-scoped request and relay state. Use `NodeShutdownReport::is_clean()` to determine whether runtime teardown reported any cleanup failure, and inspect `miner_cancel_error` and `work_invalidation_error` for details when it returns false. A cleanup error must be surfaced to the operator.
5. Close application-owned listeners and release application-owned resources.
6. Flush and close durable chainstate/storage according to the storage backend's durability contract, then release any data-directory lock.

The runtime shutdown method is idempotent with respect to already-cancelled mining work and disconnected peers. It does not attempt to drain queued peer writes: sockets are closed, so queued, not-yet-written network messages may be lost. If graceful network draining is required, the application must implement a bounded drain phase before calling `shutdown`.

The runtime does not own the durable chainstate store, listener, process signal handling, or data-directory lock. Those remain the embedding application's responsibility. A clean process exit must not be reported if required storage flushes or runtime cleanup failed.

Call `disconnect_peer` for an individual peer whenever possible instead of closing its socket through an unrelated path; this keeps request and relay caches consistent. If the transport was closed outside the runtime, the application must explicitly remove any peer-scoped request tracking it still owns.

This is a library integration guide, not a guarantee of daemon-grade shutdown or crash recovery.
