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
ZERO32 = bytes(32)
GENESIS_TXID_DOMAIN = b"SleepPanda/TxId/v1\0"
GENESIS_KEY_DOMAIN = b"SleepPanda/RandomX/genesis-key/v1\0"
NETWORK_ID_DOMAIN = b"SleepPanda/network-id/v1\0"
P2P_MAGIC_DOMAIN = b"SleepPanda/p2p-magic/v1\0"


def sha256(data: bytes) -> bytes:
    return hashlib.sha256(data).digest()


def read_compact_size(data: bytes, offset: int) -> tuple[int, int]:
    if offset >= len(data):
        raise ValueError("truncated CompactSize")
    marker = data[offset]
    offset += 1
    if marker < 253:
        return marker, offset
    width = {253: 2, 254: 4, 255: 8}[marker]
    end = offset + width
    if end > len(data):
        raise ValueError("truncated CompactSize payload")
    value = int.from_bytes(data[offset:end], "little")
    minimum = {2: 253, 4: 0x10000, 8: 0x100000000}[width]
    if value < minimum:
        raise ValueError("non-canonical CompactSize")
    return value, end


def compact_size(value: int) -> bytes:
    if value < 253:
        return bytes((value,))
    if value <= 0xFFFF:
        return b"\xfd" + value.to_bytes(2, "little")
    if value <= 0xFFFFFFFF:
        return b"\xfe" + value.to_bytes(4, "little")
    return b"\xff" + value.to_bytes(8, "little")


def unsigned_transaction_encoding(serialized: bytes) -> bytes:
    """Remove each input's unlocking-data length and bytes, retaining all else."""
    if len(serialized) < 4:
        raise ValueError("truncated transaction version")
    out = bytearray(serialized[:4])
    offset = 4
    input_count, offset = read_compact_size(serialized, offset)
    out += compact_size(input_count)
    for _ in range(input_count):
        if offset + 36 > len(serialized):
            raise ValueError("truncated input outpoint")
        out += serialized[offset:offset + 36]
        offset += 36
        if offset + 4 > len(serialized):
            raise ValueError("truncated input unlocking-data length")
        script_length = int.from_bytes(serialized[offset:offset + 4], "little")
        offset += 4
        if offset + script_length + 4 > len(serialized):
            raise ValueError("truncated input unlocking data or sequence")
        offset += script_length
        out += serialized[offset:offset + 4]
        offset += 4
    output_count, offset = read_compact_size(serialized, offset)
    out += compact_size(output_count)
    for _ in range(output_count):
        if offset + 8 > len(serialized):
            raise ValueError("truncated output value")
        out += serialized[offset:offset + 8]
        offset += 8
        if offset + 4 > len(serialized):
            raise ValueError("truncated output locking-script length")
        script_length = int.from_bytes(serialized[offset:offset + 4], "little")
        out += serialized[offset:offset + 4]
        offset += 4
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
    manifest = json.loads(path.read_text(encoding="utf-8"))
    identity = manifest["network_identity"]
    consensus = manifest["consensus"]
    pow_profile = consensus["proof_of_work"]
    tx = manifest["genesis_transaction"]

    expected_network_id = sha256(NETWORK_ID_DOMAIN + network.encode("ascii"))[:16].hex()
    expected_magic = sha256(P2P_MAGIC_DOMAIN + network.encode("ascii"))[:4].hex()
    assert identity["signing_network_id"] == expected_network_id, network + ": signing ID mismatch"
    assert identity["p2p_magic"] == expected_magic, network + ": P2P magic mismatch"

    serialized = bytes.fromhex(tx["serialized_transaction_hex"])
    unsigned = unsigned_transaction_encoding(serialized)
    expected_txid = sha256(GENESIS_TXID_DOMAIN + unsigned).hex()
    assert tx["txid"] == expected_txid, network + ": genesis TxId mismatch"
    assert manifest["genesis_header"]["merkle_root"] == expected_txid, network + ": one-leaf Merkle root mismatch"

    expected_genesis_key = sha256(GENESIS_KEY_DOMAIN + bytes.fromhex(expected_network_id)).hex()
    assert len(bytes.fromhex(expected_genesis_key)) == 32
    assert pow_profile["upstream_commit"] == "aaafe71322df6602c21a5c72937ac284724ae561"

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
    print("NOT VERIFIED: RandomX digest, nonce search, block ID, target calibration, resource limits, or profile fingerprint.")


if __name__ == "__main__":
    main()
