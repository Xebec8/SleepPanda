//! Worker for the bounded SleepPanda node-to-miner work protocol.
//!
//! By default, reads exactly one bounded work frame. With `--persistent`, it
//! reads successive frames until stdin closes and reuses the RandomX engine
//! only while the exact key remains unchanged. It writes one result frame per
//! job. This worker does not authenticate the sender or make supplied work
//! consensus-authoritative; the receiving node must independently validate
//! every candidate and full block.

use sleeppanda_consensus::miner::{MinedHeader, MiningBatchOutcome};
use sleeppanda_consensus::pow_engine::check_header_pow;
use cpu_time::ProcessTime;
use sleeppanda_consensus::randomx::RandomXEngine;
use sleeppanda_consensus::work_protocol::{
    decode_work, encode_worker_result, CandidateBlock, WorkerResult,
};
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const MAX_WORK_FRAME_BYTES: u64 = 10 + 256;

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fast = args.iter().any(|arg| arg == "--fast");
    let cpu_budget = parse_cpu_budget(&args)?;
    if args.iter().any(|arg| arg == "--persistent") {
        return run_persistent(fast, elapsed_budget);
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

    match scan_work(&engine, &work, elapsed_budget)? {
        MiningBatchOutcome::Found(MinedHeader { header, digest, .. }) => {
            let result = WorkerResult::Candidate(CandidateBlock {
                job_id: work.job_id,
                header,
                digest,
            });
            write_result_frame(&result)
        }
        MiningBatchOutcome::Exhausted { hashes_attempted } => {
            write_result_frame(&WorkerResult::Exhausted {
                job_id: work.job_id,
                attempts: hashes_attempted,
            })
        }
        MiningBatchOutcome::Cancelled { .. } => {
            Err("one-shot miner was unexpectedly cancelled".into())
        },
        MiningBatchOutcome::TimeBudgetReached { hashes_attempted } => {
            write_result_frame(&WorkerResult::TimeBudgetReached { job_id: work.job_id, attempts: hashes_attempted })
        },
        MiningBatchOutcome::CpuTimeUnavailable { .. } => Err("miner thread CPU clock unavailable".into()),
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
    if payload_len as u64 > MAX_WORK_FRAME_BYTES - 10 {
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
fn run_persistent(fast: bool, elapsed_budget: Option<Duration>) -> Result<(), String> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut cached_engine: Option<(Vec<u8>, RandomXEngine)> = None;

    while let Some(frame) = read_stream_frame(&mut input)? {
        let work = decode_work(&frame).map_err(|error| format!("invalid work frame: {error:?}"))?;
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
        let result = match scan_work(engine, &work, elapsed_budget)? {
            MiningBatchOutcome::Found(MinedHeader { header, digest, .. }) => {
                WorkerResult::Candidate(CandidateBlock {
                    job_id: work.job_id,
                    header,
                    digest,
                })
            }
            MiningBatchOutcome::Exhausted { hashes_attempted } => WorkerResult::Exhausted {
                job_id: work.job_id,
                attempts: hashes_attempted,
            },
            MiningBatchOutcome::Cancelled { .. } => {
                return Err("persistent miner job was unexpectedly cancelled".into())
            },
            MiningBatchOutcome::TimeBudgetReached { hashes_attempted } => WorkerResult::TimeBudgetReached { job_id: work.job_id, attempts: hashes_attempted },
            MiningBatchOutcome::CpuTimeUnavailable { .. } => return Err("miner thread CPU clock unavailable".into()),
        };
        write_result_frame(&result)?;
    }
    Ok(())
}

fn parse_cpu_budget(args: &[String]) -> Result<Option<Duration>, String> {
    let Some(index) = args.iter().position(|arg| arg == "--max-cpu-ms") else {
        return Ok(None);
    };
    let value = args.get(index + 1).ok_or("--max-elapsed-ms requires a value")?;
    let millis = value.parse::<u64>().map_err(|_| "--max-elapsed-ms must be a positive integer")?;
    if millis == 0 {
        return Err("--max-elapsed-ms must be greater than zero".into());
    }
    Ok(Some(Duration::from_millis(millis)))
}

fn scan_work(
    engine: &RandomXEngine,
    work: &sleeppanda_consensus::work_protocol::MiningWork,
    elapsed_budget: Option<Duration>,
) -> Result<MiningBatchOutcome, String> {
    let started = ProcessTime::try_now()
        .map_err(|error| format!("could not read miner process CPU clock: {error}"))?;
    let cancel = AtomicBool::new(false);
    let mut candidate = work.header.clone();
    let mut hashes_attempted = 0;
    for _ in 0..work.max_attempts {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(MiningBatchOutcome::Cancelled { hashes_attempted });
        }
        if let Some(budget) = cpu_budget {
            let elapsed = started.try_elapsed()
                .map_err(|error| format!("could not read miner process CPU clock: {error}"))?;
            if elapsed >= budget {
                return Ok(MiningBatchOutcome::TimeBudgetReached { hashes_attempted });
            }
        }
        let check = check_header_pow(engine, &work.key, &candidate, &work.pow_limit)
            .map_err(|error| format!("RandomX hashing failed: {error:?}"))?;
        hashes_attempted += 1;
        if check.meets_target {
            return Ok(MiningBatchOutcome::Found(MinedHeader {
                header: candidate, digest: check.digest, hashes_attempted,
            }));
        }
        match candidate.nonce.checked_add(1) {
            Some(next_nonce) => candidate.nonce = next_nonce,
            None => break,
        }
    }
    Ok(MiningBatchOutcome::Exhausted { hashes_attempted })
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

#[cfg(test)]
mod tests {
    use super::*;
    use sleeppanda_consensus::header::BlockHeader;
    use sleeppanda_consensus::work_protocol::{encode_work, MiningWork};
    use std::io::Cursor;

    fn sample_work(job_id: u64) -> Vec<u8> {
        encode_work(&MiningWork {
            job_id,
            key: vec![7; 32],
            header: BlockHeader {
                version: 1,
                previous_block_hash: [1; 32],
                transaction_merkle_root: [2; 32],
                timestamp: 1_700_000_000,
                target: [0xff; 32],
                nonce: 0,
            },
            pow_limit: [0xff; 32],
            max_attempts: 10,
        })
        .unwrap()
    }

    #[test]
    fn persistent_reader_handles_multiple_frames_and_clean_eof() {
        let first = sample_work(1);
        let second = sample_work(2);
        let mut stream = first.clone();
        stream.extend_from_slice(&second);
        let mut input = Cursor::new(stream);

        assert_eq!(read_stream_frame(&mut input).unwrap(), Some(first));
        assert_eq!(read_stream_frame(&mut input).unwrap(), Some(second));
        assert_eq!(read_stream_frame(&mut input).unwrap(), None);
    }

    #[test]
    fn persistent_reader_rejects_truncated_header_and_payload() {
        let mut truncated_header = Cursor::new(b"SPNW".to_vec());
        assert!(read_stream_frame(&mut truncated_header).is_err());

        let mut truncated_payload = sample_work(3);
        truncated_payload.pop();
        let mut input = Cursor::new(truncated_payload);
        assert!(read_stream_frame(&mut input).is_err());
    }

    #[test]
    fn persistent_reader_rejects_oversized_payload_before_allocation() {
        let mut header = *b"SPNW\x01\x01\x00\x00\x00\x00";
        assert_eq!(header.len(), 10);
        header[6..10].copy_from_slice(&257u32.to_le_bytes());
        let mut input = Cursor::new(header.to_vec());
        assert!(read_stream_frame(&mut input).is_err());
    }
}
