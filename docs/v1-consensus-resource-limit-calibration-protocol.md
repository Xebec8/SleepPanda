# V1 consensus resource-limit calibration protocol

**Status: production calibration procedure; provisional Regtest ceilings are set for development only. No production benchmark or public-network limits are approved.**

This protocol turns the six variable v1 consensus limits and three fixed format lengths into one reproducible benchmark and review package. Consensus validity limits are distinct from transport framing caps, storage recovery safeguards, and operator-configured process budgets.

## 1. Limits to calibrate

The profile must select exactly these **six variable consensus limits**:

1. Maximum serialized block bytes.
2. Maximum serialized transaction bytes.
3. Maximum transactions per block.
4. Maximum inputs per transaction.
5. Maximum outputs per transaction.
6. Maximum serialized coinbase transaction bytes (including all fields and scripts).

The report must publish these six measured/selected numeric values, with input and output counts reported separately.

Three related v1 lengths are fixed by the spend/coinbase formats, not calibrated:

- Maximum ordinary locking-script length: 48 bytes.
- Maximum ordinary unlocking-signature length: 64 bytes.
- Coinbase unlocking-data length: 0 bytes (empty).

Do not treat these fixed format lengths as additional tunable resource limits. The validator requires evidence for the six variable limits and checks their consistency with the fixed serialization rules.

## 2. Required reference environment

Use named, reproducible commodity hardware for consensus-limit qualification; do not require a server-class SKU or a machine the project owner cannot access. A developer mini PC or ordinary desktop is acceptable if its exact hardware/software topology is recorded. CI runners may provide exploratory regression data, but variable runner allocation means they are not a substitute for a named reproducible host. Record manufacturer/model, CPU SKU and core/thread count, RAM capacity/channel/speed, storage model, OS/kernel, compiler/Rust toolchain, build flags, CPU features, power profile, and repository commit. A single modest host can establish a conservative baseline; repeat on additional architectures/classes when available.

## 2.1 Commodity reference-machine profile

There is no mandatory CPU SKU, RAM capacity, storage brand, or operating-system release. The default qualification target is a realistic commodity full-node machine: a modern x86-64 or ARM64 CPU, at least 4 physical cores, 16 GiB RAM, and SSD storage. These are minimum reporting/qualification assumptions, not claims that every such machine can sustain every proposed limit. A lower-spec mini PC may still be used for exploratory and regression testing; record its actual configuration and do not silently upgrade its reported capabilities.

The local script captures the detected CPU, topology, memory, storage, OS, kernel, and toolchain. It no longer refuses a host because it is not an EPYC 7313P or Ubuntu 24.04 machine. Missing or non-comparable hardware details must be disclosed in the report. Run:

```sh
bash tools/run_reference_pow_calibration.sh
```

This produces a machine-specific RandomX worker sweep and cross-checks the regtest header digest through the native C API. It does not, by itself, qualify the six consensus resource limits; those still require the separate at-limit and over-limit workload matrix below.

The GitHub-hosted benchmark workflow remains exploratory because runner allocation is variable. It may catch regressions, but it must not be represented as a stable hardware baseline or used to select production consensus parameters.

## 2.2 Provisional Regtest-only ceilings

To unblock local node implementation and multi-node Regtest qualification, the draft Regtest profile now carries these explicit provisional ceilings:

| Field | Regtest draft ceiling |
|---|---:|
| Maximum serialized block | 1,048,576 bytes (1 MiB) |
| Maximum serialized transaction | 262,144 bytes (256 KiB) |
| Maximum transactions per block | 1,000 |
| Maximum inputs per transaction | 1,000 |
| Maximum outputs per transaction | 1,000 |
| Maximum serialized coinbase transaction | 16,384 bytes (16 KiB) |

These are conservative development guardrails, **not benchmark-derived limits**. They apply only to the private Regtest draft and may be changed while Regtest remains private. They must not be copied to public testnet or mainnet, and they do not close the production calibration gate. Before any public-network profile is approved, measure the six workloads below on an accessible commodity reference host, review the evidence, and explicitly approve that network's values. The profile remains a draft for separate canonicalization/fingerprint work.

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

## 3.1 Exact initial-target calculation

For a measured sustained RandomX rate H hashes/second and a 60-second expected interval, use the exact integer rule:

```
T = min(2^256 - 1, floor(2^256 / (60 * H)) - 1)
```

This follows P(success per hash) = (T + 1) / 2^256 and expected interval = 2^256 / (H * (T + 1)). It is a calibration convention for one measured reference machine, not a prediction of total network hashrate. Use the median of at least five steady-state full-memory samples at the selected sustainable worker count; preserve every raw sample and explain the worker-count selection. Do not use the exploratory GitHub runner rate.

The exact-arithmetic calculator is:

```sh
python3 tools/calculate_pow_target.py <measured_hashes_per_second>
```

It prints the calibrated initial target as a 32-byte big-endian value. The network PoW limit is a separate consensus parameter: it must be nonzero and greater than or equal to the initial target, and its numeric value/policy must be supplied and independently approved rather than inferred by the calculator. No result becomes a consensus value until raw benchmark evidence and independent review are approved.

The deterministic genesis generator is:

```sh
cargo run --release --bin genesis_miner -- regtest
cargo run --release --bin genesis_miner -- mainnet <approved-target-hex>
cargo run --release --bin genesis_miner -- testnet <approved-target-hex>
```

It fixes the approved timestamp, parent ID, Merkle root, network-derived genesis key, and header encoding; it searches nonce values from zero upward and never mutates other fields. Mainnet/testnet targets are mandatory inputs, so the tool cannot invent them. It uses the pinned RandomX integration in full-memory mode for nonce search. CI independently cross-checks the resulting regtest digest through a direct upstream C API light-mode invocation; the ignored full-memory/light-mode test also verifies equality for this exact header after rekeying. CI records the regtest vector because its approved maximum target makes nonce zero the first valid candidate.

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

## 4.2 Independent consensus arithmetic

The repository CI runs `tools/verify_consensus_math.py`, a separate Python arbitrary-precision implementation of the normative cumulative-work formula, 256-bit retarget arithmetic, clamp/floor/cap/zero-result rules, Option A boundary heights, and timestamp rules. This is independent of the Rust four-limb U256 implementation. These vectors verify the approved arithmetic baseline; they do not resolve mainnet/testnet targets or resource-limit values.

## 4.1 Calibration evidence validator

Before a calibration report is considered reviewable, run:

```sh
python3 tools/validate_consensus_calibration.py calibration-report.json
```

The JSON report must include the exact reference-machine identity and topology, full repository and RandomX commits, at least five full-memory hashrate samples, the selected worker count and its throughput/thermal rationale, an explicit 32-byte `network_pow_limit_hex` candidate and written `network_pow_limit_policy` rationale (checked separately against the calculated initial target), all six variable limit candidates, at-limit and over-limit workload evidence for each limit, a combined worst-case block exercising full consensus validation plus relay and mining-template paths, aggregate RSS and p95 latency budgets, and separate project-owner plus independent-reviewer approvals. The validator checks arithmetic feasibility between block, transaction, count, input/output, and coinbase limits; it rejects fixture values without measured evidence. It prints a target proposal from the median hashrate but never writes manifests or treats a report as approved by itself.

The six variable limits are exactly: maximum block bytes, maximum transaction bytes, maximum transactions per block, maximum inputs per transaction, maximum outputs per transaction, and maximum serialized coinbase transaction bytes. The ordinary 48-byte locking script, 64-byte unlocking signature, and empty coinbase unlocking data are fixed v1 rules, not three more tunable limits.

## 5. Separate operational budgets

A separate node operational policy must set process/per-peer memory and queue budgets, peer count/rates, in-flight requests, CPU/validation concurrency, disk/recovery quotas, and log/metrics retention. These are operator/runtime safety settings and must not be confused with the six variable consensus validity limits or the three fixed format lengths.

## 6. Required output and approval

Commit a report containing the named machine/environment, exact repository revision, benchmark commands and source, raw samples, summarized measurements, selected numeric limits, consistency calculations, worst-case memory/CPU evidence, and independent reviewer sign-off. Only after this report is approved should numeric fields be copied into immutable network profiles and genesis/transaction vectors regenerated.

## 7. Current status

The former EPYC 7313P reference-machine requirement has been removed. Any named, reproducible commodity machine may be used, including a mini PC; GitHub-hosted runner results remain exploratory because runner allocation varies.

No sustained RandomX throughput benchmark or worst-case consensus resource-limit benchmark has yet been accepted as calibration evidence. Consequently, no numeric consensus resource limit is approved. The six production limits remain uncalibrated. The Regtest draft alone has provisional ceilings recorded in section 2.2; these values are not production evidence and do not authorize public testnet/mainnet profiles. The ordinary locking-script maximum is fixed at 48 bytes and the unlocking-signature maximum at 64 bytes by the v1 spend template; coinbase unlocking data is empty (0 bytes). Existing fixture values and implementation caps remain non-normative.

The benchmark source and workflow are measurement tooling only. Their presence does not constitute benchmark evidence, and no target or resource-limit value may be inferred from CI runner measurements.
