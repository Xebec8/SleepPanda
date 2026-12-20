#!/usr/bin/env python3
"""Validate a measured v1 consensus calibration report.

This tool rejects incomplete/non-reference evidence and inconsistent limits.
It does not manufacture measurements or approve values. Input is a JSON report;
see docs/v1-consensus-resource-limit-calibration-protocol.md.
"""
from __future__ import annotations

import argparse
import json
from fractions import Fraction
from pathlib import Path

RANDOMX_COMMIT = "aaafe71322df6602c21a5c72937ac284724ae561"
REFERENCE_CPU = "AMD EPYC 7313P"
VARIABLE_LIMITS = (
    "max_block_bytes",
    "max_transaction_bytes",
    "max_transactions_per_block",
    "max_inputs_per_transaction",
    "max_outputs_per_transaction",
    "max_coinbase_transaction_bytes",
)
HEADER_BYTES = 116
BLOCK_COUNT_PREFIX_BYTES = 4
TX_LENGTH_PREFIX_BYTES = 4
MIN_COINBASE_BYTES = 158
MIN_ORDINARY_TX_BYTES = 184
MAX_U32 = (1 << 32) - 1


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(message)


def median_fraction(values: list[Fraction]) -> Fraction:
    ordered = sorted(values)
    n = len(ordered)
    if n % 2:
        return ordered[n // 2]
    return (ordered[n // 2 - 1] + ordered[n // 2]) / 2


def target_for_rate(rate: Fraction) -> int:
    require(rate > 0, "median hashrate must be positive")
    target_plus_one = Fraction(1 << 256, 1) / (rate * 60)
    target = target_plus_one.numerator // target_plus_one.denominator - 1
    return min((1 << 256) - 1, target)


def validate(report: dict) -> tuple[int, int, Fraction]:
    machine = report["reference_machine"]
    require(machine["cpu_model"] == REFERENCE_CPU, "reference CPU must be AMD EPYC 7313P")
    require(machine["physical_cores"] == 16, "reference machine must have 16 physical cores")
    require(machine["logical_threads"] == 32, "reference machine must have 32 logical threads")
    require(machine["memory_gib"] == 128, "reference machine must have 128 GiB RAM")
    require(machine["memory_type"] == "ECC DDR4-3200", "reference memory must be ECC DDR4-3200")
    require(machine["memory_channels"] == 8, "all eight memory channels must be populated")
    require(machine["storage_interface"] == "NVMe", "reference storage must be NVMe")
    require(machine["storage_class"] == "enterprise", "reference storage must be enterprise class")
    require(machine["storage_capacity_gib"] >= 900, "reference storage must be approximately 1 TB or larger")
    require(machine["os_release"].startswith("Ubuntu Server 24.04"), "reference OS must be Ubuntu Server 24.04 LTS")
    for field in ("memory_population", "storage_model", "storage_firmware", "os_release", "kernel", "microcode", "numa_topology", "compiler", "cmake"):
        require(str(machine.get(field, "")).strip(), f"missing reference-machine field: {field}")

    require(report["randomx_commit"] == RANDOMX_COMMIT, "RandomX source commit mismatch")
    repo_commit = report["repository_commit"]
    require(isinstance(repo_commit, str) and len(repo_commit) == 40, "repository_commit must be a full 40-character SHA")

    benchmark = report["benchmark"]
    require(benchmark["mode"] == "full-memory", "target calibration requires RandomX full-memory mode")
    workers = benchmark["worker_count"]
    require(isinstance(workers, int) and 1 <= workers <= 32, "worker_count must be 1..32")
    require(str(benchmark.get("worker_count_selection_rationale", "")).strip(),
            "worker-count selection rationale is missing")
    require(benchmark["warmup_seconds"] >= 2, "each worker count needs at least two seconds of warmup")
    require(benchmark["sample_seconds"] >= 10, "each timed hashrate sample must be at least ten seconds")
    samples = [Fraction(str(value)) for value in benchmark["samples_hashes_per_second"]]
    require(len(samples) >= 5, "at least five timed hashrate samples are required")
    require(all(value > 0 for value in samples), "hashrate samples must be positive")
    rate = median_fraction(samples)
    target = target_for_rate(rate)
    require(target > 0, "calculated target is zero; calibration is invalid")
    pow_limit_policy = report["network_pow_limit_policy"]
    require(isinstance(pow_limit_policy, str) and pow_limit_policy.strip(),
            "network_pow_limit_policy must document the selected consensus policy")
    pow_limit_hex = report["network_pow_limit_hex"]
    require(
        isinstance(pow_limit_hex, str)
        and len(pow_limit_hex) == 64
        and pow_limit_hex == pow_limit_hex.lower(),
        "network_pow_limit_hex must be 64 lowercase hexadecimal characters",
    )
    try:
        network_pow_limit = int(pow_limit_hex, 16)
    except ValueError as error:
        raise ValueError("network_pow_limit_hex is not valid hexadecimal") from error
    require(0 < target <= network_pow_limit <= (1 << 256) - 1,
            "network PoW limit must be nonzero and at least the calibrated initial target")

    limits = report["resource_limits"]
    require(set(limits) == set(VARIABLE_LIMITS), "resource_limits must contain exactly the six variable v1 limits")
    for name in VARIABLE_LIMITS:
        value = limits[name]
        require(isinstance(value, int) and not isinstance(value, bool) and value > 0, f"{name} must be a positive integer")

    block_bytes = limits["max_block_bytes"]
    tx_bytes = limits["max_transaction_bytes"]
    tx_count = limits["max_transactions_per_block"]
    inputs = limits["max_inputs_per_transaction"]
    outputs = limits["max_outputs_per_transaction"]
    coinbase_bytes = limits["max_coinbase_transaction_bytes"]

    for name in (
        "max_transaction_bytes",
        "max_transactions_per_block",
        "max_inputs_per_transaction",
        "max_outputs_per_transaction",
        "max_coinbase_transaction_bytes",
    ):
        require(limits[name] <= MAX_U32, f"{name} exceeds the v1 u32 serialized field range")

    require(tx_bytes <= block_bytes - HEADER_BYTES - BLOCK_COUNT_PREFIX_BYTES - TX_LENGTH_PREFIX_BYTES,
            "max_transaction_bytes cannot fit inside max_block_bytes")
    require(coinbase_bytes >= MIN_COINBASE_BYTES, "coinbase limit cannot fit the approved payout and 26-byte commitment")
    require(coinbase_bytes <= tx_bytes, "coinbase transaction limit exceeds transaction limit")
    # Both configured count maxima may occur in the same ordinary transaction.
    required_tx = max(16 + 108 * inputs + 60 * outputs, MIN_COINBASE_BYTES)
    require(tx_bytes >= required_tx, f"transaction byte limit cannot encode configured input/output maxima (need at least {required_tx})")
    minimum_block = (
        HEADER_BYTES + BLOCK_COUNT_PREFIX_BYTES
        + TX_LENGTH_PREFIX_BYTES * tx_count
        + MIN_COINBASE_BYTES
        + MIN_ORDINARY_TX_BYTES * (tx_count - 1)
    )
    require(block_bytes >= minimum_block, f"block byte limit cannot fit configured transaction count (need at least {minimum_block})")

    budgets = report["operational_budgets"]
    memory_budget = budgets["peak_rss_bytes"]
    latency_budget = Fraction(str(budgets["p95_validation_ms"]))
    require(isinstance(memory_budget, int) and memory_budget > 0, "peak RSS budget must be positive")
    require(latency_budget > 0, "p95 validation budget must be positive")

    evidence = report["resource_evidence"]
    require(set(evidence) == set(VARIABLE_LIMITS), "resource_evidence must cover all six variable limits")
    for name in VARIABLE_LIMITS:
        item = evidence[name]
        require(item["valid_boundary_samples"] >= 5, f"{name}: need five valid-at-limit samples")
        require(item["over_limit_rejection_samples"] >= 5, f"{name}: need five over-limit rejection samples")
        require(item["reject_before_large_allocation"] is True, f"{name}: over-limit rejection must precede large allocation")
        require(item["peak_rss_bytes"] <= memory_budget, f"{name}: peak RSS exceeds operational budget")
        require(Fraction(str(item["p95_validation_ms"])) <= latency_budget, f"{name}: p95 latency exceeds operational budget")

    combined = report["combined_worst_case"]
    require(combined["valid_samples"] >= 5, "combined worst-case needs five valid samples")
    require(combined["over_limit_rejection_samples"] >= 5, "combined over-limit case needs five rejection samples")
    require(combined["full_consensus_validation"] is True, "combined case must exercise full consensus validation")
    require(combined["relay_path"] is True, "combined case must exercise block relay")
    require(combined["mining_template_path"] is True, "combined case must exercise mining-template construction")
    require(combined["reject_before_large_allocation"] is True, "combined over-limit block must be rejected before large allocation")
    require(combined["peak_rss_bytes"] <= memory_budget, "combined worst-case peak RSS exceeds operational budget")
    require(Fraction(str(combined["p95_validation_ms"])) <= latency_budget,
            "combined worst-case p95 latency exceeds operational budget")

    approval = report["approval"]
    require(approval["owner"].strip(), "project owner identity is missing")
    require(approval["owner_approved"] is True, "project owner has not approved the selected values")
    require(approval["independent_reviewer"].strip(), "independent reviewer sign-off is missing")
    require(approval["independent_review_approved"] is True, "independent reviewer has not approved the evidence")
    require(approval["approved"] is True, "calibration report has not been explicitly approved")
    return target, network_pow_limit, rate


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("report", type=Path)
    args = parser.parse_args()
    report = json.loads(args.report.read_text(encoding="utf-8"))
    target, network_pow_limit, rate = validate(report)
    print(f"median_full_memory_hashrate={rate} hashes/second")
    print(f"proposed_initial_target={target:064x}")
    print(f"proposed_network_pow_limit={network_pow_limit:064x}")
    print("resource_limits=validated")
    print("status=calibration evidence and approvals validated; canonical profile schema/fingerprint approval remains separate")


if __name__ == "__main__":
    main()
