# Node operational configuration

The library exposes `NodeConfig` in `sleeppanda_consensus::node_config` as a
validated starting point for the process-level settings needed by a future
daemon.

Current fields:

- `listen_addr`: inbound TCP bind address (default `127.0.0.1:18444`, loopback).
- `max_peers`: maximum registered peers (default 32).
- `poll_interval`: caller-owned polling cadence (default 10 ms).
- `max_outbound_attempts`: concurrent outbound attempts bound (default 8).

Call `NodeConfig::validate` before starting listener or peer scheduling work.
Validation rejects zero limits and outbound attempts greater than the peer
limit. The default is loopback-only to avoid exposing an experimental protocol
on public interfaces unintentionally.

This is configuration data and validation only: there is not yet a daemon,
command-line parser, configuration-file loader, or wiring from these values
into `NodeRuntime`. Consensus-critical settings (network ID, genesis,
proof-of-work schedule, validation limits, and storage recovery policy) must
come from a trusted frozen network profile and are intentionally excluded.
