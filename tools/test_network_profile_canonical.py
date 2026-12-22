#!/usr/bin/env python3
"""Tests for the canonical network-profile serializer."""
from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from canonicalize_network_profile import (
    DOMAIN,
    canonical_bytes,
    reject_duplicate_keys,
    validate_profile,
)

ROOT = Path(__file__).resolve().parents[1]
PROFILE_PATH = ROOT / "networks" / "regtest" / "profile-v2-draft.json"


class CanonicalNetworkProfileTests(unittest.TestCase):
    def setUp(self):
        self.profile = json.loads(
            PROFILE_PATH.read_text(encoding="utf-8"),
            object_pairs_hook=reject_duplicate_keys,
        )

    def test_regtest_draft_requires_explicit_opt_in(self):
        with self.assertRaisesRegex(ValueError, "draft profile refused"):
            validate_profile(self.profile, False)

    def test_regtest_draft_is_fingerprintable_only_as_dev_checksum(self):
        validate_profile(self.profile, True)
        encoded = canonical_bytes(self.profile)
        self.assertTrue(encoded.startswith(b'{"schema_version":1,"consensus_profile_schema_version":2'))
        self.assertNotIn(b'"status"', encoded)
        self.assertNotIn(b'"unresolved_fields"', encoded)
        self.assertNotIn(b'"profile_fingerprint"', encoded)
        self.assertNotIn(b'"target":', encoded)

    def test_regtest_canonical_profile_fingerprint_known_answer(self):
        import hashlib
        validate_profile(self.profile, True)
        self.assertEqual(
            hashlib.sha256(DOMAIN + canonical_bytes(self.profile)).hexdigest(),
            "9783beb207187e85f2c8f6962a0f86d1626d7280954989a6588b2b7d9f81b2e9",
        )

    def test_approved_profile_requires_matching_fingerprint(self):
        import hashlib
        self.profile["status"] = "approved"
        self.profile["unresolved_fields"] = []
        self.profile["profile_fingerprint"] = hashlib.sha256(
            DOMAIN + canonical_bytes(self.profile)
        ).hexdigest()
        validate_profile(self.profile, False)

        self.profile["profile_fingerprint"] = "00" * 32
        with self.assertRaisesRegex(ValueError, "does not match canonical profile bytes"):
            validate_profile(self.profile, False)

    def test_approved_profile_rejects_unresolved_fields(self):
        import hashlib
        self.profile["status"] = "approved"
        self.profile["profile_fingerprint"] = hashlib.sha256(
            DOMAIN + canonical_bytes(self.profile)
        ).hexdigest()
        with self.assertRaisesRegex(ValueError, "cannot contain unresolved fields"):
            validate_profile(self.profile, False)

    def test_approved_profile_requires_fingerprint(self):
        self.profile["status"] = "approved"
        self.profile["unresolved_fields"] = []
        with self.assertRaisesRegex(ValueError, "requires a 32-byte lowercase profile_fingerprint"):
            validate_profile(self.profile, False)

    def test_network_specific_target_policy_is_frozen(self):
        self.profile["consensus"]["proof_of_work"]["target_policy"] = "benchmark-60s-v1"
        with self.assertRaisesRegex(ValueError, "regtest target_policy"):
            validate_profile(self.profile, True)

    def test_single_transaction_merkle_root_must_equal_genesis_txid(self):
        self.profile["genesis_header"]["merkle_root"] = "00" * 32
        with self.assertRaisesRegex(ValueError, "single-transaction genesis Merkle root"):
            validate_profile(self.profile, True)

    def test_genesis_target_must_match_authoritative_initial_target(self):
        self.profile["genesis_header"]["target"] = "00" * 32
        with self.assertRaisesRegex(ValueError, "derived genesis_header.target"):
            validate_profile(self.profile, True)

    def test_genesis_header_copies_must_match_profile_context(self):
        self.profile["consensus"]["genesis_context"]["timestamp_unix_seconds"] += 1
        with self.assertRaisesRegex(ValueError, "timestamp mismatch"):
            validate_profile(self.profile, True)

    def test_duplicate_json_keys_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "duplicate JSON object key"):
            json.loads('{"network":"regtest","network":"mainnet"}',
                       object_pairs_hook=reject_duplicate_keys)

    def test_domain_separated_sha256_known_answer(self):
        import hashlib
        self.assertEqual(
            hashlib.sha256(DOMAIN + b"{}").hexdigest(),
            "fac6c552f660df5b73a34d784094e57aa2cd2d2dc6199aac51d30d00b93913f0",
        )


if __name__ == "__main__":
    unittest.main()
