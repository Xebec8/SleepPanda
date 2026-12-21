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

## Serving block synchronization requests

Use `NodeRuntime::handle_peer_getblocks_message` to serve a peer's
GetBlocks request from the durable `BlockStore`. The method requires an
established peer, decodes the bounded request, builds a response within the
caller-supplied block and aggregate byte limits, and queues the Blocks message
on that peer's write queue. The application still drives socket flushing and
must use its configured storage and wire-size budgets.

## Transaction admission and relay

`admit_peer_transaction` accepts a transaction that has already been decoded
from a bounded wire message. It requires an established peer and delegates
validity, authorization, fee calculation, conflict checks, and chain binding
to `Mempool::admit` using the runtime's current chainstate. This method does
not relay.

`admit_peer_transaction_and_relay` combines admission with outbound relay.
It encodes the bounded transaction message before mutating the mempool, then
admits the transaction and queues it to established peers other than the
origin. Its result contains the transaction ID and a per-peer relay report.
Per-peer queue failures after admission are preserved in the relay report;
they do not disguise the successful mempool admission as a failed operation. Relay
suppression is tracked per transaction and destination peer in a bounded,
runtime-local cache: peers that accepted a queue entry are not sent the same
announcement again, while peers whose queues rejected it remain eligible for
a later retry and newly connected peers can still receive it. The event loop
must flush queued writes and decide when to retry failures. Cache state resets
when the runtime is recreated.

`handle_peer_transaction_message` is the inbound wire-message path: it checks
that the source is established, decodes the Transaction payload with caller
limits, then uses the combined admission-and-relay path. The caller remains
responsible for bounding the outer frame and enforcing peer-level rate limits.
The lower-level `relay_transaction` method remains available when a caller
needs to relay a transaction already admitted by another path; it uses the
same per-transaction, per-destination-peer suppression cache and retry behavior.
`PeerMessage::transaction` provides a bounded canonical transaction codec.
The protocol codec also defines bounded `Inventory` and `GetData`
messages. Both carry a canonical non-empty list of unique 32-byte transaction
IDs, capped at 50,000 entries; `PeerMessage::inventory` advertises IDs and
`PeerMessage::get_data` requests bodies. Their decode methods reject the
wrong message kind, duplicate IDs, malformed lengths, and excessive counts.

`NodeRuntime::advertise_mempool` queues a bounded inventory to one
established peer, using package-aware mempool selection under a byte budget
and caller-supplied entry cap. `NodeRuntime::request_missing_transactions`
decodes an Inventory message, compares its IDs with the local mempool, and
queues a bounded GetData request for IDs not already present or already
outstanding to that same peer. Its report separates requested, already-present,
and already-requested IDs and confirms whether the request was queued.
`NodeRuntime::read_and_dispatch_peer_once` provides a single nonblocking
socket-read/event-loop step: it reads the currently available peer frames and
dispatches supported messages through `handle_peer_message`. The returned
report separates successful outcomes, intact Blocks responses awaiting their
request context, and other unhandled messages paired with their errors. One
malformed or unsupported application message therefore does not prevent later
frames in the same read batch from being processed. The caller still owns
request matching and consensus admission for Blocks responses, retry or peer
penalty policy for unhandled messages, and flushing queued writes.

`NodeRuntime::handle_peer_message` is the top-level dispatch entry point for
already-decoded messages from an established peer. It routes GetBlocks to the
bounded block-store serving path and routes Transaction, Inventory, GetData,
Ping, and Pong to the application dispatcher. A Blocks response is deliberately
not auto-admitted: the caller must retain the original `BlockBatchRequest` and
supply the network-specific block-ID derivation, decoding budgets, and adjusted
time to `admit_peer_blocks`. Version/Verack remain owned by the handshake state
machine. This makes request-bound consensus admission explicit rather than
silently accepting unsolicited block data.

`NodeRuntime::handle_peer_application_message` is the consolidated dispatch
entry point for the three transaction-sync message kinds: Transaction is
decoded, admitted, and relayed; Inventory is compared with the local mempool
and answered with GetData; GetData is decoded and served from the mempool.
Its outcome enum preserves the distinct report for each path. Empty Ping
messages are answered with an empty Pong queued to the peer; empty Pong
messages are acknowledged as received. Non-empty control payloads are rejected.
Handshake and block-sync messages remain routed to their dedicated handlers. The caller still owns outer frame limits, rate limiting,
and driving queued socket writes.

`NodeRuntime::serve_get_data` handles a decoded request by queuing matching
mempool transaction bodies to the requesting peer, subject to aggregate
response-byte and per-transaction limits. Its report distinguishes queued
IDs, unknown IDs, byte-budget omissions, and IDs left unsent after a
write-queue failure.

## Pending transaction requests

The new `NodeRuntime` owns a bounded
`p2p_tx_requests::PendingTransactionRequests` ledger for outstanding
peer/transaction-ID requests. `request_missing_transactions` limits new
GetData requests to available tracker capacity and records IDs only after the
message is successfully queued. When a Transaction response is decoded and
admitted, all outstanding requests for that transaction ID are completed,
even if a different peer supplied the body. `expire_transaction_requests`
returns timed-out entries with their source peer IDs so the event loop can
choose an alternate peer or apply a backoff policy. Duplicate requests to the
same peer do not refresh their original deadline, and the tracker does not
silently evict live requests. `expire_peers` also removes requests and
relay-deduplication entries associated with peers it closes. For explicit disconnects, prefer
`NodeRuntime::disconnect_peer`: it closes the peer and clears both pending
request entries and relay-deduplication state. If the application disconnects
through `peers_mut()` instead, it must call
`remove_peer_transaction_requests` and cannot automatically clear the
private relay cache. The timeout value, retry selection, and backoff remain
application policy.

These methods provide the inventory comparison and request/response
primitives, but request scheduling, timeout/retry policy, and full peer mempool
synchronization remain the caller's responsibility. Transaction relay
suppression is only a bounded local optimization; it is not a network-wide
inventory or delivery acknowledgement protocol. The caller must also enforce
inbound message size limits and peer-level rate limits.

## Lifecycle and remaining application work

The owner drives the event loop and calls `expire_peers` to enforce handshake
and idle deadlines. For bounded socket progress, `PeerTcpRuntime::poll_io_once`
services at most the caller-selected number of peers per cycle, reading each
selected peer once and attempting one bounded write flush. Selection rotates
between cycles so a smaller per-cycle budget does not permanently favor the
same peers. The returned report separates received messages, normal nonblocking
read misses (in `read_would_block`), bytes written, and read/dispatch or
write failures. Both bounded and full peer polling classify `WouldBlock` as
an ordinary idle read rather than an error. A normal `WouldBlock` read is not reported as an error.

At the node-service layer, `NodeRuntime::poll_peers_bounded_once` uses that
rotating I/O pass, dispatches supported application messages, and admits
request-matched Blocks responses through the existing consensus path. It
preserves separate read/dispatch and write-failure reports. The application
still chooses the per-cycle peer budget and owns request retry policy. This is
a bounded polling pass, not a complete scheduler or process-wide resource
budget.

For an integrated service cycle with a peer-I/O cap, use
`NodeRuntime::poll_network_bounded_once_from_chainstate`. It preserves the
full network cycle's ordering for peer expiry, transaction-request retries,
inbound acceptance, outbound dialing, bounded peer polling, and external-miner
result polling. The `max_peers` argument caps the peer I/O phase, and
`max_inbound_accepts` independently caps how many supplied inbound protocol
states are consumed and accepted in that cycle. Outbound attempts continue to
be limited by the node configuration and available peer capacity. The inbound
iterator is consumed lazily, so states beyond the per-cycle budget remain
available to the caller when it retains an iterator. This composes bounded
operations but does not impose process-wide resource budgets or replace an
application-owned event loop.

When outbound discovery is tracked in `PeerAddressBook`, use
`NodeRuntime::poll_network_bounded_once_with_address_book_from_chainstate`
instead. It applies the same peer-I/O and inbound-accept limits while recording
expired known peers as disconnected and selecting due outbound addresses through
the address book's retry/backoff policy. The connection factory is invoked only
for due addresses within the configured outbound-attempt budget.

The runtime exposes read-only chainstate and peer access, plus mutable mempool
and peer access for the application integration layer.

A runnable node executable still needs explicit, reviewed network/genesis
parameters, a persistent configuration format, storage-path and lock
lifecycle, listener/dial orchestration, graceful shutdown, and an event loop
that dispatches all peer messages. No default consensus parameters are
invented by this library layer. The current mempool is in-memory, and this
runtime does not claim testnet or production readiness.


## Outbound block request tracking

Use `NodeRuntime::request_peer_blocks` to queue a bounded GetBlocks request and register its IDs against the peer only after the write queue accepts it. Only one outstanding block batch is tracked per peer, with a global bounded capacity. `pending_peer_block_ids` exposes the remaining IDs. After a valid response is admitted, returned IDs are removed; omitted IDs remain available for a follow-up request. `expire_block_requests` returns timed-out batches for caller-managed retry, while peer disconnect cleanup removes that peer's request. The event loop remains responsible for retry selection and matching a Blocks frame to its original request context.
