# Transaction relay and peer mempool synchronization

`NodeRuntime` contains the transaction relay and inventory synchronization
paths. It does not run its own event loop: the process that owns the runtime
must read peer messages, dispatch them, flush queued writes, and schedule
request expiry.

## Inbound transaction path

For an established peer, pass a decoded `PeerMessage` to
`NodeRuntime::handle_peer_application_message` with the network's
`TransactionEncodingLimits`, outbound transaction byte cap, inventory
request-entry cap, and response byte cap. The transaction branch decodes the
transaction, admits it through the chainstate-backed mempool, and relays it to
other established peers. The sender is excluded, and the relay cache avoids
re-announcing the same transaction to a peer while its cache entry remains.

Admission happens before relay. A transaction that fails decoding or mempool
admission is not relayed. The combined admission-and-relay method also encodes
the outbound message before admission so an oversized transaction is rejected
before it changes the mempool.

## Inventory and GetData path

When a peer advertises transaction inventory, the runtime compares the IDs
with the local mempool and its bounded pending-request tracker. It queues
GetData only for missing IDs, subject to the caller's request-entry limit and
the tracker's remaining capacity.

When a peer requests transaction data, the runtime serves transactions found
in the mempool and accounts for the caller-supplied response byte budget.
Unknown IDs and entries that exceed the remaining budget are reported rather
than sent. The peer transport's bounded write queue can still reject a
response; callers should inspect the returned report.

A received transaction completes its matching pending request. Call
`expire_transaction_requests` on the application's timer cadence to obtain
expired requests for retry or policy handling. Disconnect peers through
`NodeRuntime::disconnect_peer` so peer-scoped pending requests and relay
deduplication state are also cleared.

## Operational responsibilities

- Dispatch only application messages from established peers.
- Enforce inbound frame/message limits and peer-level rate limits before
  dispatch; the runtime methods do not implement a peer rate limiter.
- Choose conservative transaction, inventory, and response byte/entry limits
  from the active network policy.
- Call `poll_peers_once` to drive nonblocking reads and bounded write flushes.
- Schedule pending-request expiry and retry policy in the owning event loop.
- Treat queue failures as retryable only according to the caller's policy;
  successful queueing is not confirmation that a remote peer received data.

These APIs provide transaction relay and mempool synchronization primitives,
not a complete daemon or a production network policy.
