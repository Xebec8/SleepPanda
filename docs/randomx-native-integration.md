# Native RandomX integration (prototype)

SleepPanda now has a native bridge to the upstream RandomX C API.

## Pinned upstream source

The CMake build fetches RandomX at the immutable commit:

`tevador/RandomX@aaafe71322df6602c21a5c72937ac284724ae561` (v2.0.1).

This is a source pin, not a Git submodule. A build therefore needs Git and network access to GitHub the first time CMake configures the native dependency.

## Current behavior

- The bridge explicitly enables `RANDOMX_FLAG_V2`.
- It creates a light-mode VM (no full dataset), suitable as a prototype validation path.
- It reuses the cache and VM across hashes and reinitializes the cache when the selected chain key changes.
- Rust serializes access to each VM with a mutex; do not share a native VM concurrently outside this wrapper.
- The Rust `PowEngine` implementation hashes the canonical byte input supplied by the caller. The caller remains responsible for selecting the key from validated ancestor-chain state and validating the expected target.

## Tests

The Rust unit test `matches_upstream_randomx_v2_known_answer` checks the upstream v2 vector for key `test key 000` and input `This is a test`.

The vector is taken from the upstream RandomX test suite. The project CI must pass the native build, this known-answer test, all existing Rust tests, and `cargo fmt --check` before this integration is considered verified.

## Not production-ready

This integration is an engineering prototype, not a consensus approval. Before mainnet use, SleepPanda still needs:

1. Independent known-answer vectors covering the exact 116-byte SleepPanda header and key schedule.
2. Cross-platform validation on x86-64, ARM64, and other supported architectures, including JIT and interpreter paths.
3. A decision on the supported CPU flags and deterministic behavior across all node implementations.
4. Resource limits, cache lifecycle and reorganization tests, and denial-of-service review.
5. Separate benchmarking and implementation of fast-mode mining. This bridge is light-mode only.
6. A finalized consensus specification and independent review.

Do not launch a network or mine valuable assets based on this prototype.
