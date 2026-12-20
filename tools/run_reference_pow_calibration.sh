#!/usr/bin/env bash
set -euo pipefail

ROOT="$(git rev-parse --show-toplevel)"
cd "$ROOT"
OUT="${1:-benchmark-results/reference-pow}"
mkdir -p "$OUT"

if [[ -n "$(git status --porcelain)" ]]; then
  echo "Refusing to benchmark a dirty worktree; commit or stash all changes first." >&2
  exit 2
fi

CPU_MODEL="$(lscpu | awk -F: '/Model name:/ {sub(/^[ \t]+/, "", $2); print $2; exit}')"
PHYSICAL_CORES="$(lscpu -p=CORE,SOCKET | awk '!/^#/ {print $1 ":" $2}' | sort -u | wc -l | tr -d ' ')"
LOGICAL_CPUS="$(getconf _NPROCESSORS_ONLN)"
OS_ID="$(. /etc/os-release; echo "$ID")"
OS_VERSION="$(. /etc/os-release; echo "$VERSION_ID")"
MEMORY_KIB="$(awk '/MemTotal:/ {print $2}' /proc/meminfo)"

if [[ "$CPU_MODEL" != *"AMD EPYC 7313P"* ]]; then
  echo "Wrong reference CPU: $CPU_MODEL" >&2
  exit 2
fi
if [[ "$PHYSICAL_CORES" != "16" || "$LOGICAL_CPUS" != "32" ]]; then
  echo "Expected 16 physical cores / 32 online CPUs; got $PHYSICAL_CORES / $LOGICAL_CPUS" >&2
  exit 2
fi
if [[ "$OS_ID" != "ubuntu" || "$OS_VERSION" != "24.04" ]]; then
  echo "Expected Ubuntu Server 24.04; got $OS_ID $OS_VERSION" >&2
  exit 2
fi
if (( MEMORY_KIB < 120 * 1024 * 1024 )); then
  echo "Expected 128 GiB installed RAM (at least 120 GiB visible to Linux)." >&2
  exit 2
fi

{
  echo "repository_commit=$(git rev-parse HEAD)"
  echo "randomx_commit=aaafe71322df6602c21a5c72937ac284724ae561"
  echo "cpu_model=$CPU_MODEL"
  echo "physical_cores=$PHYSICAL_CORES"
  echo "logical_cpus=$LOGICAL_CPUS"
  echo "memory_total_kib=$MEMORY_KIB"
  echo
  cat /etc/os-release
  echo
  uname -a
  echo
  lscpu
  echo
  lscpu -e
  echo
  grep -m1 -i microcode /proc/cpuinfo || true
  echo
  free -h
  echo
  numactl --hardware 2>&1 || true
  echo
  if command -v dmidecode >/dev/null 2>&1; then
    sudo dmidecode --type memory 2>/dev/null |
      grep -E 'Size:|Locator:|Speed:|Configured Memory Speed:|Type:|Manufacturer:' || true
  fi
  echo
  lsblk -o NAME,MODEL,SIZE,ROTA,TYPE,FSTYPE,MOUNTPOINTS
  echo
  if command -v nvme >/dev/null 2>&1; then
    for device in /dev/nvme[0-9]; do
      [[ -e "$device" ]] || continue
      sudo nvme id-ctrl "$device" 2>/dev/null | grep -E '^(mn|fr|tnvmcap)' || true
    done
  fi
  echo
  cmake --version
  c++ --version
  rustc --version
  cargo --version
} | tee "$OUT/reference-machine.txt"

cmake -S native -B "$OUT/build" -DCMAKE_BUILD_TYPE=Release -DSLEEPPANDA_BUILD_BENCHMARKS=ON
cmake --build "$OUT/build" --target randomx_dataset_bench randomx_hash_vector --config Release --parallel 2

"$OUT/build/randomx_dataset_bench" 10 5 | tee "$OUT/randomx-throughput.txt"

rust_output="$(cargo run --quiet --release --bin genesis_miner -- regtest)"
printf '%s\n' "$rust_output" | tee "$OUT/regtest-genesis-vector.txt"
key="$(printf '%s\n' "$rust_output" | sed -n 's/^genesis_key=//p')"
header="$(printf '%s\n' "$rust_output" | sed -n 's/^serialized_header=//p')"
rust_digest="$(printf '%s\n' "$rust_output" | sed -n 's/^randomx_digest=//p')"
native_digest="$("$OUT/build/randomx_hash_vector" "$key" "$header")"
echo "independent_native_digest=$native_digest" | tee -a "$OUT/regtest-genesis-vector.txt"
[[ "$native_digest" == "$rust_digest" ]]

cargo test --release randomx::tests::fast_and_light_modes_match_known_answers_across_rekey -- --ignored --exact --nocapture |
  tee "$OUT/full-memory-light-mode-equivalence.txt"

echo "Reference PoW benchmark and regtest cross-mode checks completed."
echo "Resource-limit workloads still require a separate measured calibration report."
