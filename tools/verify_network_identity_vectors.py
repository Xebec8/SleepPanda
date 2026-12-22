#!/usr/bin/env python3
"""Independently verify deterministic v1 network/genesis pre-RandomX vectors.

Uses only Python's standard library. This deliberately does not claim to verify
RandomX digests, mined nonces, block IDs, or production profile fingerprints.
Run from the repository root:
    python3 tools/verify_network_identity_vectors.py
"""
from __future__ import annotations

import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NETWORKS = ("mainnet", "testnet", "regtest")
GENESIS_TIMESTAMPS = {
    "mainnet": 1_798_761_600,
    "testnet": 1_798_761_601,
    "regtest": 1_798_761_602,
}
EXPECTED_UNRESOLVED = {
    "mainnet": [
        "genesis_header.target (mainnet/testnet only)",
        "genesis_header.nonce",
        "genesis_header.serialized_header",
        "genesis_header.randomx_digest",
        "genesis_header.block_id",
        "consensus.proof_of_work.network_pow_limit (mainnet/testnet only)",
    ],
    "testnet": [
        "genesis_header.target (mainnet/testnet only)",
        "genesis_header.nonce",
        "genesis_header.serialized_header",
        "genesis_header.randomx_digest",
        "genesis_header.block_id",
        "consensus.proof_of_work.network_pow_limit (mainnet/testnet only)",
    ],
    "regtest": [
        "consensus.header.field_encoding",
        "consensus.header.pow_digest_byte_order",
        "consensus.proof_of_work.header_input",
        "consensus.proof_of_work.ordinary_key_schedule.branch_selection",
        "consensus.proof_of_work.ordinary_key_schedule.preactivation_key",
        "consensus.proof_of_work.execution_modes",
        "consensus.proof_of_work.failure_policy",
        "consensus.proof_of_work.target_comparison",
        "consensus.proof_of_work.genesis_nonce_search",
        "consensus.difficulty",
        "consensus.timestamps",
        "consensus.transactions",
        "consensus.coinbase",
        "consensus.issuance",
        "consensus.fork_choice",
        "consensus.resource_limits",
        "consensus.activation",
        "canonical_schema_v2_mapping_and_field_order",
        "profile_fingerprint",
    ],
}
ZERO32 = bytes(32)
GENESIS_TXID_DOMAIN = b"SleepPanda/TxId/v1\0"
GENESIS_KEY_DOMAIN = b"SleepPanda/RandomX/genesis-key/v1\0"
GENESIS_TX_HEX = (
    "010000000100000000000000000000000000000000000000000000000000000000000000"
    "00000000ffffffff00000000ffffffff010000000000000000000000010000006a00000000"
)
NETWORK_ID_DOMAIN = b"SleepPanda/network-id/v1\0"
P2P_MAGIC_DOMAIN = b"SleepPanda/p2p-magic/v1\0"


def reject_duplicate_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON object key: {key}")
        result[key] = value
    return result


def assert_exact_keys(value: dict, expected: set[str], where: str) -> None:
    assert isinstance(value, dict), where + ": expected JSON object"
    assert set(value) == expected, where + ": missing or unknown fields"


def sha256(data: bytes) -> bytes:
    return hashlib.sha256(data).digest()


def read_u32(data: bytes, offset: int) -> tuple[int, int]:
    end = offset + 4
    if end > len(data):
        raise ValueError("truncated u32")
    return int.from_bytes(data[offset:end], "little"), end


def unsigned_transaction_encoding(serialized: bytes) -> bytes:
    """Remove each input's fixed-width unlocking-data length and bytes."""
    if len(serialized) < 4:
        raise ValueError("truncated transaction version")
    out = bytearray(serialized[:4])
    offset = 4
    input_count, offset = read_u32(serialized, offset)
    out += input_count.to_bytes(4, "little")
    for _ in range(input_count):
        if offset + 36 > len(serialized):
            raise ValueError("truncated input outpoint")
        out += serialized[offset:offset + 36]
        offset += 36
        script_length, offset = read_u32(serialized, offset)
        if offset + script_length + 4 > len(serialized):
            raise ValueError("truncated input unlocking data or sequence")
        offset += script_length
        out += serialized[offset:offset + 4]
        offset += 4
    output_count, offset = read_u32(serialized, offset)
    out += output_count.to_bytes(4, "little")
    for _ in range(output_count):
        if offset + 8 > len(serialized):
            raise ValueError("truncated output value")
        out += serialized[offset:offset + 8]
        offset += 8
        script_length, offset = read_u32(serialized, offset)
        out += script_length.to_bytes(4, "little")
        if offset + script_length > len(serialized):
            raise ValueError("truncated output script")
        out += serialized[offset:offset + script_length]
        offset += script_length
    if offset + 4 != len(serialized):
        raise ValueError("trailing or missing transaction bytes")
    out += serialized[offset:offset + 4]
    return bytes(out)

def verify(network: str) -> None:
    path = ROOT / "networks" / network / "genesis-v1.json"
    manifest = json.loads(
        path.read_text(encoding="utf-8"), object_pairs_hook=reject_duplicate_keys
    )
    identity = manifest["network_identity"]
    consensus = manifest["consensus"]
    pow_profile = consensus["proof_of_work"]
    tx = manifest["genesis_transaction"]

    assert_exact_keys(
        manifest,
        {"schema_version", "profile_version", "network", "status", "network_identity", "consensus", "genesis_transaction", "genesis_header", "unresolved_fields"},
        network + " manifest",
    )
    assert_exact_keys(identity, {"signing_network_id", "p2p_magic"}, network + " network_identity")
    assert_exact_keys(
        consensus,
        {"header_version", "genesis_height", "genesis_timestamp_unix_seconds", "previous_block_id", "header_length_bytes", "block_identifier", "proof_of_work", "ordinary_randomx_key_schedule"},
        network + " consensus",
    )
    assert_exact_keys(
        pow_profile,
        {"algorithm", "upstream_commit", "genesis_key_derivation", "target", "target_policy", "network_pow_limit"},
        network + " proof_of_work",
    )
    assert_exact_keys(
        tx,
        {"count", "version", "serialized_transaction_hex", "txid", "structure"},
        network + " genesis_transaction",
    )
    assert_exact_keys(
        manifest["genesis_header"],
        {"serialized_header", "merkle_root", "target", "nonce", "randomx_digest", "block_id"},
        network + " genesis_header",
    )
    for field in ("schema_version",):
        assert type(manifest[field]) is int, network + ": schema version must be integer"
    for field in ("header_version", "genesis_height", "genesis_timestamp_unix_seconds", "header_length_bytes"):
        assert type(consensus[field]) is int, network + ": " + field + " must be integer"
    assert type(tx["count"]) is int and type(tx["version"]) is int
    assert type(manifest["unresolved_fields"]) is list
    assert manifest["schema_version"] == 1, network + ": unsupported draft schema version"
    assert manifest["profile_version"] == "v1", network + ": profile version mismatch"
    assert manifest["network"] == network, network + ": manifest network name mismatch"
    assert manifest["status"] == "draft", network + ": unresolved profile must remain non-production"
    assert consensus["header_version"] == 1, network + ": header version mismatch"
    assert consensus["genesis_height"] == 0, network + ": genesis height mismatch"
    assert consensus["genesis_timestamp_unix_seconds"] == GENESIS_TIMESTAMPS[network], (
        network + ": fixed genesis timestamp mismatch"
    )
    assert consensus["previous_block_id"] == "00" * 32, network + ": genesis parent must be zero"
    assert consensus["header_length_bytes"] == 116, network + ": header length mismatch"
    assert consensus["block_identifier"] == (
        "RandomX digest of exact serialized header bytes; stored in natural byte order"
    ), network + ": block identifier policy mismatch"
    assert pow_profile["algorithm"] == "RandomX v2.0.1"
    schedule = consensus["ordinary_randomx_key_schedule"]
    assert schedule == {
        "epoch_length_blocks": 2048,
        "activation_lag_blocks": 64,
        "key": "raw 32-byte scheduled ancestor block ID on candidate parent branch",
    }, network + ": ordinary RandomX key schedule mismatch"
    assert manifest["unresolved_fields"] == EXPECTED_UNRESOLVED[network], (
        network + ": unresolved-field inventory mismatch"
    )
    if network == "regtest":
        maximum_target = "ff" * 32
        assert pow_profile["target"] == maximum_target
        assert pow_profile["network_pow_limit"] == maximum_target
        assert pow_profile["target_policy"] == "maximum uint256 target; regtest only"
        assert manifest["genesis_header"]["target"] == maximum_target
    else:
        assert pow_profile["target"] is None, network + ": benchmark target must remain unresolved"
        assert pow_profile["network_pow_limit"] is None, network + ": PoW limit must remain unresolved"
        assert pow_profile["target_policy"] == (
            "benchmark-calibrated for 60-second blocks; numeric target and network PoW limit unresolved"
        )
        assert manifest["genesis_header"]["target"] is None
        assert manifest["genesis_header"]["serialized_header"] is None
        assert manifest["genesis_header"]["nonce"] is None
        assert manifest["genesis_header"]["randomx_digest"] is None
        assert manifest["genesis_header"]["block_id"] is None

    expected_network_id = sha256(NETWORK_ID_DOMAIN + network.encode("ascii"))[:16].hex()
    expected_magic = sha256(P2P_MAGIC_DOMAIN + network.encode("ascii"))[:4].hex()
    assert identity["signing_network_id"] == expected_network_id, network + ": signing ID mismatch"
    assert identity["p2p_magic"] == expected_magic, network + ": P2P magic mismatch"

    assert tx["count"] == 1, network + ": genesis transaction count mismatch"
    assert tx["version"] == 1, network + ": genesis transaction version mismatch"
    assert tx["structure"] == (
        "one null-outpoint input; empty unlocking data; final sequence; "
        "one zero-value OP_RETURN output; lock_time 0"
    ), network + ": genesis transaction structure mismatch"
    assert tx["serialized_transaction_hex"] == GENESIS_TX_HEX, (
        network + ": genesis transaction bytes differ from the approved fixed encoding"
    )
    serialized = bytes.fromhex(tx["serialized_transaction_hex"])
    unsigned = unsigned_transaction_encoding(serialized)
    expected_txid = sha256(GENESIS_TXID_DOMAIN + unsigned).hex()
    assert tx["txid"] == expected_txid, network + ": genesis TxId mismatch"
    assert manifest["genesis_header"]["merkle_root"] == expected_txid, network + ": one-leaf Merkle root mismatch"

    if network == "regtest":
        maximum_target = "ff" * 32
        expected_header = (
            (1).to_bytes(4, "little")
            + bytes(32)
            + bytes.fromhex(expected_txid)
            + GENESIS_TIMESTAMPS[network].to_bytes(8, "little")
            + bytes.fromhex(maximum_target)
            + (0).to_bytes(8, "little")
        )
        assert len(expected_header) == 116
        genesis = manifest["genesis_header"]
        assert genesis["nonce"] == 0
        assert genesis["serialized_header"] == expected_header.hex()
        assert genesis["randomx_digest"] == (
            "f84c3a44f47d14c8e159fed3d42fe486ec9ea3d9e4026e67875443bb1d67ff3b"
        )
        assert genesis["block_id"] == genesis["randomx_digest"]
        assert bytes.fromhex(genesis["randomx_digest"]) <= bytes.fromhex(maximum_target)

    expected_genesis_key = sha256(GENESIS_KEY_DOMAIN + bytes.fromhex(expected_network_id)).hex()
    assert len(bytes.fromhex(expected_genesis_key)) == 32
    assert pow_profile["upstream_commit"] == "aaafe71322df6602c21a5c72937ac284724ae561"
    assert pow_profile["genesis_key_derivation"] == (
        "SHA256(ASCII bytes 'SleepPanda/RandomX/genesis-key/v1' || "
        "0x00 || 16-byte signing_network_id)"
    ), network + ": genesis RandomX key derivation mismatch"

    print(
        f"{network}: OK "
        f"network_id={expected_network_id} "
        f"p2p_magic={expected_magic} "
        f"genesis_txid={expected_txid} "
        f"genesis_randomx_key={expected_genesis_key}"
    )


def main() -> None:
    for network in NETWORKS:
        verify(network)
    print("PASS: network identity, genesis unsigned-transaction TxId, one-leaf Merkle root, and genesis-key derivation.")
    print("REGTEST RANDOMX: digest and nonce are independently cross-checked in CI through the direct upstream C API path.")
    print("STILL OPEN: mainnet/testnet target proofs, six resource limits, canonical profile schema/fingerprint approval.")


if __name__ == "__main__":
    main()
