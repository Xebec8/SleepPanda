//! Reproducible v1 genesis RandomX nonce search.
//!
//! Uses the pinned RandomX engine through the same library integration used by
//! consensus validation. For independent verification, compare the emitted
//! 116-byte header and digest with a separately built upstream RandomX tool.
//!
//! Usage:
//!   cargo run --release --bin genesis_miner -- regtest
//!   cargo run --release --bin genesis_miner -- mainnet <64-hex-target> [max_nonce]
//!
//! Mainnet/testnet targets are intentionally required from the caller until
//! the benchmark-derived values are approved. Regtest defaults to uint256 max.

use sha2::{Digest, Sha256};
use std::env;
use std::error::Error;

use sleeppanda_consensus::header::BlockHeader;
use sleeppanda_consensus::randomx::RandomXEngine;

const KEY_DOMAIN: &[u8] = b"SleepPanda/RandomX/genesis-key/v1\0";
const REGTEST_TARGET: [u8; 32] = [0xff; 32];
const MERKLE_ROOT: [u8; 32] = [
    0x82, 0x50, 0x66, 0x7e, 0xe4, 0x38, 0x6f, 0x8f, 0xda, 0xb1, 0xc4, 0xae, 0xb2, 0x04, 0x2b, 0xca,
    0xe0, 0x3a, 0x76, 0x83, 0x4c, 0x5f, 0xc5, 0x1d, 0x85, 0x8b, 0x6a, 0x81, 0x2a, 0x5a, 0xed, 0x3e,
];

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex_32(value: &str) -> Result<[u8; 32], Box<dyn Error>> {
    if value.len() != 64 || !value.is_ascii() {
        return Err("target must be exactly 64 ASCII hex characters".into());
    }
    let mut out = [0u8; 32];
    for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
        let text = std::str::from_utf8(pair)?;
        out[index] = u8::from_str_radix(text, 16)?;
    }
    Ok(out)
}

fn network_parameters(name: &str) -> Result<([u8; 16], u64), Box<dyn Error>> {
    match name {
        "mainnet" => Ok((
            [
                0x1f, 0x05, 0xf4, 0xb2, 0x58, 0x81, 0xdd, 0x13, 0xb2, 0x69, 0xb6, 0x74, 0xda, 0x8e,
                0x32, 0x96,
            ],
            1_798_761_600,
        )),
        "testnet" => Ok((
            [
                0xbd, 0xbe, 0x80, 0x3b, 0xd8, 0x25, 0xdb, 0x69, 0x4a, 0x5b, 0xdd, 0x49, 0x4d, 0x44,
                0x21, 0x4a,
            ],
            1_798_761_601,
        )),
        "regtest" => Ok((
            [
                0xc0, 0x35, 0x07, 0xae, 0xfe, 0xa2, 0x29, 0xae, 0x79, 0x18, 0x48, 0x03, 0xd2, 0x4a,
                0xd8, 0xfa,
            ],
            1_798_761_602,
        )),
        _ => Err("network must be mainnet, testnet, or regtest".into()),
    }
}

fn resolve_target(network: &str, target_arg: Option<&str>) -> Result<[u8; 32], Box<dyn Error>> {
    match target_arg {
        Some(value) => {
            let supplied = decode_hex_32(value)?;
            if network == "regtest" && supplied != REGTEST_TARGET {
                return Err("regtest target is fixed at 32 bytes of ff".into());
            }
            Ok(supplied)
        }
        None if network == "regtest" => Ok(REGTEST_TARGET),
        None => Err("mainnet/testnet require the approved 64-character target hex".into()),
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args.len() > 4 {
        return Err(
            "usage: genesis_miner <mainnet|testnet|regtest> [target_hex] [max_nonce]".into(),
        );
    }
    let network = args[1].as_str();
    let (network_id, timestamp) = network_parameters(network)?;
    let target = resolve_target(network, args.get(2).map(String::as_str))?;
    if target == [0; 32] {
        return Err("genesis target must be nonzero".into());
    }
    let max_nonce = if args.len() == 4 {
        args[3].parse::<u64>()?
    } else {
        u64::MAX
    };

    let mut key_hasher = Sha256::new();
    key_hasher.update(KEY_DOMAIN);
    key_hasher.update(network_id);
    let key = key_hasher.finalize();

    let engine = RandomXEngine::new_fast(&key).map_err(|error| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("RandomX initialization failed: {error:?}"),
        )
    })?;
    let mut header = BlockHeader {
        version: 1,
        previous_block_hash: [0; 32],
        transaction_merkle_root: MERKLE_ROOT,
        timestamp,
        target,
        nonce: 0,
    };

    for nonce in 0..=max_nonce {
        header.nonce = nonce;
        let digest = engine
            .try_hash(&key, &header.serialize())
            .map_err(|error| {
                std::io::Error::new(
                    std::io::ErrorKind::Other,
                    format!("RandomX hash failed: {error:?}"),
                )
            })?;
        if digest <= target {
            println!("network={network}");
            println!("randomx_mode=full-memory");
            println!("timestamp={timestamp}");
            println!("target={}", hex(&target));
            println!("genesis_key={}", hex(&key));
            println!("nonce={nonce}");
            println!("serialized_header={}", hex(&header.serialize()));
            println!("randomx_digest={}", hex(&digest));
            println!("block_id={}", hex(&digest));
            return Ok(());
        }
        if nonce == u64::MAX {
            break;
        }
    }

    Err(
        format!("no valid genesis nonce found through {max_nonce}; fields were not modified")
            .into(),
    )
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regtest_uses_only_the_approved_maximum_target() {
        assert_eq!(resolve_target("regtest", None).unwrap(), [0xff; 32]);
        assert_eq!(
            resolve_target("regtest", Some(&"ff".repeat(32))).unwrap(),
            [0xff; 32]
        );
        assert!(resolve_target("regtest", Some(&"fe".repeat(32))).is_err());
    }

    #[test]
    fn public_network_targets_must_be_explicit() {
        assert!(resolve_target("mainnet", None).is_err());
        assert!(resolve_target("testnet", None).is_err());
        assert_eq!(
            resolve_target("mainnet", Some(&"7f".repeat(32))).unwrap(),
            [0x7f; 32]
        );
    }
}
