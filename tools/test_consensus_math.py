#!/usr/bin/env python3
"""Tests for independent v1 consensus arithmetic vectors."""
from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify_consensus_math import verify, block_work, retarget, MAX_U256


class ConsensusMathTests(unittest.TestCase):
    def test_independent_vectors(self):
        verify()

    def test_invalid_pow_target_is_rejected(self):
        with self.assertRaises(ValueError):
            block_work(0, MAX_U256)

    def test_retarget_above_limit_is_capped(self):
        self.assertEqual(retarget(1000, 483840, 3000), 3000)


if __name__ == "__main__":
    unittest.main()
