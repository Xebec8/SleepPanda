//! Experimental offline command-line nonce scanner.
//!
//! This binary scans a caller-supplied 116-byte header. It is not connected to
//! a node, does not construct blocks, and does not establish consensus values.

use sleeppanda_consensus::header::{BlockHeader, BLOCK_HEADER_SIZE};
use sleeppanda_consensus::miner::{mine_nonce_range, MinedHeader};
use sleeppanda_consensus::randomx::RandomXEngine;
use std::env;
use std::process::ExitCode;

struct Args {
    key: Vec<u8>,
    header: Vec<u8>,
    pow_limit: [u8; 32],
    attempts: u64,
    fast: bool,
}

fn decode_hex(value: &str, field: &str) -> Result<Vec<u8>, String> {
    if value.is_empty() || value.len() % 2 != 0 {
        return Err(format!(
            "{field} must be non-empty, even-length hexadecimal"
        ));
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let digit = |byte: u8| match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                b'A'..=b'F' => Some(byte - b'A' + 10),
                _ => None,
            };
            let high =
                digit(pair[0]).ok_or_else(|| format!("{field} contains non-hex characters"))?;
            let low =
                digit(pair[1]).ok_or_else(|| format!("{field} contains non-hex characters"))?;
            Ok((high << 4) | low)
        })
        .collect()
}

fn parse_args() -> Result<Args, String> {
    let mut key = None;
    let mut header = None;
    let mut pow_limit = None;
    let mut attempts = None;
    let mut fast = false;
    let mut args = env::args().skip(1);

    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--key-hex" => {
                key = Some(decode_hex(
                    &args.next().ok_or("--key-hex needs a value")?,
                    "key",
                )?)
            }
            "--header-hex" => {
                header = Some(decode_hex(
                    &args.next().ok_or("--header-hex needs a value")?,
                    "header",
                )?)
            }
            "--pow-limit-hex" => {
                pow_limit = Some(decode_hex(
                    &args.next().ok_or("--pow-limit-hex needs a value")?,
                    "PoW limit",
                )?)
            }
            "--attempts" => {
                let value = args.next().ok_or("--attempts needs a value")?;
                attempts = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| "--attempts must be an unsigned integer")?,
                );
            }
            "--fast" => fast = true,
            "--help" | "-h" => {
                return Err(
                    "Usage: spnd-mine --key-hex HEX --header-hex HEX --pow-limit-hex HEX --attempts COUNT [--fast]. Scans a supplied header only; no node connection or block submission. --fast needs roughly 2.1 GiB RAM."
                        .into(),
                )
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let key = key.ok_or("missing --key-hex")?;
    if key.is_empty() || key.len() > 60 {
        return Err("RandomX key must contain 1 to 60 bytes".into());
    }
    let header = header.ok_or("missing --header-hex")?;
    if header.len() != BLOCK_HEADER_SIZE {
        return Err(format!(
            "header must decode to exactly {BLOCK_HEADER_SIZE} bytes"
        ));
    }
    let limit = pow_limit.ok_or("missing --pow-limit-hex")?;
    if limit.len() != 32 {
        return Err("PoW limit must decode to exactly 32 bytes".into());
    }
    let mut pow_limit = [0u8; 32];
    pow_limit.copy_from_slice(&limit);

    Ok(Args {
        key,
        header,
        pow_limit,
        attempts: attempts.ok_or("missing --attempts")?,
        fast,
    })
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let template = BlockHeader::deserialize(&args.header)
        .map_err(|_| "invalid block header encoding".to_string())?;
    let engine = if args.fast {
        RandomXEngine::new_fast(&args.key)
    } else {
        RandomXEngine::new(&args.key)
    }
    .map_err(|error| format!("RandomX initialization failed: {error:?}"))?;

    match mine_nonce_range(
        &engine,
        &args.key,
        &template,
        &args.pow_limit,
        args.attempts,
    )
    .map_err(|error| format!("RandomX hashing failed: {error:?}"))?
    {
        Some(MinedHeader {
            header,
            digest,
            hashes_attempted,
        }) => {
            println!("status=found");
            println!("nonce={}", header.nonce);
            println!("hashes_attempted={hashes_attempted}");
            println!("digest={}", to_hex(&digest));
            println!("header_hex={}", to_hex(&header.serialize()));
        }
        None => {
            println!("status=exhausted");
            println!("hashes_attempted={}", args.attempts);
        }
    }
    Ok(())
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("spnd-mine: {error}");
            ExitCode::FAILURE
        }
    }
}
