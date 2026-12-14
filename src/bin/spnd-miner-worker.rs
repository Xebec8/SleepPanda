//! One-shot worker for the bounded SleepPanda node-to-miner work protocol.
//!
//! Reads exactly one bounded work frame from stdin. If a nonce meets the
//! supplied target, writes one candidate frame to stdout. This worker does not
//! authenticate the sender or make supplied work consensus-authoritative; the
//! receiving node must independently validate every candidate and full block.

use sleeppanda_consensus::miner::{mine_nonce_range, MinedHeader};
use sleeppanda_consensus::randomx::RandomXEngine;
use sleeppanda_consensus::work_protocol::{
    decode_work, encode_candidate, CandidateBlock,
};
use std::io::{self, Read, Write};
use std::process::ExitCode;

const MAX_WORK_FRAME_BYTES: u64 = 10 + 256;

fn run() -> Result<(), String> {
    let mut frame = Vec::new();
    io::stdin()
        .take(MAX_WORK_FRAME_BYTES + 1)
        .read_to_end(&mut frame)
        .map_err(|error| format!("could not read work frame: {error}"))?;

    if frame.len() as u64 > MAX_WORK_FRAME_BYTES {
        return Err("work frame exceeds the protocol size limit".into());
    }

    let work = decode_work(&frame).map_err(|error| format!("invalid work frame: {error:?}"))?;
    let engine = if std::env::args().skip(1).any(|arg| arg == "--fast") {
        RandomXEngine::new_fast(&work.key)
    } else {
        RandomXEngine::new(&work.key)
    }
    .map_err(|error| format!("RandomX initialization failed: {error:?}"))?;

    match mine_nonce_range(
        &engine,
        &work.key,
        &work.header,
        &work.pow_limit,
        work.max_attempts,
    )
    .map_err(|error| format!("RandomX hashing failed: {error:?}"))?
    {
        Some(MinedHeader { header, digest, .. }) => {
            let candidate = CandidateBlock {
                job_id: work.job_id,
                header,
                digest,
            };
            let encoded = encode_candidate(&candidate)
                .map_err(|error| format!("could not encode candidate: {error:?}"))?;
            let stdout = io::stdout();
            let mut output = stdout.lock();
            output
                .write_all(&encoded)
                .and_then(|()| output.flush())
                .map_err(|error| format!("could not write candidate frame: {error}"))?;
            Ok(())
        }
        None => Err(format!(
            "nonce range exhausted after {} attempts",
            work.max_attempts
        )),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("spnd-miner-worker: {error}");
            ExitCode::FAILURE
        }
    }
}
