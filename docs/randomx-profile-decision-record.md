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
| Build | CMake links RandomX at the pinned commit, builds the static RandomX library and bridge, requires C++11; MSVC uses dynamic CRT. | Compiler/toolchain versions, architecture-specific optimizations, feature flags, reproducible-build expectations, and allowed platform variation are not recorded as a consensus profile. |
| Existing vectors | Upstream v2 known-answer tests cover two key/input pairs and rekeying; one test passes through the 116-byte header path. | These do not cover SleepPanda's scheduled ancestor keys, epoch boundaries, fork-specific key selection, or independent implementations on each supported architecture. |

## Decisions required before freezing

The owner and independent reviewers must approve one complete profile, not isolated defaults:

1. **Algorithm/release:** approve the exact upstream release and immutable source commit, including any patch set and its review provenance.
2. **Canonical input:** reaffirm exact header serialization and digest byte order; publish vectors using real serialized headers.
3. **Key derivation:** specify whether the key is exactly the raw 32-byte block identifier at the selected ancestor height, with no additional hashing or byte transformation.
4. **Ancestor schedule:** approve epoch length, activation lag, genesis behavior, exact boundary heights, and selection from the candidate's own parent branch during forks.
5. **VM equivalence:** define whether light and full-memory modes are both permitted consensus implementations and require byte-identical output vectors after initialization and rekey.
6. **Build profile:** record supported architectures, compiler/toolchain constraints, required/forbidden RandomX flags, and whether architecture-specific optimizations are allowed only when they preserve identical output.
7. **Failure behavior:** specify that inability to initialize or hash is an operational validation failure, never a reason to accept a block or substitute another hash algorithm.
8. **Known-answer suite:** publish vectors for empty/invalid inputs as API tests, upstream vectors, canonical 116-byte headers, multiple keys, every key-epoch boundary, rekey transitions, and competing fork branches. Verify independently on Linux, macOS, and Windows, including at least one full-memory implementation.
9. **Performance and resource policy:** benchmark light validation and full-memory mining on documented reference hardware; keep local memory/CPU limits distinct from consensus validity.
10. **Upgrade policy:** define how a future RandomX change is versioned and activated without silently changing historical block identifiers.

## Safe implementation boundary

Until those decisions are approved, retain explicit caller-supplied PoW engines and key-selection dependencies. Do not create a production `NetworkProfile` constructor, silently promote the candidate constants to consensus, or treat a successful upstream known-answer test as proof of cross-platform consensus compatibility.

## Source references

- `docs/consensus-v1-spec.md`, Sections 2.2, 11.2, and 12.
- `src/randomx_config.rs` and `src/randomx_schedule.rs`.
- `src/randomx.rs`.
- `native/CMakeLists.txt` and `build.rs`.
