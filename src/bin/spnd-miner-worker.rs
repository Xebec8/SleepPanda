//! One-shot worker for the bounded SleepPanda node-to-miner work protocol.
//!
//! Reads exactly one bounded work frame from stdin. If a nonce meets the
//! supplied target, writes one candidate frame to stdout. This worker does not
//! authenticate the sender or make supplied work consensus-authoritative; the
//! receiving node must independently validate every candidate and full block.

use sleeppanda_consensus::miner::{mine_nonce_range, MinedHeader};
use sleeppanda_consensus::randomx::RandomXEngine;
use sleeppanda_consensus::work_protocol::{decode_work, encode_worker_result, CandidateBlock, WorkerResult};
use std::io::{self, Read, Write};
use std::process::ExitCode;

const MAX_WORK_FRAME_BYTES: u64 = 10 + 256;

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fast = args.iter().any(|arg| arg == "--fast");
    if args.iter().any(|arg| arg == "--persistent") {
        return run_persistent(fast);
    }

    let mut frame = Vec::new();
    io::stdin()
        .take(MAX_WORK_FRAME_BYTES + 1)
        .read_to_end(&mut frame)
        .map_err(|error| format!("could not read work frame: {error}"))?;

    if frame.len() as u64 > MAX_WORK_FRAME_BYTES {
        return Err("work frame exceeds the protocol size limit".into());
    }

    let work = decode_work(&frame).map_err(|error| format!("invalid work frame: {error:?}"))?;
    let engine = if fast {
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
            let result = WorkerResult::Candidate(CandidateBlock {
                job_id: work.job_id,
                header,
                digest,
            });
            write_result_frame(&result)
        }
        None => write_result_frame(&WorkerResult::Exhausted {
            job_id: work.job_id,
            attempts: work.max_attempts,
        }),
    }
}


/// Read one complete protocol frame from a persistent stream. Clean EOF is
/// accepted only before the first byte; truncated headers or payloads fail.
fn read_stream_frame<R: Read>(input: &mut R) -> Result<Option<Vec<u8>>, String> {
    let mut header = [0u8; 10];
    loop {
        match input.read(&mut header[..1]) {
            Ok(0) => return Ok(None),
            Ok(1) => break,
            Ok(_) => unreachable!("one-byte read cannot return more than one byte"),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("could not read frame header: {error}")),
        }
    }
    input
        .read_exact(&mut header[1..])
        .map_err(|error| format!("truncated work frame header: {error}"))?;
    let payload_len =
        u32::from_le_bytes(header[6..10].try_into().expect("fixed frame header")) as usize;
    if payload_len > 256 {
        return Err("work frame exceeds the protocol size limit".into());
    }
    let mut frame = Vec::with_capacity(10 + payload_len);
    frame.extend_from_slice(&header);
    frame.resize(10 + payload_len, 0);
    input
        .read_exact(&mut frame[10..])
        .map_err(|error| format!("truncated work frame payload: {error}"))?;
    Ok(Some(frame))
}

/// Persistent mode accepts successive bounded jobs until stdin reaches EOF.
/// The RandomX dataset is reused only while the exact key remains unchanged.
fn run_persistent(fast: bool) -> Result<(), String> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut cached_engine: Option<(Vec<u8>, RandomXEngine)> = None;

    while let Some(frame) = read_stream_frame(&mut input)? {
        let work = decode_work(&frame)
            .map_err(|error| format!("invalid work frame: {error:?}"))?;
        let needs_rekey = cached_engine
            .as_ref()
            .map_or(true, |(key, _)| key.as_slice() != work.key.as_slice());
        if needs_rekey {
            let engine = if fast {
                RandomXEngine::new_fast(&work.key)
            } else {
                RandomXEngine::new(&work.key)
            }
            .map_err(|error| format!("RandomX initialization failed: {error:?}"))?;
            cached_engine = Some((work.key.clone(), engine));
        }

        let (_, engine) = cached_engine.as_ref().expect("engine initialized above");
        let result = match mine_nonce_range(
            engine,
            &work.key,
            &work.header,
            &work.pow_limit,
            work.max_attempts,
        )
        .map_err(|error| format!("RandomX hashing failed: {error:?}"))?
        {
            Some(MinedHeader { header, digest, .. }) => WorkerResult::Candidate(CandidateBlock {
                job_id: work.job_id,
                header,
                digest,
            }),
            None => WorkerResult::Exhausted {
                job_id: work.job_id,
                attempts: work.max_attempts,
            },
        };
        write_result_frame(&result)?;
    }
    Ok(())
}

fn write_result_frame(result: &WorkerResult) -> Result<(), String> {
    let encoded = encode_worker_result(result)
        .map_err(|error| format!("could not encode worker result: {error:?}"))?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    output
        .write_all(&encoded)
        .and_then(|()| output.flush())
        .map_err(|error| format!("could not write worker result frame: {error}"))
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
