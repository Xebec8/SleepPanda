# Outbound peer address book

`p2p_address_book::PeerAddressBook` is a bounded, deterministic retry
scheduler for addresses learned by an application-owned discovery source. It
does not perform DNS, peer discovery, authentication, or socket operations.

Create the book with a maximum entry count, a nonzero base retry delay, and a
maximum delay no smaller than the base. Insert discovered `SocketAddr` values;
duplicate insertion is idempotent and preserves retry history. Call
`due_addresses(now, limit)` to obtain eligible addresses in stable address
order.

After a dial fails, call `record_failure`. The next attempt is delayed by
exponential backoff (base, 2x base, 4x base, ...), capped at the configured
maximum. After a dial succeeds, call `record_success` to suppress further
attempts while connected. When that peer disconnects, call
`record_disconnected` to make it eligible again after the base delay.
Unknown addresses are ignored by outcome methods and return `false`.

`NodeRuntime::connect_due_outbound_addresses` now provides the bridge to
outbound dialing: it takes a bounded due-address snapshot, asks the
application-supplied connection factory for each address, uses the configured
outbound dial budget, and records successful, failed, and already-connected
outcomes in the book. The factory must build each `PeerConnection` with the
node's trusted network identity and handshake policy. Discovery and trusted
profile loading remain application-owned; this API does not turn the library
into a daemon.
