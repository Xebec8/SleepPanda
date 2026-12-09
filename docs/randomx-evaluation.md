# RandomX evaluation for SleepPanda

**Status:** Recommendation for testnet prototyping only. RandomX is not yet activated, and this document does not establish mainnet consensus. The exact upstream release/commit and final configuration must be pinned before implementation.

## Recommendation

Advance RandomX as SleepPanda's preferred proof-of-work candidate for a prototype. Do not write a custom RandomX implementation. Integrate the upstream reference implementation through a narrow, audited interface, and require independent known-answer vectors before consensus activation.

This recommendation is based on the project's goal of making mining practical on general-purpose CPUs. It is not a claim that RandomX eliminates specialized hardware, guarantees fair distribution, or makes mining profitable.

## Practical hardware trade-off

The upstream project documents two interoperable modes:

- Fast mode: approximately 2,080 MiB shared memory; intended for mining.
- Light mode: approximately 256 MiB shared memory; significantly slower and suitable for lower-memory verification.

Both modes are expected to produce identical outputs for identical inputs and keys. This is useful for allowing nodes to verify blocks without allocating the full mining dataset, but it means the minimum-memory verifier is not necessarily a competitive miner.

SleepPanda should therefore describe RandomX as CPU-oriented, not as requiring only a small amount of RAM. Wallets and nodes should not need to mine in order to validate the chain.

## Proposed key schedule

RandomX requires a key K (0–60 bytes) and an input H. Its upstream guidance recommends deriving K from a blockchain key block, changing the key every 2,048 blocks, and delaying the change by 64 blocks so miners cannot select the key block.

Proposed SleepPanda schedule, using zero-based candidate block height h:

- For h < 64, use the genesis block as the key block.
- For h >= 64, calculate key-block height as floor((h - 64) / 2048) * 2048.
- K is the 32-byte block identifier of that ancestor key block.
- H is the exact canonical serialized SleepPanda block header, including the candidate nonce.
- The RandomX result is the 32-byte proof-of-work digest.

Examples:
- Candidate heights 0 through 2,111 use the genesis block as key block.
- Candidate heights 2,112 through 4,159 use the block at height 2,048.
- Candidate height 4,160 begins using the block at height 4,096.

The first change therefore occurs at height 2,112, not 2,048. The key block is always an ancestor known before the candidate block is mined. Nodes must derive the key from the candidate's parent chain, never from a miner-supplied field.

This schedule must be implemented with checked height arithmetic and tested around every boundary, including reorganizations. Genesis handling and the exact block-identifier bytes must be frozen in test vectors.

## Configuration policy

The upstream implementation exposes many configurable parameters and warns that custom configurations require thorough testing. SleepPanda should not casually change memory sizes, instruction frequencies, program counts, or other algorithm internals.

For the first prototype:
- Start from the upstream documented default configuration.
- Evaluate a project-specific Argon2 salt as a separate, explicit consensus parameter. A candidate string is `SleepPandaPoW`; it is not final until confirmed against the exact upstream release and tested in all implementations.
- Do not silently mix RandomX versions or configurations. Every node must use one pinned version and one exact parameter set.
- Record the upstream source commit, release, build options, and configuration fingerprint in the repository before testnet genesis is generated.

A custom salt/configuration may help distinguish SleepPanda's proof of work from another chain's, but it is not a substitute for correct key rotation or network security.

## Header compatibility

The proposed SleepPanda header is 116 bytes. RandomX accepts an input H of arbitrary length, so this header length is compatible at the algorithm-interface level. The exact byte serialization still needs its own test vectors.

The block digest should be interpreted as an unsigned 256-bit big-endian integer and accepted only when digest <= the consensus-required target. All nodes must independently derive the expected target from the parent chain and reject miner-selected targets.

## Integration design

Keep the C/C++ RandomX implementation behind a small Rust boundary with operations equivalent to:
- create or retrieve a VM/cache for a validated key;
- calculate a hash for an exact byte slice;
- release resources safely.

The Rust consensus layer must validate the key-block ancestor, header bytes, target, and digest comparison. Do not trust a miner process or remote mining pool to report a valid hash without node-side verification.

The node should support light-mode verification. Mining software can use fast mode and should clearly report memory requirements. Cache/dataset initialization must be reused across hashes for the same key and rebuilt only when the key changes.

## Risks and safeguards

- **Memory pressure:** fast mode needs roughly 2 GiB; cap concurrent dataset initialization and handle allocation failures safely.
- **Cross-platform determinism:** use the upstream implementation and test known-answer vectors on Windows, Linux, and macOS and across supported CPU architectures.
- **JIT security:** review executable-memory handling and build options; do not assume all platforms support the same optimizations.
- **Dependency risk:** pin and audit the exact source revision; avoid fetching unpinned code during builds.
- **Key manipulation:** derive the key only from the correct ancestor of the candidate parent chain.
- **Reorganizations:** invalidate cached keys when the active ancestor chain changes.
- **Consensus splits:** publish test vectors for key selection, header serialization, and final digest before any public testnet.
- **Denial of service:** bound memory use and concurrent cache construction for untrusted peer input.

## Required prototype tests

1. Upstream RandomX known-answer tests pass unchanged.
2. SleepPanda header serialization produces identical bytes on all supported platforms.
3. Same key and header produce identical digest in fast and light modes.
4. Key selection is correct at heights 0, 63, 64, 2,047, 2,048, 2,111, 2,112, and subsequent epoch boundaries.
5. A reorganization that changes the key-block ancestor changes the selected key correctly.
6. Digest/target comparisons pass for values below, equal to, and above target.
7. Malformed headers and invalid targets are rejected before expensive hashing where possible.
8. Node validation works in light mode; miner benchmarks report memory and throughput honestly.

## Sources

- RandomX reference implementation and README: https://github.com/tevador/RandomX
- Algorithm specification: https://github.com/tevador/RandomX/blob/master/doc/specs.md
- Configuration guidance: https://github.com/tevador/RandomX/blob/master/doc/configuration.md

## Decision gate

RandomX is recommended for the next prototype, not yet approved for mainnet. Before activation, pin an immutable upstream revision, freeze the exact configuration and key schedule, implement the Rust boundary, run cross-platform vectors, and obtain independent consensus/security review.


## Rust binding dependency review

The `tari-project/randomx-rs` project is a possible Rust integration route, but it should not be added blindly:

- The published `randomx-rs` crate has a CMake build dependency and uses a Git submodule for the underlying C++ implementation.
- The repository's current RandomX submodule points to commit `12f2c2f`, which the upstream RandomX release page identifies as v1.2.3.
- The upstream release page also lists RandomX v2.0.1 and documents an architecture-specific correctness fix for ARM/RISC-V in that release line.
- A Rust crate version does not by itself identify the exact RandomX algorithm revision. The crate version, submodule commit, build flags, and supported CPU targets must all be recorded.

This does not establish that the v1.2.3 submodule is incorrect; it establishes that SleepPanda must explicitly choose and test one upstream algorithm line. Do not silently substitute v2 for v1 or vice versa: an algorithm-version change would be a consensus change.

Before adding the wrapper to Cargo.toml, build it in CI with its submodule initialized, inspect its API and safety boundary, run upstream known-answer tests, and confirm identical results on x86-64 and ARM64. If the wrapper cannot support the selected upstream revision cleanly, prefer a small audited C ABI boundary around the official implementation rather than carrying an unreviewed fork.


## Current upstream version candidate

As of this evaluation, the upstream release list includes RandomX v2.0.1 (commit `aaafe71`) and RandomX v1.2.3 (commit `12f2c2f`). The v2.0.1 release notes identify it as a recommended update and describe fixes for invalid hashes on ARM/RISC-V in earlier releases.

RandomX v2 is an algorithm revision, not merely a maintenance rebuild of v1. A SleepPanda chain must choose exactly one algorithm version before genesis; nodes must never opportunistically select a version based on their CPU or local library. The current engineering candidate for evaluation is v2.0.1, but it is not yet approved for consensus activation.

The `randomx-rs` 1.6.0 crate currently documents a vendored RandomX submodule at v1.2.3's commit `12f2c2f`. Therefore, adding that crate as-is would not implement the v2.0.1 candidate. Before integration, either update and audit the binding to use the exact v2.0.1 upstream commit, or create a narrowly scoped Rust/C ABI wrapper around that pinned upstream source. Do not point Cargo at an unpinned branch.

References:
- Upstream release notes: https://github.com/tevador/RandomX/releases
- Rust binding repository: https://github.com/tari-project/randomx-rs
- Published Rust binding source: https://docs.rs/crate/randomx-rs/1.6.0/source/Cargo.toml.orig
