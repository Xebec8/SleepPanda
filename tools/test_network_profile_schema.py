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
    validate_unresolved_inventory,
)


class NetworkProfileSchemaTests(unittest.TestCase):
    def test_checked_in_schema_is_valid_draft_2020_12(self):
        schema = validate_schema(DEFAULT_SCHEMA)
        self.assertEqual(
            schema["$schema"],
            "https://json-schema.org/draft/2020-12/schema",
        )

    def test_u64_schema_bound_is_exact(self):
        schema = validate_schema(DEFAULT_SCHEMA)
        self.assertEqual(schema["$defs"]["u64"]["maximum"], 18446744073709551615)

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

    def test_regtest_draft_unresolved_inventory_is_exact(self):
        profile_path = DEFAULT_SCHEMA.parents[1] / "networks" / "regtest" / "profile-v2-draft.json"
        profile = json.loads(profile_path.read_text(encoding="utf-8"))
        validate_unresolved_inventory(profile)

    def test_unlisted_null_field_is_rejected(self):
        profile = {"consensus": {"new_rule": None}, "unresolved_fields": []}
        with self.assertRaisesRegex(ValueError, "null fields missing"):
            validate_unresolved_inventory(profile)

    def test_stale_unresolved_entry_is_rejected(self):
        profile = {"consensus": {}, "unresolved_fields": ["consensus.missing"]}
        with self.assertRaisesRegex(ValueError, "unresolved entries without null"):
            validate_unresolved_inventory(profile)

    def test_unresolved_inventory_must_be_sorted_and_unique(self):
        profile = {"consensus": {}, "unresolved_fields": ["z", "a"]}
        with self.assertRaisesRegex(ValueError, "unique and lexicographically sorted"):
            validate_unresolved_inventory(profile)

    def test_activation_binds_approved_chainstate_schema_identifier(self):
        schema = validate_schema(DEFAULT_SCHEMA)
        activation = schema["properties"]["consensus"]["properties"]["activation"]
        self.assertIn("storage_schema_identifier", activation["required"])
        self.assertEqual(
            activation["properties"]["storage_schema_identifier"],
            {"const": "spnd-chainstate-v1"},
        )
        self.assertNotIn("storage_binding", activation["properties"])


if __name__ == "__main__":
    unittest.main()
