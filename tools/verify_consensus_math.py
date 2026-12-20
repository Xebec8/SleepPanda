#!/usr/bin/env python3
"""Independent arbitrary-precision checks for approved v1 consensus math.

This deliberately uses Python integers rather than the Rust U256 limb code.
It checks the normative formulas and fixed boundary constants; it does not
implement RandomX or claim that launch-only values are finalized.
"""
from __future__ import annotations

SPACE = 1 << 256
MAX_U256 = SPACE - 1
RETARGET_INTERVAL = 2016
TARGET_SPACING = 60
TARGET_TIMESPAN = RETARGET_INTERVAL * TARGET_SPACING
MIN_TIMESPAN = TARGET_TIMESPAN // 4
MAX_TIMESPAN = TARGET_TIMESPAN * 4


def block_work(target: int, pow_limit: int) -> int:
    if target <= 0 or target > pow_limit or pow_limit <= 0:
        raise ValueError("invalid proof-of-work target")
    return SPACE // (target + 1)


def retarget(old_target: int, elapsed: int, pow_limit: int) -> int:
    if old_target <= 0 or old_target > pow_limit or pow_limit <= 0:
        raise ValueError("invalid old target or PoW limit")
    clamped = min(MAX_TIMESPAN, max(MIN_TIMESPAN, elapsed))
    candidate = (old_target * clamped) // TARGET_TIMESPAN
    if candidate == 0:
        raise ValueError("retarget result is zero")
    return min(candidate, pow_limit)


def retarget_start_height(candidate_height: int) -> int | None:
    if candidate_height == 0 or candidate_height % RETARGET_INTERVAL:
        return None
    return candidate_height - RETARGET_INTERVAL


def median_time_past(ancestor_timestamps: list[int]) -> int:
    if not ancestor_timestamps:
        raise ValueError("timestamp history cannot be empty")
    values = sorted(ancestor_timestamps[-11:])
    return values[len(values) // 2]


def candidate_timestamp_valid(candidate: int, ancestors: list[int], adjusted_now: int) -> bool:
    return candidate > median_time_past(ancestors) and candidate <= adjusted_now + 7200


def verify() -> None:
    assert TARGET_TIMESPAN == 120_960
    assert MIN_TIMESPAN == 30_240
    assert MAX_TIMESPAN == 483_840

    # Per-block work vectors from the normative floor(2^256/(target+1)).
    assert block_work(MAX_U256, MAX_U256) == 1
    assert block_work((1 << 255) - 1, MAX_U256) == 2
    assert block_work((1 << 254) - 1, MAX_U256) == 4
    assert block_work(1, MAX_U256) == (1 << 255)

    # Clamp, floor, cap, and zero-result behavior.
    assert retarget(1000, 1, MAX_U256) == 250
    assert retarget(1000, TARGET_TIMESPAN, MAX_U256) == 1000
    assert retarget(1000, MAX_TIMESPAN * 2, MAX_U256) == 4000
    assert retarget(1000, MAX_TIMESPAN, 3000) == 3000
    try:
        retarget(1, 1, MAX_U256)
    except ValueError as error:
        assert str(error) == "retarget result is zero"
    else:
        raise AssertionError("zero retarget result must be rejected")

    # Option A: candidate 2016 samples parent 2015 and ancestor 0.
    assert retarget_start_height(2015) is None
    assert retarget_start_height(2016) == 0
    assert retarget_start_height(4032) == 2016

    # MTP is strict and uses up to the last 11 branch-local ancestors.
    history = list(range(100, 111))
    assert median_time_past(history) == 105
    assert candidate_timestamp_valid(106, history, 1000)
    assert not candidate_timestamp_valid(105, history, 1000)
    assert not candidate_timestamp_valid(8201, history, 1000)

    print("PASS: arbitrary-precision PoW work, target retarget, Option A boundaries, and timestamp rules.")


if __name__ == "__main__":
    verify()
