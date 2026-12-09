# Native RandomX integration (prototype)

SleepPanda now has a native bridge to the upstream RandomX C API.

## Pinned upstream source

The CMake build fetches RandomX at the immutable commit:

`tevador/RandomX@aaafe71322df6602c21a5c72937ac284724ae561` (v2.0.1).

This is a source pin, not a Git submodule. A build therefore needs Git and network access to GitHub the first time CMake configures the native dependency.

## Current behavior

- The bridge explicitly enables `RANDOMX_FLAG_V2`.
- It creates a light-mode VM (no full dataset), suitable as a prototype validation path.
- `RandomXEngine::new_fast` explicitly allocates and initializes the full RandomX dataset (about 2.1 GiB) for miner-side hashing. It fails rather than silently falling back to light mode if allocation or VM creation fails.
- The fast-mode dataset is rebuilt when the key changes. This is correct but expensive; production miners should benchmark and schedule key-epoch transitions carefully.
- It reuses the cache and VM across hashes and reinitializes the cache when the selected chain key changes.
- Rust serializes access to each VM with a mutex; do not share a native VM concurrently outside this wrapper.
- The Rust `PowEngine` implementation hashes the canonical byte input supplied by the caller. The caller remains responsible for selecting the key from validated ancestor-chain state and validating the expected target.

## Bounded nonce scanning

The Rust module `miner` exposes `mine_nonce_range`, which scans a bounded sequence of nonces using any `PowEngine`. It returns the first valid header and digest, or `None` when the batch is exhausted. The bound lets a coordinator refresh work between batches. The cancellation-aware `mine_nonce_range_cancellable` variant checks an atomic cancellation flag between hashes and distinguishes a found header, an exhausted batch, and a cancelled batch; it cannot interrupt a RandomX hash already in progress. It is not yet a complete node-connected miner: template construction, coinbase/extra-nonce handling, chain updates, worker orchestration, and block submission remain future work.

## Tests

The Rust unit test `matches_upstream_randomx_v2_known_answers_and_rekeys` checks upstream v2 known-answer vectors. The ignored test `fast_and_light_modes_produce_identical_hashes` compares both memory modes and must be run manually on a machine with sufficient RAM (`cargo test fast_and_light_modes_produce_identical_hashes -- --ignored`).

The vector is taken from the upstream RandomX test suite. The project CI must pass the native build, this known-answer test, all existing Rust tests, and `cargo fmt --check` before this integration is considered verified.

## Not production-ready

This integration is an engineering prototype, not a consensus approval. Before mainnet use, SleepPanda still needs:

1. Independent known-answer vectors covering the exact 116-byte SleepPanda header and key schedule.
2. Cross-platform validation on x86-64, ARM64, and other supported architectures, including JIT and interpreter paths.
3. A decision on the supported CPU flags and deterministic behavior across all node implementations.
4. Resource limits, cache lifecycle and reorganization tests, and denial-of-service review.
5. Benchmark full-dataset initialization and key changes; add bounded parallel dataset initialization and a miner loop with clean shutdown. The current fast-mode path is a correctness prototype, not an optimized miner.
6. A finalized consensus specification and independent review.

Do not launch a network or mine valuable assets based on this prototype.
