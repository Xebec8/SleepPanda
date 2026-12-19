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


`NodeConfig::from_config_and_args` loads the config text first, then applies CLI options as overrides, and validates the final combined settings. The supplied argument iterator contains operational options only (not the executable or config-file path); `--listen`, `--max-peers`, `--poll-ms`, and `--max-outbound` override matching file keys.

The default is loopback-only to avoid exposing an experimental protocol on
public interfaces unintentionally. This is configuration parsing and
validation only: there is not yet a daemon or wiring from these values into
`NodeRuntime`.

Consensus-critical settings (network ID, genesis, proof-of-work schedule,
validation limits, and storage recovery policy) must come from a trusted frozen
network profile and are intentionally excluded.
