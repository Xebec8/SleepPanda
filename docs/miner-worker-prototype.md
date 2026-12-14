# One-shot node-to-miner worker

The `spnd-miner-worker` binary connects the existing bounded work-message
codec to the RandomX nonce scanner. It is a local process integration
prototype, not a network service.

## Build

```sh
cargo build --release --bin spnd-miner-worker
```

## Operation

The worker reads one version-1 `SPNW` work frame from standard input. It
initializes RandomX in light mode by default, scans no more than the attempt
budget in that frame, and writes one version-1 candidate frame to standard
output if it finds a valid nonce.

Use `--fast` to initialize full-memory RandomX mode; this requires roughly
2.1 GiB of RAM. Diagnostics are written to standard error so standard output
remains a binary protocol stream.

The input is capped at the protocol's maximum frame size. The process handles
one job per invocation; a supervisor can restart it for replacement work.

## Trust and limitations

This worker treats the frame as untrusted input. It does not authenticate the
sender, construct templates, establish the correctness of the supplied key or
target, or submit a block. A receiving node must match the job ID to its active
work snapshot, recompute proof of work, and run full block/consensus validation.
Do not expose the codec or this worker as a public mining endpoint.
