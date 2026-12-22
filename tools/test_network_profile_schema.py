#!/usr/bin/env python3
"""Tests for strict draft network-profile JSON parsing and schema checks."""
from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from validate_network_profile_schema import (
    DEFAULT_SCHEMA,
    reject_duplicate_keys,
    validate_schema,
)


class NetworkProfileSchemaTests(unittest.TestCase):
    def test_checked_in_schema_is_valid_draft_2020_12(self):
        schema = validate_schema(DEFAULT_SCHEMA)
        self.assertEqual(
            schema["$schema"],
            "https://json-schema.org/draft/2020-12/schema",
        )

    def test_duplicate_object_keys_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "duplicate JSON object key"):
            json.loads('{"network":"regtest","network":"mainnet"}',
                       object_pairs_hook=reject_duplicate_keys)

    def test_unknown_top_level_fields_are_rejected(self):
        from jsonschema import Draft202012Validator

        schema = validate_schema(DEFAULT_SCHEMA)
        errors = list(Draft202012Validator(schema).iter_errors({"unexpected": True}))
        self.assertTrue(errors)
        self.assertTrue(any("Additional properties" in error.message for error in errors))


if __name__ == "__main__":
    unittest.main()
