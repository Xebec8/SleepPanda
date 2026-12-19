# RandomX v1 consensus profile decision record

**Status: core v1 RandomX profile approved by the project owner on 2026-12-19; independent verification gates remain open.** This record distinguishes approved consensus choices from implementation details and outstanding engineering/review work. Approval does not claim cross-platform vectors or full-memory equivalence have passed.

## Current repository behavior

| Component | Current behavior | Why it is not yet a frozen profile |
|---|---|---|
| Upstream source | **Approved:** RandomX v2.0.1, commit `aaafe71322df6602c21a5c72937ac284724ae561`. | Build reproducibility and independent review remain required; the immutable source selection itself is approved. |
| Hash input | **Approved:** exact canonical 116-byte serialized block header. | Independent cross-implementation vectors remain required. |
| Key material | **Approved:** raw 32-byte identifier of the scheduled ancestor block, with no additional hash or byte transformation. | Fork-specific and boundary vectors remain required. |
| Epoch schedule | **Approved:** 2,048-block epochs, 64-block activation lag, genesis key before first activation; select the ancestor on the candidate's exact parent branch. | Independent boundary and fork vectors remain required. |
| Validation mode | Light mode is the normal validation implementation. | Light and full-memory modes are both permitted only if they produce identical output bytes for every same key/input pair. Cross-platform evidence remains outstanding. |
| Mining mode | Optional full-memory VM through `RandomXEngine::new_fast`; approximately 2.1 GiB dataset. | Must demonstrate byte-identical outputs to light mode across supported platforms and rekeys; current full/light equivalence test is ignored by default due memory requirements. |
| Build | CMake FetchContent retrieves the exact Git commit (not a submodule); builds the static upstream library and bridge with C++11; MSVC is configured for the dynamic CRT. The first configure needs Git/network access. | Compiler/toolchain versions, dependency availability/offline build policy, architecture-specific optimizations, feature flags, reproducible-build expectations, and allowed platform variation are not frozen. |
| Existing vectors | Upstream v2 known-answer tests cover two key/input pairs and rekeying; one test passes through the 116-byte header path. | These do not cover SleepPanda's scheduled ancestor keys, epoch boundaries, fork-specific key selection, or independent implementations on each supported architecture. |

## Exact native behavior found in the current bridge

The implementation narrows the current candidate further than the summary table:

- The bridge starts from `randomx_get_flags()` and explicitly adds `RANDOMX_FLAG_V2`.
- Cache allocation receives only the detected `LARGE_PAGES`, `JIT`, and `ARGON2` bits. It then initializes the cache with the supplied key.
- Light-mode VM creation receives the detected `LARGE_PAGES`, `HARD_AES`, `JIT`, `SECURE`, and explicit `V2` bits, with the cache and no dataset.
- Full-memory VM creation adds `FULL_MEM`, allocates the dataset using `RANDOMX_FLAG_DEFAULT`, initializes it across at most eight workers, and supplies the dataset rather than the cache to the VM.
- If full-dataset allocation or VM creation fails, construction fails; it does not fall back to light mode. A worker-creation failure joins any started workers and retries dataset initialization serially.
- The Rust wrapper serializes each VM with a mutex and rekeys its cache/dataset when the requested key changes. A full-memory rekey rebuilds the dataset.
- The native bridge returns success after the upstream void hash call; it has no independent way to detect a computation fault. Resource exhaustion and initialization failures surface as errors, but a complete operational failure/health policy is not specified.

These are observed implementation details, not themselves normative consensus requirements. Runtime-detected CPU flags may select different optimized execution paths, but every permitted path MUST produce byte-identical RandomX output for the same key/input. The exact native flag choices may evolve only if that output invariant is preserved and the supported build profile remains reproducible.

The repository has a manually dispatched workflow for the ignored full-memory/light-mode equivalence test. Its existence is not evidence that it has been run or passed. The normal Rust test suite does not execute the roughly 2.1 GiB full-dataset equivalence test by default.

## Approved consensus choices

The project owner approved the following core profile on 2026-12-19:

1. RandomX v2.0.1 at commit `aaafe71322df6602c21a5c72937ac284724ae561`.
2. Input is the exact canonical 116-byte serialized v1 header.
3. Key is exactly the raw 32-byte identifier of the scheduled ancestor block; no additional hashing or byte transformation.
4. Epoch length is 2,048 blocks; activation lag is 64 blocks; genesis supplies the key before the first activation. Key-block lookup follows the candidate's exact parent branch.
5. Light and full-memory modes are both permitted, but MUST return byte-identical digests for identical key/input pairs, including after rekeying.
6. RandomX initialization or execution failure is a validation/operational error. It MUST NOT result in block acceptance or fallback to another hash algorithm.

## Verification and release gates still open

1. Publish vectors for canonical 116-byte headers, multiple keys, each key-epoch boundary, rekey transitions, and competing fork branches.
2. Verify identical outputs independently on Linux, macOS, and Windows, including at least one full-memory implementation.
3. Document reproducible compiler/toolchain and supported architecture requirements; preserve output equivalence across permitted CPU flags and optimized paths.
4. Benchmark light validation and full-memory mining on documented reference hardware; keep local memory/CPU limits distinct from consensus validity.
5. Define how a future RandomX change is versioned and activated without silently changing historical block identifiers.
6. Obtain independent consensus/security review of the selected upstream source and integration.

## Safe implementation boundary

The approved core choices may now be encoded in the v1 network-profile implementation. Do not treat this approval as proof of cross-platform consensus compatibility or as authorization to launch before the verification and independent-review gates above pass.

## Source references

- `docs/consensus-v1-spec.md`, Sections 2.2, 11.2, and 12.
- `src/randomx_config.rs` and `src/randomx_schedule.rs`.
- `src/randomx.rs`.
- `native/CMakeLists.txt`, `native/randomx_bridge.cpp`, `build.rs`, and `.github/workflows/randomx-full-memory.yml`.
