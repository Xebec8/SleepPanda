# Mainnet/testnet proof-of-work calibration protocol

**Status: procedure defined; no hardware benchmark has been run and no numeric target is approved.** This document makes the owner-approved 60-second RandomX target policy reproducible without inventing a hashrate or promoting a development machine into a network standard.

## 1. Required reference-machine record

Before measuring, select and explicitly approve a named reference machine for each network. Record all of the following:

- manufacturer/model and CPU SKU; physical cores, logical threads, memory capacity, memory channels, and memory speed;
- operating system and exact version; kernel where applicable;
- compiler, linker, CMake, Rust toolchain, and native build configuration;
- CPU feature flags available to RandomX and the exact runtime flags selected by the implementation;
- power/performance profile, cooling configuration, and whether the machine is bare metal or virtualized;
- RandomX source commit `aaafe71322df6602c21a5c72937ac284724ae561`, repository commit, and build artifact identity.

Do not use a cloud VM or shared host unless its CPU allocation, contention, and throttling characteristics are documented and controlled. Mainnet and testnet may select different reference machines, but each choice must be explicit and owner-approved.

## 2. Measurement procedure

1. Build the pinned RandomX v2.0.1 implementation using the documented supported toolchain. Record the exact build and runtime flags; do not change flags between repetitions.
2. Measure the light-mode validation path separately from full-memory mining. The initial target calibration must state which mode defines the reference hashrate. If the network intends full-memory mining, use full-memory throughput as the calibration basis and publish light/full output-equivalence evidence separately.
3. Use the exact 116-byte canonical header input size and a fixed 32-byte benchmark key. The key and header contents are benchmark inputs only, not network consensus constants. Vary only the nonce field between hashes, in a deterministic sequence.
4. Initialize RandomX and complete warm-up before timing. Exclude initialization and dataset construction from steady-state hash throughput; report those startup costs separately.
5. Run at least five independent timed samples, each long enough to avoid timer granularity effects (minimum 60 seconds after warm-up). Record hashes completed and monotonic elapsed time for each sample. Report every sample, median hashes/second, minimum, maximum, and sample spread. Repeat the full measurement after a clean process restart.
6. Monitor and report thermal throttling, frequency changes, memory pressure, allocation failures, and competing workload. Discard and rerun a sample only with the reason documented; never silently remove outliers.
7. Publish the raw sample counts, elapsed times, environment record, exact command/configuration, and benchmark source revision. An independent reviewer must be able to reproduce the result on the named hardware.

The calibration has not passed until the benchmark report is committed and the selected reference machine and mode are approved.

## 3. Converting hashrate to a target

Let:

- (H) be the approved reference hashrate in hashes per second;
- (S = 60) seconds be the approved target expected interval;
- (T) be the unsigned 256-bit target interpreted as a big-endian integer.

Under the v1 uniform 256-bit digest model, the expected number of hashes to find a digest less than or equal to (T) is (2^{256}/(T+1)). Therefore:

`expected_seconds = 2^256 / (H * (T + 1))`

Choose the largest integer target satisfying the 60-second calibration bound:

`T = min(2^256 - 1, floor(2^256 / (60 * H)) - 1)`

The implementation must use exact integer/rational arithmetic, not floating-point arithmetic, when deriving the 32-byte target. Reject zero or any invalid result rather than silently substituting a value. Record the input hashrate as the approved measured integer/rational value and retain the calculation's exact intermediate representation so independent reviewers can reproduce all 32 target bytes.

This is an expected-time calibration for the selected reference machine, not a promise that each block arrives within 60 seconds and not an estimate of total network hashrate. The target must not be adjusted from live observations without a separately approved consensus rule.

## 4. Required approval and output

Produce one signed-off calibration report per network containing:

- network name and profile version;
- approved reference machine and benchmark mode;
- pinned source/build/runtime configuration;
- raw measurements and summarized hashrate;
- exact integer target derivation and 32-byte big-endian target;
- explicit confirmation that target equals that network's genesis target and initial PoW limit;
- independent reproduction and review result.

Mainnet and testnet must each have their own approved numeric target/PoW limit. Do not copy a value from a test fixture, another network, a published RandomX benchmark on different hardware, or an unverified local run. The all-ones target remains regtest-only.

## 5. Current status

No benchmark has been executed as part of this repository work. No reference hardware has been selected or approved. Mainnet and testnet target and PoW-limit manifest fields must remain null until the measurement, review, and owner approval are complete.
