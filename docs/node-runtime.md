# Node runtime integration boundary

`NodeRuntime<E>` joins the existing TCP peer runtime, proof-of-work engine,
recovered chainstate, and in-memory mempool. It is an in-process service
container; it is not yet a standalone daemon.

## Ownership and block synchronization

Construct the runtime only after the application has selected trusted network
parameters, opened and recovered durable chainstate, initialized the matching
proof-of-work engine, and created a bounded mempool and peer TCP runtime.
`NodeRuntime::new` deliberately accepts these dependencies instead of
silently selecting genesis data, consensus parameters, or storage locations.

For a block response, the caller supplies the original `BlockBatchRequest`,
the decoded peer message, byte and decoding limits, adjusted time, and the
network-specific block-ID derivation. `admit_peer_blocks` requires an
established peer, delegates response/request validation and bounded decoding
to the peer runtime, then invokes
`admit_decoded_batch_with_mempool`. Blocks are committed in order and the
mempool is reconciled after each successful active-chain change. A later
failure does not undo earlier durable block commits.

## Transaction admission boundary

`admit_peer_transaction` accepts a transaction that has already been decoded
from a bounded wire message. It requires an established peer and delegates
validity, authorization, fee calculation, conflict checks, and chain binding
to `Mempool::admit` using the runtime's current chainstate.

The caller remains responsible for wire decoding, message-size enforcement,
and peer-level rate limiting. `PeerMessage::transaction` provides a bounded
canonical transaction announcement codec. `relay_transaction` queues that
announcement to every established peer except the origin, and returns the
peers whose bounded write queues accepted it separately from peers that
reported backpressure or another send error. The event loop must flush queued
writes and decide when to retry failures. This is direct transaction relay,
not inventory-based gossip: duplicate suppression, announcement deduplication,
and peer mempool synchronization remain separate work.

## Lifecycle and remaining application work

The owner drives the event loop and calls `expire_peers` to enforce handshake
and idle deadlines. The runtime exposes read-only chainstate and peer access,
plus mutable mempool and peer access for the application integration layer.

A runnable node executable still needs explicit, reviewed network/genesis
parameters, a persistent configuration format, storage-path and lock
lifecycle, listener/dial orchestration, graceful shutdown, and an event loop
that dispatches all peer messages. No default consensus parameters are
invented by this library layer. The current mempool is in-memory, and this
runtime does not claim testnet or production readiness.
