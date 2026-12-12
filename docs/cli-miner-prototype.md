# Experimental command-line nonce scanner

The spnd-mine binary is an offline prototype around the existing RandomX and
bounded nonce-scanning modules.

It accepts a caller-supplied canonical 116-byte header, RandomX key, network
proof-of-work limit, and maximum attempt count. On success it prints the
successful nonce, digest, and updated serialized header.

## Build

```sh
cargo build --release --bin spnd-mine
```

## Usage

```sh
cargo run --release --bin spnd-mine -- \
  --key-hex <randomx-key-hex> \
  --header-hex <116-byte-header-hex> \
  --pow-limit-hex <32-byte-big-endian-limit-hex> \
  --attempts 100000
```

Add --fast to initialize RandomX full-memory mode; this requires roughly
2.1 GiB of RAM for its dataset. Without that flag the binary uses light mode.

## Important limitations

This is deliberately not presented as a network-ready miner. It does not
connect to a SleepPanda node, select the RandomX key or expected target from
validated chain history, create coinbase transactions, assemble block
templates, validate complete blocks, or submit solutions. The supplied key,
header, and proof-of-work limit are caller inputs and are not trusted
consensus configuration. Do not use this binary to mine or claim rewards on
a public network.

The next integration milestone is a versioned node-to-miner work interface
that supplies validated templates and accepts candidate blocks for full node
validation.
