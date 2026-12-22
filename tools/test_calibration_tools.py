#!/usr/bin/env python3
"""Unit tests for the exact PoW target and calibration evidence gates."""
from __future__ import annotations

import sys
import unittest
from fractions import Fraction
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from calculate_pow_target import calculate_target
from validate_consensus_calibration import RANDOMX_COMMIT, validate


class CalibrationToolTests(unittest.TestCase):
    def test_one_hash_per_second_maps_to_sixty_second_expected_interval(self):
        target, interval = calculate_target(Fraction(1, 1))
        self.assertEqual(
            target,
            int("0444444444444444444444444444444444444444444444444444444444444443", 16),
        )
        self.assertGreaterEqual(interval, Fraction(60, 1))
        self.assertLess(interval, Fraction(61, 1))

    def test_fractional_hashrate_uses_exact_arithmetic(self):
        target, interval = calculate_target(Fraction(3, 2))
        self.assertGreater(target, 0)
        self.assertGreaterEqual(interval, Fraction(60, 1))
        self.assertLess(interval, Fraction(61, 1))

    def test_zero_hashrate_is_rejected(self):
        with self.assertRaises(ValueError):
            calculate_target(Fraction(0, 1))

    def test_complete_calibration_report_passes_arithmetic_and_evidence_gates(self):
        names = (
            "max_block_bytes",
            "max_transaction_bytes",
            "max_transactions_per_block",
            "max_inputs_per_transaction",
            "max_outputs_per_transaction",
            "max_coinbase_transaction_bytes",
        )
        report = {
            "reference_machine": {
                "manufacturer_model": "Commodity mini PC test fixture",
                "cpu_model": "Intel Core i5 test fixture",
                "physical_cores": 4,
                "logical_threads": 8,
                "memory_gib": 16,
                "memory_type": "ECC DDR4-3200",
                "memory_channels": 8,
                "memory_population": "8 x 16 GiB",
                "storage_model": "enterprise NVMe model",
                "storage_interface": "NVMe",
                "storage_class": "enterprise",
                "storage_capacity_gib": 931,
                "storage_firmware": "firmware-1",
                "os_release": "Ubuntu Server 24.04 LTS",
                "kernel": "6.x",
                "microcode": "recorded",
                "numa_topology": "one socket, two NUMA nodes recorded",
                "compiler": "g++ recorded",
                "cmake": "CMake recorded",
            },
            "repository_commit": "a" * 40,
            "randomx_commit": RANDOMX_COMMIT,
            "network_pow_limit_hex": "ff" * 32,
            "network_pow_limit_policy": "test fixture policy",
            "benchmark": {
                "mode": "full-memory",
                "worker_count": 16,
                "worker_count_selection_rationale": "peak median sustained rate without thermal throttling",
                "warmup_seconds": 2,
                "sample_seconds": 10,
                "samples_hashes_per_second": ["1000", "1010", "990", "1005", "995"],
            },
            "resource_limits": {
                "max_block_bytes": 1_000_000,
                "max_transaction_bytes": 100_000,
                "max_transactions_per_block": 100,
                "max_inputs_per_transaction": 100,
                "max_outputs_per_transaction": 100,
                "max_coinbase_transaction_bytes": 10_000,
            },
            "operational_budgets": {
                "peak_rss_bytes": 1_000_000_000,
                "p95_validation_ms": 1000,
            },
            "resource_evidence": {
                name: {
                    "valid_boundary_samples": 5,
                    "over_limit_rejection_samples": 5,
                    "reject_before_large_allocation": True,
                    "peak_rss_bytes": 10_000_000,
                    "p95_validation_ms": 10,
                }
                for name in names
            },
            "combined_worst_case": {
                "valid_samples": 5,
                "over_limit_rejection_samples": 5,
                "full_consensus_validation": True,
                "relay_path": True,
                "mining_template_path": True,
                "reject_before_large_allocation": True,
                "peak_rss_bytes": 100_000_000,
                "p95_validation_ms": 50,
            },
            "approval": {
                "owner": "project-owner", "owner_approved": True,
                "independent_reviewer": "reviewer-1", "independent_review_approved": True,
                "approved": True,
            },
        }
        target, pow_limit, rate = validate(report)
        self.assertGreater(target, 0)
        self.assertEqual(pow_limit, (1 << 256) - 1)
        self.assertEqual(rate, Fraction(1000, 1))

    def test_inconsistent_block_limit_is_rejected(self):
        names = (
            "max_block_bytes",
            "max_transaction_bytes",
            "max_transactions_per_block",
            "max_inputs_per_transaction",
            "max_outputs_per_transaction",
            "max_coinbase_transaction_bytes",
        )
        report = {
            "reference_machine": {
                "manufacturer_model": "Commodity desktop test fixture",
                "cpu_model": "AMD Ryzen 5 test fixture", "physical_cores": 6,
                "logical_threads": 12, "memory_gib": 32,
                "memory_type": "ECC DDR4-3200", "memory_channels": 8,
                "memory_population": "8 x 16 GiB", "storage_model": "model",
                "storage_interface": "NVMe", "storage_class": "enterprise",
                "storage_capacity_gib": 931, "storage_firmware": "fw",
                "os_release": "Ubuntu Server 24.04 LTS",
                "kernel": "kernel", "microcode": "microcode",
                "numa_topology": "topology", "compiler": "compiler", "cmake": "cmake",
            },
            "repository_commit": "b" * 40,
            "randomx_commit": RANDOMX_COMMIT,
            "network_pow_limit_hex": "ff" * 32,
            "network_pow_limit_policy": "test fixture policy",
            "benchmark": {"mode": "full-memory", "worker_count": 16, "worker_count_selection_rationale": "test fixture", "warmup_seconds": 2, "sample_seconds": 10, "samples_hashes_per_second": ["1000"] * 5},
            "resource_limits": {
                "max_block_bytes": 1000, "max_transaction_bytes": 900,
                "max_transactions_per_block": 100, "max_inputs_per_transaction": 1,
                "max_outputs_per_transaction": 1, "max_coinbase_transaction_bytes": 200,
            },
            "operational_budgets": {"peak_rss_bytes": 1_000_000_000, "p95_validation_ms": 1000},
            "resource_evidence": {
                name: {
                    "valid_boundary_samples": 5, "over_limit_rejection_samples": 5,
                    "reject_before_large_allocation": True, "peak_rss_bytes": 1,
                    "p95_validation_ms": 1,
                }
                for name in names
            },
            "combined_worst_case": {
                "valid_samples": 5, "over_limit_rejection_samples": 5,
                "full_consensus_validation": True, "relay_path": True,
                "mining_template_path": True, "reject_before_large_allocation": True,
                "peak_rss_bytes": 100, "p95_validation_ms": 1,
            },
            "approval": {
                "owner": "project-owner", "owner_approved": True,
                "independent_reviewer": "reviewer-1", "independent_review_approved": True,
                "approved": True,
            },
        }
        with self.assertRaises(ValueError):
            validate(report)


if __name__ == "__main__":
    unittest.main()
