#!/usr/bin/env python3
"""Exact integer calculator for a 60-second initial RandomX target.

Input is a measured sustained RandomX full-memory hashrate in hashes/second.
No floating-point arithmetic is used. This computes the target implied by the
one-reference-machine calibration convention; it does not select or approve
hardware, benchmark evidence, or a network target.
"""
from __future__ import annotations

import argparse
from fractions import Fraction

SPACE = 1 << 256
MAX_TARGET = SPACE - 1
TARGET_SPACING_SECONDS = 60


def calculate_target(hashes_per_second: Fraction) -> tuple[int, Fraction]:
    if hashes_per_second <= 0:
        raise ValueError("hashrate must be positive")
    # E[hashes] = 2^256 / (target + 1); set E[seconds] to 60.
    target_plus_one = Fraction(SPACE, 1) / (
        hashes_per_second * TARGET_SPACING_SECONDS
    )
    target = target_plus_one.numerator // target_plus_one.denominator - 1
    target = min(MAX_TARGET, target)
    if target <= 0:
        raise ValueError("measured hashrate is too high for a nonzero 256-bit target")
    expected_seconds = Fraction(SPACE, (target + 1)) / hashes_per_second
    return target, expected_seconds


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "hashes_per_second",
        help="measured sustained full-memory hashes/second; decimal or rational",
    )
    args = parser.parse_args()
    rate = Fraction(args.hashes_per_second)
    target, expected_seconds = calculate_target(rate)
    print(f"hashes_per_second={rate}")
    print(f"target_hex={target:064x}")
    print(f"target_decimal={target}")
    print(f"expected_interval_seconds={float(expected_seconds):.12f}")
    print("policy=60-second expected interval; target = floor(2^256/(rate*60)) - 1")
    print("status=calculation only; benchmark evidence and owner approval remain required")


if __name__ == "__main__":
    main()
