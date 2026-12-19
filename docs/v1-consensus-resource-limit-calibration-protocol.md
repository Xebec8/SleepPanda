# V1 consensus resource-limit calibration protocol

**Status: procedure proposal; no numeric consensus limits selected and no benchmark claimed.**

This protocol turns the eight required v1 consensus limits into one reproducible benchmark and review package. Consensus validity limits are distinct from transport framing caps, storage recovery safeguards, and operator-configured process budgets.

## 1. Limits to calibrate

The profile must select exactly these eight limits:

1. Maximum serialized block bytes.
2. Maximum serialized transaction bytes.
3. Maximum transactions per block.
4. Maximum inputs per transaction.
5. Maximum outputs per transaction.
6. Maximum locking-script bytes.
7. Maximum unlocking-data bytes.
8. Maximum coinbase data bytes.

The calibration report must publish eight numeric values, with input and output counts reported separately.

## 2. Required reference environment

Use one named, reproducible, modest bare-metal reference machine for the consensus-limit qualification. Record manufacturer/model, CPU SKU and core/thread count, RAM capacity/channel/speed, storage model, OS/kernel, compiler/Rust toolchain, build flags, CPU features, power profile, and repository commit. Do not substitute CI runner characteristics or an unverified developer laptop. If mainnet and testnet use different target-calibration machines, resource-limit qualification must still explain which machine governs each limit and why.

## 3. Benchmark matrix

Measure both valid-at-limit and invalid-over-limit cases. Exercise:
- canonical decode/encode at maximum block and transaction byte sizes;
- maximum transaction count with minimum-size and realistic transactions;
- maximum input and output counts, including worst-case signature verification;
- maximum locking/unlocking script sizes (while respecting the approved v1 fixed spend-template lengths);
- maximum coinbase commitment/payout data and template rebuild after extra-nonce rollover;
- block validation including TxId/AuthId, Merkle, Ed25519, UTXO staging, and RandomX;
- peer relay and mining-template paths to ensure the same limits are applied before allocation.

For each case, report throughput, p50/p95/p99 latency, peak resident memory, allocation count/bytes where measurable, CPU utilization, and rejection cost for malformed/over-limit input. Run at least five timed samples after warm-up, repeat after clean restart, preserve raw outputs, and document all outliers.

## 4. Selection rules

- Choose limits as explicit integers with units and exact inclusive/exclusive semantics.
- Every accepted maximum-size object must fit the declared memory/CPU budget on the named reference machine under the documented worst-case workload.
- Reject over-limit inputs before large allocation or expensive cryptographic work wherever structurally possible.
- V1 ordinary Ed25519 locking scripts are exactly 48 bytes and unlocking signatures exactly 64 bytes; therefore the corresponding maximums are fixed at 48 and 64, not benchmark-selected. The genesis-only OP_RETURN script is 1 byte. Coinbase unlocking data is empty, so its maximum is fixed at 0. These fixed values do not authorize additional script templates.
- Define maximum coinbase bytes as the maximum serialized coinbase transaction length, inclusive of version, input count and fields, output count and fields, scripts, and lock time. It must accommodate the approved 26-byte extra-nonce commitment output and payout output; genesis has its separately fixed one-output encoding. This value remains benchmark-selected.
- Maximum transaction bytes cannot exceed maximum block bytes. Aggregate transaction count and per-transaction maxima must be jointly feasible within the block byte cap.
- Publish cross-limit consistency checks; do not choose each number independently.
- Consensus limits must be identical across validation, relay acceptance, wallet construction, and mining-template construction for a given network profile. Local policy may be stricter for mempool admission, but may never make an invalid block valid or a valid block invalid.
- Do not promote test fixture constants, peer frame limits, database recovery caps, or arbitrary round numbers into consensus values.

## 5. Separate operational budgets

A separate node operational policy must set process/per-peer memory and queue budgets, peer count/rates, in-flight requests, CPU/validation concurrency, disk/recovery quotas, and log/metrics retention. These are operator/runtime safety settings and must not be confused with the eight consensus validity limits.

## 6. Required output and approval

Commit a report containing the named machine/environment, exact repository revision, benchmark commands and source, raw samples, summarized measurements, selected numeric limits, consistency calculations, worst-case memory/CPU evidence, and independent reviewer sign-off. Only after this report is approved should numeric fields be copied into immutable network profiles and genesis/transaction vectors regenerated.

## 7. Current status

No reference machine has been selected for this resource-limit exercise, no benchmark has been run, and no numeric consensus resource limit is approved by this document. Existing fixture values and implementation caps remain non-normative.
