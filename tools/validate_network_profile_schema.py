#!/usr/bin/env python3
"""Validate the draft network-profile JSON Schema and optional profile files.

This is structural draft validation only; it does not canonicalize profiles,
verify consensus vectors, or make an unresolved profile production-loadable.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys

from jsonschema import Draft202012Validator


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SCHEMA = ROOT / "schemas" / "network-profile-v2-draft.schema.json"


def reject_duplicate_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON object key: {key}")
        result[key] = value
    return result


def load_json(path: Path):
    return json.loads(
        path.read_text(encoding="utf-8"),
        object_pairs_hook=reject_duplicate_keys,
    )


def validate_schema(schema_path: Path) -> dict:
    schema = load_json(schema_path)
    Draft202012Validator.check_schema(schema)
    return schema


def validate_profile(schema: dict, profile_path: Path) -> None:
    profile = load_json(profile_path)
    validator = Draft202012Validator(schema)
    errors = sorted(validator.iter_errors(profile), key=lambda error: list(map(str, error.absolute_path)))
    if errors:
        details = []
        for error in errors:
            location = ".".join(str(part) for part in error.absolute_path) or "<root>"
            details.append(f"{location}: {error.message}")
        raise ValueError(f"{profile_path}: " + "; ".join(details))
    validate_unresolved_inventory(profile)


def validate_unresolved_inventory(profile: dict) -> None:
    """Require an exact inventory of null draft values and known metadata gates."""
    metadata_gates = {
        "canonical_schema_v2_mapping_and_field_order",
        "profile_fingerprint",
    }
    null_paths = set()

    def visit(value, path=""):
        if isinstance(value, dict):
            for key, child in value.items():
                if key == "unresolved_fields":
                    continue
                visit(child, f"{path}.{key}" if path else key)
        elif isinstance(value, list):
            for index, child in enumerate(value):
                visit(child, f"{path}.{index}")
        elif value is None:
            null_paths.add(path)

    visit(profile)
    unresolved = profile.get("unresolved_fields")
    if not isinstance(unresolved, list) or any(not isinstance(item, str) for item in unresolved):
        raise ValueError("unresolved_fields must be an array of dotted-path strings")
    if unresolved != sorted(set(unresolved)):
        raise ValueError("unresolved_fields must be unique and lexicographically sorted")

    listed = set(unresolved)
    missing = sorted(null_paths - listed)
    stale = sorted(listed - null_paths - metadata_gates)
    if missing or stale:
        details = []
        if missing:
            details.append("null fields missing from unresolved_fields: " + ", ".join(missing))
        if stale:
            details.append("unresolved entries without null fields or recognized metadata gates: " + ", ".join(stale))
        raise ValueError("; ".join(details))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--schema", type=Path, default=DEFAULT_SCHEMA)
    parser.add_argument("profiles", nargs="*", type=Path)
    args = parser.parse_args(argv)
    try:
        schema = validate_schema(args.schema)
        print(f"OK: JSON Schema Draft 2020-12 is valid: {args.schema}")
        for profile_path in args.profiles:
            validate_profile(schema, profile_path)
            print(f"OK: structurally valid draft profile: {profile_path}")
    except (OSError, json.JSONDecodeError, ValueError) as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
