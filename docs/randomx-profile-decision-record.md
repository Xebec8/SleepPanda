# RandomX v1 consensus profile decision record

**Status: candidate integration audited; no final RandomX consensus profile approved.** This record separates observable repository behavior from decisions that must be made before a network profile can be frozen. It does not select a release, build mode, key schedule, or consensus parameter.

## Current repository behavior

| Component | Current behavior | Why it is not yet a frozen profile |
|---|---|---|
| Upstream source | RandomX v2.0.1 candidate, commit `aaafe71322df6602c21a5c72937ac284724ae561`, fetched by CMake FetchContent using the full commit. | The spec and source label this a candidate. A pinned commit alone is not an approval of the algorithm release or upstream build configuration. |
| Hash input | Exact canonical 116-byte serialized block header. | This is specified by the approved v1 header and block-ID design; still needs independent cross-implementation vectors. |
| Key material | 32-byte identifier of a scheduled ancestor block. | The ancestor-selection schedule remains a proposal and must be approved as part of the profile. |
| Epoch schedule | 2,048-block key epochs with a 64-block activation lag; genesis key before first activation. | The source explicitly calls this a testnet proposal. Boundary heights need independent vectors and an approved fork-branch rule. |
| Validation mode | Native bridge initializes RandomX light mode for normal validation. | Memory mode, cache/dataset construction, flags, and permitted implementation differences need explicit normative treatment. |
| Mining mode | Optional full-memory VM through `RandomXEngine::new_fast`; approximately 2.1 GiB dataset. | Must demonstrate identical outputs to light mode across all supported platforms and rekeys; current full/light equivalence test is ignored by default due memory requirements. |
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

These are observed implementation details, not approved consensus requirements. In particular, using runtime-detected CPU flags means two machines may execute different optimized paths. The profile must state which flag differences are permitted and demonstrate byte-identical results for all permitted paths. It must also decide whether the current split between cache-allocation flags and VM flags is intentional and normative.

The repository has a manually dispatched workflow for the ignored full-memory/light-mode equivalence test. Its existence is not evidence that it has been run or passed. The normal Rust test suite does not execute the roughly 2.1 GiB full-dataset equivalence test by default.

## Decisions required before freezing

The owner and independent reviewers must approve one complete profile, not isolated defaults:

1. **Algorithm/release:** approve the exact upstream release and immutable source commit, including any patch set and its review provenance.
2. **Canonical input:** reaffirm exact header serialization and digest byte order; publish vectors using real serialized headers.
3. **Key derivation:** specify whether the key is exactly the raw 32-byte block identifier at the selected ancestor height, with no additional hashing or byte transformation.
4. **Ancestor schedule:** approve epoch length, activation lag, genesis behavior, exact boundary heights, and selection from the candidate's own parent branch during forks.
5. **VM equivalence:** define whether light and full-memory modes are both permitted consensus implementations and require byte-identical output vectors after initialization and rekey.
6. **Build/VM profile:** explicitly approve cache allocation flags, VM flags, V2 selection, light/full-memory mode rules, large-page/JIT/AES/Argon2 behavior, supported architectures, compiler/toolchain constraints, and whether architecture-specific optimizations are allowed only when they preserve identical output. Decide whether runtime CPU feature detection is permitted.
7. **Failure behavior:** specify that inability to initialize or hash is an operational validation failure, never a reason to accept a block or substitute another hash algorithm; define health reporting and retry policy for cache/dataset initialization and resource exhaustion.
8. **Known-answer suite:** publish vectors for empty/invalid inputs as API tests, upstream vectors, canonical 116-byte headers, multiple keys, every key-epoch boundary, rekey transitions, and competing fork branches. Verify independently on Linux, macOS, and Windows, including at least one full-memory implementation.
9. **Performance and resource policy:** benchmark light validation and full-memory mining on documented reference hardware; keep local memory/CPU limits distinct from consensus validity.
10. **Upgrade policy:** define how a future RandomX change is versioned and activated without silently changing historical block identifiers.

## Safe implementation boundary

Until those decisions are approved, retain explicit caller-supplied PoW engines and key-selection dependencies. Do not create a production `NetworkProfile` constructor, silently promote the candidate constants to consensus, or treat a successful upstream known-answer test as proof of cross-platform consensus compatibility.

## Source references

- `docs/consensus-v1-spec.md`, Sections 2.2, 11.2, and 12.
- `src/randomx_config.rs` and `src/randomx_schedule.rs`.
- `src/randomx.rs`.
- `native/CMakeLists.txt`, `native/randomx_bridge.cpp`, `build.rs`, and `.github/workflows/randomx-full-memory.yml`.
