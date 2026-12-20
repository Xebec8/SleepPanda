#!/usr/bin/env bash
# Single entry point for the Step 2 reference-host calibration package.
#
# Usage:
#   bash tools/run_step2_calibration.sh path/to/calibration-report.json [output-dir]
#
# The report must contain independently measured six-limit workload evidence and
# explicit owner/reviewer approvals. This script does not fabricate those data.
set -euo pipefail

ROOT="$(git rev-parse --show-toplevel)"
cd "$ROOT"

REPORT="${1:?usage: $0 calibration-report.json [output-dir]}"
OUT="${2:-benchmark-results/step2}"
POW_OUT="$OUT/reference-pow"

[[ -f "$REPORT" ]] || { echo "Missing calibration report: $REPORT" >&2; exit 2; }
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 2; }

# The underlying procedure enforces the reference host, builds full-memory
# RandomX, runs five timed samples for every worker count, and cross-checks the
# regtest vector against the direct upstream RandomX C API.
bash tools/run_reference_pow_calibration.sh "$POW_OUT"

# Bind the report to this exact source revision and to the measured samples
# actually emitted by the native benchmark. Warm-up output is excluded.
python3 - "$REPORT" "$POW_OUT/randomx-throughput.txt" <<'PY'
import json
import re
import sys
from fractions import Fraction
from pathlib import Path

report_path, benchmark_path = map(Path, sys.argv[1:])
report = json.loads(report_path.read_text(encoding="utf-8"))
benchmark = report["benchmark"]
workers = benchmark["worker_count"]
expected = [Fraction(str(x)) for x in benchmark["samples_hashes_per_second"]]
if len(expected) < 5:
    raise SystemExit("report must include at least five selected-worker samples")

text = benchmark_path.read_text(encoding="utf-8")
records = []
for match in re.finditer(
    r"workers:\\s*(\\d+), hashes:\\s*(\\d+), elapsed_seconds:\\s*([0-9.eE+-]+), hashes_per_second:\\s*([0-9.eE+-]+)",
    text,
):
    worker_count, hashes, elapsed, rate = match.groups()
    if int(worker_count) == workers:
        records.append((int(hashes), Fraction(elapsed), Fraction(rate)))

# First selected-worker record is its warm-up; the next N are timed samples.
timed = records[1:]
if len(timed) < len(expected):
    raise SystemExit(
        f"benchmark has {len(timed)} timed samples for {workers} workers; "
        f"report claims {len(expected)}"
    )
actual = [item[2] for item in timed[:len(expected)]]
if actual != expected:
    raise SystemExit(
        "report hashrate samples do not match the raw selected-worker benchmark output"
    )

current_commit = __import__("subprocess").check_output(
    ["git", "rev-parse", "HEAD"], text=True
).strip()
if report["repository_commit"] != current_commit:
    raise SystemExit(
        "report repository_commit must equal the exact commit being calibrated: "
        + current_commit
    )

print(f"verified_repository_commit={current_commit}")
print(f"verified_worker_count={workers}")
print("verified_hashrate_samples=" + ",".join(str(x) for x in actual))
PY

# This independently checks target arithmetic, six-limit consistency,
# boundary/over-limit evidence, combined worst-case budgets, and approvals.
python3 tools/validate_consensus_calibration.py "$REPORT" | tee "$OUT/calibration-validation.txt"

echo
echo "Step 2 calibration package assembled at: $OUT"
echo "Review the raw machine metadata, benchmark logs, report, and validation output together."
echo "This does not approve canonical schema/fingerprint policy or write network manifests."
