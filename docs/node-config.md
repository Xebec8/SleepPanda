# Node operational configuration

The library exposes `NodeConfig` in `sleeppanda_consensus::node_config` as a
validated starting point for process-level settings.

Current fields and defaults:

- `listen_addr`: inbound TCP bind address (default `127.0.0.1:18444`, loopback).
- `max_peers`: maximum registered peers (default 32).
- `poll_interval`: caller-owned polling cadence (default 10 ms).
- `max_outbound_attempts`: concurrent outbound attempts bound (default 8).

`NodeConfig::from_args` accepts `--listen`, `--max-peers`, `--poll-ms`,
and `--max-outbound`. `-h` and `--help` return `HelpRequested`; this
library API does not print help or exit a process.

`NodeConfig::from_config_str` parses a simple configuration format using
`key=value` lines. Blank lines and lines whose first non-whitespace
character is `#` are ignored. Supported keys are `listen`, `max_peers`,
`poll_ms`, and `max_outbound`. Unknown keys, malformed lines, invalid
values, and invalid combinations return typed errors. Both parsing paths
validate the resulting configuration.


`NodeConfig::from_config_and_args` loads config text first, then applies operational CLI options as overrides and validates the combined settings. `NodeConfig::from_config_path_and_args` provides the same behavior while reading UTF-8 config from disk; file-read failures are returned as `ConfigFileReadError`.

`NodeConfig::from_process_args` is the process-facing parser. It accepts one `--config PATH` option anywhere among the arguments and routes remaining flags through the operational parser. Repeating `--config` is rejected with `DuplicateConfigPath`. If `--config` is omitted, settings start from defaults. For example:

```rust
let config = NodeConfig::from_process_args([
    "--config", "node.conf",
    "--listen", "127.0.0.1:19000",
    "--max-peers", "12",
])?;
```

Config keys are overridden by corresponding CLI flags. Supported operational flags are `--listen`, `--max-peers`, `--poll-ms`, and `--max-outbound`.

`NodeConfig::bind_listener` binds a standard TCP listener and sets it to
nonblocking mode. For direct integration with the peer runtime,
`NodeConfig::bind_peer_listener` creates the nonblocking
`PeerTcpListener` accepted by `NodeRuntime::poll_network_once_from_chainstate`
and its address-book-aware variant. The caller owns either listener, constructs
peer protocol state from an explicitly selected network profile, and drives the
poll cadence. Peer limits, outbound discovery, connection policy, and process
shutdown scheduling remain application-owned. This is not yet a complete daemon.

Consensus-critical settings (network ID, genesis, proof-of-work schedule,
validation limits, and storage recovery policy) must come from a trusted frozen
network profile and are intentionally excluded.
