#!/usr/bin/env python3
"""Canonicalize and fingerprint a SleepPanda network profile v2 manifest.

Draft Regtest fingerprints are development checksums only. This tool does not
verify genesis RandomX/transaction vectors or make a profile production-loadable.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]
DOMAIN = b"SleepPanda/NetworkProfile/v1\x00"
U64_MAX = (1 << 64) - 1
HEX32 = re.compile(r"^[0-9a-f]{64}$")
ORDERS = {
    "root": ("schema_version", "consensus_profile_schema_version", "profile_version", "network", "network_identity", "consensus", "genesis_transaction", "genesis_header"),
    "network_identity": ("signing_network_id", "p2p_magic"),
    "consensus": ("genesis_context", "header", "proof_of_work", "difficulty", "timestamps", "transactions", "coinbase", "issuance", "fork_choice", "resource_limits", "activation"),
    "genesis_context": ("height", "timestamp_unix_seconds", "previous_block_id"),
    "header": ("version", "serialized_length_bytes", "field_encoding", "block_identifier", "pow_digest_byte_order"),
    "proof_of_work": ("algorithm", "upstream_commit", "header_input", "genesis_key_derivation", "ordinary_key_schedule", "execution_modes", "failure_policy", "target_comparison", "initial_target", "network_pow_limit", "target_policy", "genesis_nonce_search"),
    "ordinary_key_schedule": ("epoch_length_blocks", "activation_lag_blocks", "key", "branch_selection", "preactivation_key"),
    "difficulty": ("retarget_interval_blocks", "target_spacing_seconds", "target_timespan_seconds", "clamp_min_seconds", "clamp_max_seconds", "first_retarget_height", "sampled_parent_height", "sampled_ancestor_height", "arithmetic", "zero_result", "early_history", "missing_history", "branch_selection", "sample_timestamp_order"),
    "timestamps": ("median_time_past_window_blocks", "median_comparison", "future_time_allowance_seconds", "ancestry"),
    "transactions": ("txid_domain", "authid_domain", "pubkey_hash_domain", "merkle_rule", "ordinary_version", "lock_time", "sequence", "reserved_null_outpoint", "same_block_dependencies", "duplicate_inputs", "spend_template", "signature_message", "unknown_scripts"),
    "coinbase": ("position", "input_count", "unlocking_data", "maturity_blocks", "extra_nonce_output_index", "extra_nonce_initial_value", "extra_nonce_script", "utxo_accounting", "rollover", "genesis_exception"),
    "issuance": ("atomic_units_per_coin", "initial_subsidy_atomic_units", "initial_tranche_atomic_units", "later_subsidy_atomic_units", "lifetime_cap_atomic_units", "truncation", "genesis_issuance", "first_subsidy_height", "fees", "reward_limit"),
    "fork_choice": ("work_formula", "cumulative_work", "candidate_validity", "equal_work_tiebreak"),
    "resource_limits": ("max_block_bytes", "max_transaction_bytes", "max_transactions_per_block", "max_inputs_per_transaction", "max_outputs_per_transaction", "max_coinbase_transaction_bytes", "max_locking_script_bytes", "max_unlocking_data_bytes", "coinbase_unlocking_data_bytes"),
    "activation": ("v1_activation", "future_deployments", "transition_branch", "unknown_versions", "peer_rule_selection", "storage_schema_identifier"),
    "genesis_transaction": ("count", "version", "serialized_transaction_hex", "txid", "structure"),
    "genesis_header": ("serialized_header", "merkle_root", "nonce", "randomx_digest", "block_id"),
}

def reject_duplicate_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON object key: {key}")
        result[key] = value
    return result

def reject_constant(value):
    raise ValueError(f"non-finite JSON number is forbidden: {value}")

def ordered(value, name="root"):
    if isinstance(value, dict):
        keys = ORDERS[name]
        if set(value) != set(keys):
            missing = sorted(set(keys) - set(value))
            extra = sorted(set(value) - set(keys))
            raise ValueError(f"{name}: missing keys={missing}; unknown keys={extra}")
        return {key: ordered(value[key], key if key in ORDERS else "") for key in keys}
    if isinstance(value, list):
        raise ValueError("arrays are not permitted in canonical profile values")
    if value is None or isinstance(value, float) or isinstance(value, bool):
        raise ValueError("null, floating-point, and boolean values are forbidden")
    if isinstance(value, int):
        if value < 0 or value > U64_MAX:
            raise ValueError(f"integer outside unsigned u64 range: {value}")
    elif not isinstance(value, str):
        raise ValueError(f"unsupported canonical value type: {type(value).__name__}")
    return value

def require_hex(value, label, size):
    if not isinstance(value, str) or len(value) != size * 2 or not re.fullmatch(r"[0-9a-f]+", value):
        raise ValueError(f"{label} must be exactly {size} bytes of lowercase hex")

def validate_profile(profile, allow_draft_regtest):
    if not isinstance(profile, dict):
        raise ValueError("profile root must be an object")
    schema_path = ROOT / "schemas" / "network-profile-v2-draft.schema.json"
    schema = json.loads(schema_path.read_text(encoding="utf-8"), object_pairs_hook=reject_duplicate_keys)
    schema_errors = sorted(Draft202012Validator(schema).iter_errors(profile), key=lambda error: list(map(str, error.absolute_path)))
    if schema_errors:
        first = schema_errors[0]
        location = ".".join(str(part) for part in first.absolute_path) or "<root>"
        raise ValueError(f"profile schema violation at {location}: {first.message}")
    fixed_identifiers = {
        ("consensus", "header", "field_encoding"): "header-fields-v1-le-target-be",
        ("consensus", "header", "block_identifier"): "randomx-header-digest-v1",
        ("consensus", "header", "pow_digest_byte_order"): "unsigned-big-endian-v1",
        ("consensus", "proof_of_work", "header_input"): "canonical-116-byte-header-v1",
        ("consensus", "proof_of_work", "genesis_key_derivation"): "sha256-network-signing-id-v1",
        ("consensus", "proof_of_work", "ordinary_key_schedule", "key"): "scheduled-ancestor-block-id-v1",
        ("consensus", "proof_of_work", "ordinary_key_schedule", "branch_selection"): "candidate-parent-branch-v1",
        ("consensus", "proof_of_work", "ordinary_key_schedule", "preactivation_key"): "genesis-derived-key-v1",
        ("consensus", "proof_of_work", "execution_modes"): "light-full-byte-identical-v1",
        ("consensus", "proof_of_work", "failure_policy"): "validation-error-no-fallback-v1",
        ("consensus", "proof_of_work", "target_comparison"): "digest-le-target-unsigned-be-v1",
        ("consensus", "proof_of_work", "genesis_nonce_search"): "ascending-u64-first-match-no-wrap-v1",
        ("consensus", "difficulty", "sampled_parent_height"): "candidate-height-minus-one-v1",
        ("consensus", "difficulty", "sampled_ancestor_height"): "boundary-minus-interval-v1",
        ("consensus", "difficulty", "arithmetic"): "integer-floor-multiply-divide-v1",
        ("consensus", "difficulty", "zero_result"): "reject-v1",
        ("consensus", "difficulty", "early_history"): "no-early-retarget-v1",
        ("consensus", "difficulty", "missing_history"): "reject-missing-ancestor-v1",
        ("consensus", "difficulty", "branch_selection"): "candidate-parent-branch-v1",
        ("consensus", "difficulty", "sample_timestamp_order"): "adjacent-nondecreasing-v1",
        ("consensus", "timestamps", "median_comparison"): "candidate-strictly-greater-v1",
        ("consensus", "timestamps", "ancestry"): "candidate-parent-branch-v1",
        ("consensus", "transactions", "txid_domain"): "txid-domain-v1",
        ("consensus", "transactions", "authid_domain"): "authid-domain-v1",
        ("consensus", "transactions", "pubkey_hash_domain"): "pubkeyhash-domain-v1",
        ("consensus", "transactions", "merkle_rule"): "merkle-node-domain-odd-duplicate-single-leaf-v1",
        ("consensus", "transactions", "reserved_null_outpoint"): "coinbase-only-v1",
        ("consensus", "transactions", "same_block_dependencies"): "earlier-transaction-outputs-only-v1",
        ("consensus", "transactions", "duplicate_inputs"): "reject-v1",
        ("consensus", "transactions", "spend_template"): "single-ed25519-v1",
        ("consensus", "transactions", "signature_message"): "network-bound-sighash-all-v1",
        ("consensus", "transactions", "unknown_scripts"): "fail-closed-v1",
        ("consensus", "coinbase", "unlocking_data"): "empty-v1",
        ("consensus", "coinbase", "extra_nonce_script"): "op-return-spnd-cbextra-v1-u64le",
        ("consensus", "coinbase", "utxo_accounting"): "commitment-output-unspendable-excluded-v1",
        ("consensus", "coinbase", "rollover"): "checked-u64-after-header-nonce-exhaustion-retire-job-v1",
        ("consensus", "coinbase", "genesis_exception"): "single-zero-value-op-return-output-v1",
        ("consensus", "issuance", "truncation"): "remaining-cap-exact-v1",
        ("consensus", "issuance", "genesis_issuance"): "zero-v1",
        ("consensus", "issuance", "fees"): "transferred-value-not-new-issuance-v1",
        ("consensus", "issuance", "reward_limit"): "subsidy-plus-valid-fees-v1",
        ("consensus", "fork_choice", "work_formula"): "target-derived-integer-work-v1",
        ("consensus", "fork_choice", "cumulative_work"): "checked-exact-sum-no-wrap-v1",
        ("consensus", "fork_choice", "candidate_validity"): "contextual-validity-required-v1",
        ("consensus", "fork_choice", "equal_work_tiebreak"): "local-policy-non-consensus-v1",
        ("consensus", "activation", "future_deployments"): "network-specific-fixed-height-reviewed-v1",
        ("consensus", "activation", "transition_branch"): "candidate-parent-branch-v1",
        ("consensus", "activation", "unknown_versions"): "reject-v1",
        ("consensus", "activation", "peer_rule_selection"): "local-consensus-only-v1",
        ("consensus", "activation", "storage_schema_identifier"): "spnd-chainstate-v1",
        ("genesis_transaction", "structure"): "single-zero-value-op-return-output-v1",
    }
    for path, expected in fixed_identifiers.items():
        actual = profile
        for part in path:
            actual = actual[part]
        if actual != expected:
            raise ValueError(f"{'.'.join(path)} must equal approved identifier {expected!r}")
    allowed_source = set(ORDERS["root"]) | {"status", "unresolved_fields", "profile_fingerprint"}
    extra = set(profile) - allowed_source
    required = set(ORDERS["root"]) | {"status", "unresolved_fields"}
    missing = required - set(profile)
    if extra or missing:
        raise ValueError(f"manifest metadata/envelope mismatch: missing={sorted(missing)}, unknown={sorted(extra)}")
    unresolved = profile["unresolved_fields"]
    if not isinstance(unresolved, list) or any(not isinstance(item, str) for item in unresolved):
        raise ValueError("unresolved_fields must be an array of strings")
    if unresolved != sorted(set(unresolved)):
        raise ValueError("unresolved_fields must be unique and sorted")
    draft_ok = allow_draft_regtest and profile["network"] == "regtest" and profile["status"] == "draft" and unresolved == ["profile_fingerprint"]
    if profile["status"] != "approved" and not draft_ok:
        raise ValueError("draft profile refused; only explicit --allow-draft-regtest is permitted")
    if profile["status"] == "approved" and unresolved:
        raise ValueError(f"approved profile cannot contain unresolved fields: {unresolved}")
    if unresolved and not draft_ok:
        raise ValueError(f"unresolved profile fields prevent fingerprinting: {unresolved}")
    if profile["network"] in ("mainnet", "testnet") and profile["status"] != "approved":
        raise ValueError("mainnet/testnet draft profiles are never eligible for draft fingerprinting")
    expected_target_policy = {
        "regtest": "max-uint256-v1",
        "mainnet": "benchmark-60s-v1",
        "testnet": "benchmark-60s-v1",
    }[profile["network"]]
    if profile["consensus"]["proof_of_work"]["target_policy"] != expected_target_policy:
        raise ValueError(f"{profile['network']} target_policy must equal {expected_target_policy!r}")
    c = profile["consensus"]
    require_hex(c["genesis_context"]["previous_block_id"], "genesis previous_block_id", 32)
    require_hex(c["proof_of_work"]["initial_target"], "initial_target", 32)
    require_hex(c["proof_of_work"]["network_pow_limit"], "network_pow_limit", 32)
    gh = profile["genesis_header"]
    require_hex(gh["serialized_header"], "serialized_header", 116)
    require_hex(gh["merkle_root"], "merkle_root", 32)
    require_hex(profile["genesis_transaction"]["txid"], "genesis transaction txid", 32)
    transaction_bytes = bytes.fromhex(profile["genesis_transaction"]["serialized_transaction_hex"])
    if len(transaction_bytes) < 10 or int.from_bytes(transaction_bytes[:4], "little") != profile["genesis_transaction"]["version"]:
        raise ValueError("serialized genesis transaction version/length mismatch")
    if gh["merkle_root"] != profile["genesis_transaction"]["txid"]:
        raise ValueError("single-transaction genesis Merkle root must equal declared transaction txid")
    require_hex(gh["randomx_digest"], "randomx_digest", 32)
    require_hex(gh["block_id"], "block_id", 32)
    if gh["target"] != c["proof_of_work"]["initial_target"]:
        raise ValueError("derived genesis_header.target differs from authoritative initial_target")
    header = bytes.fromhex(gh["serialized_header"])
    if int.from_bytes(header[0:4], "little") != c["header"]["version"]:
        raise ValueError("serialized genesis header version mismatch")
    if header[4:36].hex() != c["genesis_context"]["previous_block_id"]:
        raise ValueError("serialized genesis header previous block ID mismatch")
    if header[36:68].hex() != gh["merkle_root"]:
        raise ValueError("serialized genesis header Merkle root mismatch")
    if int.from_bytes(header[68:76], "little") != c["genesis_context"]["timestamp_unix_seconds"]:
        raise ValueError("serialized genesis header timestamp mismatch")
    if header[76:108].hex() != c["proof_of_work"]["initial_target"]:
        raise ValueError("serialized genesis header target mismatch")
    if int.from_bytes(header[108:116], "little") != gh["nonce"]:
        raise ValueError("serialized genesis header nonce mismatch")
    if gh["block_id"] != gh["randomx_digest"]:
        raise ValueError("v1 genesis block_id must equal RandomX digest")

    if profile["status"] == "approved":
        if unresolved:
            raise ValueError(f"approved profile cannot contain unresolved fields: {unresolved}")
        supplied_fingerprint = profile.get("profile_fingerprint")
        if not isinstance(supplied_fingerprint, str) or not HEX32.fullmatch(supplied_fingerprint):
            raise ValueError("approved profile requires a 32-byte lowercase profile_fingerprint")
        expected_fingerprint = hashlib.sha256(DOMAIN + canonical_bytes(profile)).hexdigest()
        if supplied_fingerprint != expected_fingerprint:
            raise ValueError("approved profile_fingerprint does not match canonical profile bytes")

def canonical_bytes(profile):
    source = {key: value for key, value in profile.items() if key in ORDERS["root"]}
    source["genesis_header"] = {key: value for key, value in source["genesis_header"].items() if key != "target"}
    ordered_profile = ordered(source)
    return json.dumps(ordered_profile, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode("utf-8")

def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", nargs="?", type=Path, default=ROOT / "networks/regtest/profile-v2-draft.json")
    parser.add_argument("--allow-draft-regtest", action="store_true", help="compute a development-only checksum for the Regtest draft")
    args = parser.parse_args(argv)
    try:
        profile = json.loads(args.profile.read_text(encoding="utf-8"), object_pairs_hook=reject_duplicate_keys, parse_constant=reject_constant)
        validate_profile(profile, args.allow_draft_regtest)
        data = canonical_bytes(profile)
        fingerprint = hashlib.sha256(DOMAIN + data).hexdigest()
        print(data.decode("utf-8"))
        print(f"fingerprint: {fingerprint}")
        print("classification: development-only Regtest draft checksum" if profile["status"] == "draft" else "classification: profile checksum; loadability requires independent vector and runtime checks")
    except (OSError, json.JSONDecodeError, ValueError, KeyError) as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
