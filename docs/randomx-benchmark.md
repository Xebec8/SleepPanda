# RandomX v2 dataset benchmark

This is a standalone performance evaluation. It runs the upstream RandomX benchmark;
it does not connect RandomX to SleepPanda consensus, mine SleepPanda blocks, or
establish a production mining configuration.

## Run from GitHub Actions

1. Open the repository's **Actions** tab.
2. Select **RandomX v2 dataset benchmark**.
3. Choose **Run workflow**.
4. Set **workers** to `8` (the default), then start the workflow.

The workflow pins the upstream `tevador/RandomX` source to commit
`aaafe71322df6602c21a5c72937ac284724ae561` (v2.0.1), builds its
`randomx-benchmark` target, and runs it with:

- `--mine`: allocate and initialize the full RandomX dataset (about 2,080 MiB).
- `--v2`: select RandomX v2 hashing.
- `--threads 8`: run eight hashing VMs/workers by default.
- `--init 8`: initialize the dataset using eight threads.
- `--nonces 10000`: calculate a bounded number of hashes (default).

Inputs are validated: workers must be 1–32 and nonces 1,000–100,000.
The job has a 30-minute timeout. Dataset initialization and hashing throughput
are printed in the Actions log and included in the run summary.

## Run locally (Ubuntu/Debian)

Install a C++ toolchain, CMake, and Git, then run:

```sh
git clone https://github.com/tevador/RandomX.git randomx-upstream
git -C randomx-upstream checkout --detach aaafe71322df6602c21a5c72937ac284724ae561
cmake -S randomx-upstream -B randomx-upstream/build -DARCH=native -DCMAKE_BUILD_TYPE=Release
cmake --build randomx-upstream/build --target randomx-benchmark --parallel 2
./randomx-upstream/build/randomx-benchmark --mine --jit --v2 --threads 8 --init 8 --nonces 10000
```

Fast mode needs roughly 2.1 GiB for the dataset, in addition to memory used by
the operating system and worker VMs. Reduce worker count or use a machine with
more available RAM if allocation fails.

## Scope and caveats

This benchmark uses the upstream benchmark's fixed test input and nonce loop;
it is not a SleepPanda block-header benchmark and does not measure end-to-end
node or miner performance. Results depend on CPU model, clock/power limits,
memory configuration, virtualization, and runner load. GitHub-hosted runner
numbers should be treated as indicative, not as a stable hardware comparison.

The repository's RandomX evaluation document remains authoritative for the
unresolved consensus decisions. This workflow does not change Cargo
dependencies or activate RandomX in the chain.
