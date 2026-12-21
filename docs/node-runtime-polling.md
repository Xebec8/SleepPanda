# Node runtime polling

`NodeRuntime::poll_peers_once` is the bounded, nonblocking peer-I/O pass for an application-owned event loop.

Each call:

1. Snapshots the currently registered peer IDs.
2. Attempts one read per peer and dispatches decoded application messages.
3. Admits Blocks responses only against the tracked request IDs, using the supplied network-specific block-ID function and adjusted time.
4. Attempts one bounded output flush for every registered peer after reads, so responses and relay messages queued during dispatch can begin writing in the same pass.
5. Returns per-peer read/dispatch failures and flush outcomes rather than aborting the whole pass for one peer.

The application still owns listener binding, outbound peer selection, timer and retry scheduling, and process shutdown policy. `NodeRuntime::shutdown_peers` closes all registered peer transports and clears peer-scoped transaction/block request and relay cache state; durable chainstate remains owned by its storage layer. The runtime exposes `accept_peer_once` and `connect_peer` as wrappers for registering inbound/outbound sockets; the application supplies each peer's `PeerConnection` with the chosen network ID, nonce, handshake settings, and framing limits. In particular, a production configuration must supply frozen network parameters, trusted genesis and block-ID derivation, storage paths, and appropriate protocol/consensus limits. The poll method does not itself establish a runnable daemon or make the protocol production-ready.

A caller should invoke the pass on its event-loop cadence, inspect `PeerPollReport`, and use the existing peer/request expiry APIs to enforce configured timeouts. A read-side `WouldBlock` is surfaced in `read_failures` as a retryable transport condition; output `WouldBlock` appears in `flush.failed_peers` and does not prevent other peers from being flushed.

`NodeRuntime::poll_network_once_from_chainstate` composes a complete bounded service pass: it expires stale peers, retries expired transaction requests, accepts a bounded inbound batch, dials a bounded outbound candidate batch using `NodeConfig::max_outbound_attempts`, polls established peers, and nonblockingly polls an owned external miner. The caller still supplies outbound candidates and their preconfigured `PeerConnection` states, the connect timeout, and the block-ID function. Its report keeps inbound accepts, outbound dials, peer I/O, retries, expiry, and miner outcomes separate so one peer or worker failure does not erase the rest of the pass.

When the application owns a `PeerAddressBook`, `poll_network_once_with_address_book_from_chainstate` composes this cycle with due-address dialing and address-book-aware peer expiry. The caller supplies a connection factory so network identity and handshake policy remain application-selected. Explicit operator disconnects should use `disconnect_peer_with_address_book`. The book remains application-owned, and address discovery is not provided by the runtime. `PeerAddressBook::to_persisted_string` and `from_persisted_str` provide a versioned, canonical address-only snapshot for an application-owned persistence layer. Restoring a snapshot enforces the configured capacity and retry policy, and deliberately resets connection and retry history so no stale monotonic-clock timestamps are reused. The caller owns file permissions, atomic replacement, and durable-write policy.
