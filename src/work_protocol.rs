//! Versioned, bounded binary messages for a future node-to-miner work channel.
//!
//! This module only defines serialization. It does not authenticate a peer or
//! validate that a job's key, target, header, or attempt budget is consensus-correct.

use crate::header::{BlockHeader, BLOCK_HEADER_SIZE};
use crate::pow::Hash256;

const MAGIC: &[u8; 4] = b"SPNW";
const VERSION: u8 = 1;
const KIND_WORK: u8 = 1;
const KIND_CANDIDATE: u8 = 2;
const KIND_WORKER_RESULT: u8 = 3;
const FRAME_HEADER_SIZE: usize = 10;
const MAX_PAYLOAD_SIZE: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MiningWork {
    pub job_id: u64,
    pub key: Vec<u8>,
    pub header: BlockHeader,
    pub pow_limit: Hash256,
    pub max_attempts: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateBlock {
    pub job_id: u64,
    pub header: BlockHeader,
    pub digest: Hash256,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkerResult {
    Candidate(CandidateBlock),
    Exhausted {
        job_id: u64,
        attempts: u64,
    },
    /// The worker stopped after a partial elapsed-time-limited batch.
    TimeBudgetReached {
        job_id: u64,
        attempts: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    InvalidFrameLength,
    InvalidMagic,
    UnsupportedVersion,
    UnknownMessageKind,
    InvalidPayloadLength,
    InvalidKeyLength,
    InvalidAttemptBudget,
    InvalidHeader,
}

fn frame(kind: u8, payload: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    if payload.len() > MAX_PAYLOAD_SIZE || payload.len() > u32::MAX as usize {
        return Err(ProtocolError::InvalidPayloadLength);
    }
    let mut output = Vec::with_capacity(FRAME_HEADER_SIZE + payload.len());
    output.extend_from_slice(MAGIC);
    output.push(VERSION);
    output.push(kind);
    output.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    output.extend_from_slice(payload);
    Ok(output)
}

fn unframe(input: &[u8]) -> Result<(u8, &[u8]), ProtocolError> {
    if input.len() < FRAME_HEADER_SIZE {
        return Err(ProtocolError::InvalidFrameLength);
    }
    if &input[0..4] != MAGIC {
        return Err(ProtocolError::InvalidMagic);
    }
    if input[4] != VERSION {
        return Err(ProtocolError::UnsupportedVersion);
    }
    let kind = input[5];
    let payload_len =
        u32::from_le_bytes(input[6..10].try_into().expect("fixed frame slice")) as usize;
    if payload_len > MAX_PAYLOAD_SIZE || input.len() != FRAME_HEADER_SIZE + payload_len {
        return Err(ProtocolError::InvalidPayloadLength);
    }
    Ok((kind, &input[FRAME_HEADER_SIZE..]))
}

pub fn encode_work(work: &MiningWork) -> Result<Vec<u8>, ProtocolError> {
    if work.key.is_empty() || work.key.len() > 60 {
        return Err(ProtocolError::InvalidKeyLength);
    }
    if work.max_attempts == 0 {
        return Err(ProtocolError::InvalidAttemptBudget);
    }
    let mut payload = Vec::with_capacity(165 + work.key.len());
    payload.extend_from_slice(&work.job_id.to_le_bytes());
    payload.push(work.key.len() as u8);
    payload.extend_from_slice(&work.key);
    payload.extend_from_slice(&work.header.serialize());
    payload.extend_from_slice(&work.pow_limit);
    payload.extend_from_slice(&work.max_attempts.to_le_bytes());
    frame(KIND_WORK, &payload)
}

pub fn decode_work(input: &[u8]) -> Result<MiningWork, ProtocolError> {
    let (kind, payload) = unframe(input)?;
    if kind != KIND_WORK {
        return Err(ProtocolError::UnknownMessageKind);
    }
    if payload.len() < 9 {
        return Err(ProtocolError::InvalidPayloadLength);
    }
    let key_len = payload[8] as usize;
    if key_len == 0 || key_len > 60 {
        return Err(ProtocolError::InvalidKeyLength);
    }
    let expected = 8 + 1 + key_len + BLOCK_HEADER_SIZE + 32 + 8;
    if payload.len() != expected {
        return Err(ProtocolError::InvalidPayloadLength);
    }
    let job_id = u64::from_le_bytes(payload[0..8].try_into().expect("fixed job id"));
    let key_start = 9;
    let header_start = key_start + key_len;
    let header_end = header_start + BLOCK_HEADER_SIZE;
    let header = BlockHeader::deserialize(&payload[header_start..header_end])
        .map_err(|_| ProtocolError::InvalidHeader)?;
    let mut pow_limit = [0u8; 32];
    pow_limit.copy_from_slice(&payload[header_end..header_end + 32]);
    let max_attempts = u64::from_le_bytes(
        payload[header_end + 32..header_end + 40]
            .try_into()
            .expect("fixed attempts"),
    );
    if max_attempts == 0 {
        return Err(ProtocolError::InvalidAttemptBudget);
    }
    Ok(MiningWork {
        job_id,
        key: payload[key_start..header_start].to_vec(),
        header,
        pow_limit,
        max_attempts,
    })
}

pub fn encode_candidate(candidate: &CandidateBlock) -> Result<Vec<u8>, ProtocolError> {
    let mut payload = Vec::with_capacity(8 + BLOCK_HEADER_SIZE + 32);
    payload.extend_from_slice(&candidate.job_id.to_le_bytes());
    payload.extend_from_slice(&candidate.header.serialize());
    payload.extend_from_slice(&candidate.digest);
    frame(KIND_CANDIDATE, &payload)
}

/// Encode an explicit worker outcome. Exhaustion is a normal result, not a process error.
pub fn encode_worker_result(result: &WorkerResult) -> Result<Vec<u8>, ProtocolError> {
    let mut payload = Vec::with_capacity(1 + 8 + BLOCK_HEADER_SIZE + 32);
    match result {
        WorkerResult::Exhausted { job_id, attempts } => {
            if *attempts == 0 {
                return Err(ProtocolError::InvalidAttemptBudget);
            }
            payload.push(0);
            payload.extend_from_slice(&job_id.to_le_bytes());
            payload.extend_from_slice(&attempts.to_le_bytes());
        }
        WorkerResult::TimeBudgetReached { job_id, attempts } => {
            if *attempts == 0 {
                return Err(ProtocolError::InvalidAttemptBudget);
            }
            payload.push(2);
            payload.extend_from_slice(&job_id.to_le_bytes());
            payload.extend_from_slice(&attempts.to_le_bytes());
        }
        WorkerResult::Candidate(candidate) => {
            payload.push(1);
            payload.extend_from_slice(&candidate.job_id.to_le_bytes());
            payload.extend_from_slice(&candidate.header.serialize());
            payload.extend_from_slice(&candidate.digest);
        }
    }
    frame(KIND_WORKER_RESULT, &payload)
}

/// Decode a worker outcome without treating exhausted nonce ranges as failures.
pub fn decode_worker_result(input: &[u8]) -> Result<WorkerResult, ProtocolError> {
    let (kind, payload) = unframe(input)?;
    if kind != KIND_WORKER_RESULT {
        return Err(ProtocolError::UnknownMessageKind);
    }
    match payload.first().copied() {
        Some(0) if payload.len() == 17 => {
            let attempts = u64::from_le_bytes(payload[9..17].try_into().expect("fixed attempts"));
            if attempts == 0 {
                return Err(ProtocolError::InvalidAttemptBudget);
            }
            Ok(WorkerResult::Exhausted {
                job_id: u64::from_le_bytes(payload[1..9].try_into().expect("fixed job id")),
                attempts,
            })
        }
        Some(2) if payload.len() == 17 => {
            let attempts = u64::from_le_bytes(payload[9..17].try_into().expect("fixed attempts"));
            if attempts == 0 {
                return Err(ProtocolError::InvalidAttemptBudget);
            }
            Ok(WorkerResult::TimeBudgetReached {
                job_id: u64::from_le_bytes(payload[1..9].try_into().expect("fixed job id")),
                attempts,
            })
        }
        Some(1) if payload.len() == 1 + 8 + BLOCK_HEADER_SIZE + 32 => {
            let candidate_payload = &payload[1..];
            let candidate_frame = frame(KIND_CANDIDATE, candidate_payload)?;
            decode_candidate(&candidate_frame).map(WorkerResult::Candidate)
        }
        Some(0 | 1 | 2) => Err(ProtocolError::InvalidPayloadLength),
        _ => Err(ProtocolError::UnknownMessageKind),
    }
}

pub fn decode_candidate(input: &[u8]) -> Result<CandidateBlock, ProtocolError> {
    let (kind, payload) = unframe(input)?;
    if kind != KIND_CANDIDATE {
        return Err(ProtocolError::UnknownMessageKind);
    }
    if payload.len() != 8 + BLOCK_HEADER_SIZE + 32 {
        return Err(ProtocolError::InvalidPayloadLength);
    }
    let job_id = u64::from_le_bytes(payload[0..8].try_into().expect("fixed job id"));
    let header = BlockHeader::deserialize(&payload[8..8 + BLOCK_HEADER_SIZE])
        .map_err(|_| ProtocolError::InvalidHeader)?;
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&payload[8 + BLOCK_HEADER_SIZE..]);
    Ok(CandidateBlock {
        job_id,
        header,
        digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_header() -> BlockHeader {
        BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [2; 32],
            timestamp: 1_700_000_000,
            target: [0x7f; 32],
            nonce: 42,
        }
    }

    #[test]
    fn worker_result_round_trips_candidate_and_exhaustion() {
        let outcomes = [
            WorkerResult::Candidate(CandidateBlock {
                job_id: 7,
                header: sample_header(),
                digest: [0x55; 32],
            }),
            WorkerResult::Exhausted {
                job_id: 8,
                attempts: 1234,
            },
            WorkerResult::TimeBudgetReached {
                job_id: 9,
                attempts: 321,
            },
        ];
        for outcome in outcomes {
            assert_eq!(
                decode_worker_result(&encode_worker_result(&outcome).unwrap()),
                Ok(outcome)
            );
        }
    }

    #[test]
    fn worker_result_rejects_zero_exhaustion_budget() {
        assert_eq!(
            encode_worker_result(&WorkerResult::Exhausted {
                job_id: 1,
                attempts: 0
            }),
            Err(ProtocolError::InvalidAttemptBudget)
        );
        let mut bytes = encode_worker_result(&WorkerResult::Exhausted {
            job_id: 1,
            attempts: 1,
        })
        .unwrap();
        bytes[19..27].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(
            decode_worker_result(&bytes),
            Err(ProtocolError::InvalidAttemptBudget)
        );
    }

    #[test]
    fn worker_result_rejects_unknown_status() {
        let mut bytes = encode_worker_result(&WorkerResult::Exhausted {
            job_id: 1,
            attempts: 1,
        })
        .unwrap();
        bytes[10] = 9;
        assert_eq!(
            decode_worker_result(&bytes),
            Err(ProtocolError::UnknownMessageKind)
        );
    }

    #[test]
    fn work_message_round_trips() {
        let work = MiningWork {
            job_id: 99,
            key: b"epoch-key".to_vec(),
            header: sample_header(),
            pow_limit: [0xff; 32],
            max_attempts: 10_000,
        };
        assert_eq!(decode_work(&encode_work(&work).unwrap()), Ok(work));
    }

    #[test]
    fn candidate_message_round_trips() {
        let candidate = CandidateBlock {
            job_id: 99,
            header: sample_header(),
            digest: [0x42; 32],
        };
        assert_eq!(
            decode_candidate(&encode_candidate(&candidate).unwrap()),
            Ok(candidate)
        );
    }

    #[test]
    fn rejects_unknown_protocol_version() {
        let mut bytes = encode_work(&MiningWork {
            job_id: 1,
            key: vec![1],
            header: sample_header(),
            pow_limit: [0xff; 32],
            max_attempts: 1,
        })
        .unwrap();
        bytes[4] = VERSION + 1;
        assert_eq!(decode_work(&bytes), Err(ProtocolError::UnsupportedVersion));
    }

    #[test]
    fn rejects_trailing_bytes() {
        let mut bytes = encode_candidate(&CandidateBlock {
            job_id: 1,
            header: sample_header(),
            digest: [3; 32],
        })
        .unwrap();
        bytes.push(0);
        assert_eq!(
            decode_candidate(&bytes),
            Err(ProtocolError::InvalidPayloadLength)
        );
    }

    #[test]
    fn rejects_zero_attempt_budget_on_encode_and_decode() {
        let work = MiningWork {
            job_id: 1,
            key: vec![1],
            header: sample_header(),
            pow_limit: [0xff; 32],
            max_attempts: 0,
        };
        assert_eq!(encode_work(&work), Err(ProtocolError::InvalidAttemptBudget));

        // A peer can bypass the encoder, so the decoder must enforce the same
        // invariant on the received wire representation.
        let mut bytes = encode_work(&MiningWork {
            max_attempts: 1,
            ..work
        })
        .unwrap();
        let attempts_start = bytes.len() - 8;
        bytes[attempts_start..].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(
            decode_work(&bytes),
            Err(ProtocolError::InvalidAttemptBudget)
        );
    }

    #[test]
    fn rejects_empty_randomx_key() {
        let work = MiningWork {
            job_id: 1,
            key: vec![],
            header: sample_header(),
            pow_limit: [0xff; 32],
            max_attempts: 1,
        };
        assert_eq!(encode_work(&work), Err(ProtocolError::InvalidKeyLength));
    }
}
