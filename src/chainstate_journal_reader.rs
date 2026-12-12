//! Mixed-format chainstate journal scanner.
//!
//! Reads legacy version-1 frames and version-2 self-framing records without
//! changing either on-disk encoding. Payload application and UTXO snapshot
//! decoding remain the responsibility of the chainstate recovery layer.

use crate::chainstate_transition::{ChainTip, TransitionError, TransitionKind};
use crate::chainstate_v2_record::{ChainstateV2Record, V2RecordError};

const V1_MAGIC: &[u8; 8] = b"SPNDWAL1";
const V1_FIXED_BODY: usize = 116;
const V1_MIN_FRAME_BODY: usize = V1_FIXED_BODY + 8;
const V1_MAX_BODY: usize = 1_073_741_824 + 64 * 1024 * 1024 + V1_MIN_FRAME_BODY;
const MAX_JOURNAL_RECORDS: usize = 100_000;

/// One validated journal entry's chain metadata, with state payload omitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalRecordSummary {
    pub format_version: u32,
    pub sequence: u64,
    pub kind: TransitionKind,
    pub previous_tip: Option<ChainTip>,
    pub resulting_tip: ChainTip,
    pub transition_parent_hash: [u8; 32],
    pub byte_offset: usize,
    pub byte_length: usize,
    /// Encoded UTXO after-image for this record.
    pub snapshot: Vec<u8>,
    /// Undo payload associated with this resulting tip.
    pub undo_payload: Vec<u8>,
}

/// Errors from mixed-format journal framing and metadata validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixedJournalError {
    Truncated,
    InvalidMagic,
    InvalidLength,
    TooManyRecords,
    ChecksumMismatch,
    UnsupportedV1Version(u32),
    InvalidV1Sequence,
    InvalidV1Height,
    InvalidV1Parent,
    InvalidV2(V2RecordError),
    InvalidTransition(TransitionError),
}

impl From<V2RecordError> for MixedJournalError {
    fn from(value: V2RecordError) -> Self {
        Self::InvalidV2(value)
    }
}

impl From<TransitionError> for MixedJournalError {
    fn from(value: TransitionError) -> Self {
        Self::InvalidTransition(value)
    }
}

/// Scan a concatenated stream of v1 and v2 records.
///
/// An incomplete final frame is reported as a truncated tail and is not
/// silently discarded here; callers decide whether to truncate it. Complete
/// frames with invalid checksums or metadata are hard errors.
pub fn scan_mixed_journal(
    bytes: &[u8],
) -> Result<(Vec<JournalRecordSummary>, usize), MixedJournalError> {
    let mut records = Vec::new();
    let mut cursor = 0usize;
    let mut previous_sequence: Option<u64> = None;
    let mut previous_tip: Option<ChainTip> = None;

    while cursor < bytes.len() {
        if records.len() >= MAX_JOURNAL_RECORDS {
            return Err(MixedJournalError::TooManyRecords);
        }
        let remaining = &bytes[cursor..];
        if remaining.len() < 8 {
            return Ok((records, cursor));
        }
        if remaining.starts_with(V1_MAGIC) {
            if remaining.len() < 16 {
                return Ok((records, cursor));
            }
            let body_len = u64::from_le_bytes(
                remaining[8..16]
                    .try_into()
                    .map_err(|_| MixedJournalError::Truncated)?,
            );
            if body_len < V1_MIN_FRAME_BODY as u64 || body_len > V1_MAX_BODY as u64 {
                return Err(MixedJournalError::InvalidLength);
            }
            let body_len =
                usize::try_from(body_len).map_err(|_| MixedJournalError::InvalidLength)?;
            let frame_len = 16usize
                .checked_add(body_len)
                .ok_or(MixedJournalError::InvalidLength)?;
            if remaining.len() < frame_len {
                return Ok((records, cursor));
            }
            let body = &remaining[16..frame_len];
            let payload_len = body
                .len()
                .checked_sub(8)
                .ok_or(MixedJournalError::InvalidLength)?;
            let expected = u64::from_le_bytes(
                body[payload_len..]
                    .try_into()
                    .map_err(|_| MixedJournalError::Truncated)?,
            );
            if checksum64(&body[..payload_len]) != expected {
                return Err(MixedJournalError::ChecksumMismatch);
            }
            let payload = &body[..payload_len];
            let version = read_u32(payload, 0)?;
            if version != 1 {
                return Err(MixedJournalError::UnsupportedV1Version(version));
            }
            let sequence = read_u64(payload, 4)?;
            let height = read_u64(payload, 12)?;
            let parent_hash = array32(payload, 20)?;
            let block_hash = array32(payload, 52)?;
            let subsidy = u128::from_le_bytes(
                payload[84..100]
                    .try_into()
                    .map_err(|_| MixedJournalError::Truncated)?,
            );
            let snapshot_len = read_u64(payload, 100)?;
            let undo_len = read_u64(payload, 108)?;
            let expected_payload_len = V1_FIXED_BODY
                .checked_add(
                    usize::try_from(snapshot_len).map_err(|_| MixedJournalError::InvalidLength)?,
                )
                .and_then(|n| n.checked_add(usize::try_from(undo_len).ok()?))
                .ok_or(MixedJournalError::InvalidLength)?;
            if snapshot_len > 1_073_741_824
                || undo_len > 64 * 1024 * 1024
                || expected_payload_len != payload.len()
            {
                return Err(MixedJournalError::InvalidLength);
            }
            let tip = ChainTip {
                height,
                hash: block_hash,
                cumulative_subsidy_issued: subsidy,
            };
            let snapshot_start = 116usize;
            let snapshot_end = snapshot_start
                .checked_add(
                    usize::try_from(snapshot_len).map_err(|_| MixedJournalError::InvalidLength)?,
                )
                .ok_or(MixedJournalError::InvalidLength)?;
            let snapshot = payload[snapshot_start..snapshot_end].to_vec();
            let undo_payload = payload[snapshot_end..].to_vec();
            if let Some(prev) = previous_tip {
                let expected_sequence = previous_sequence
                    .ok_or(MixedJournalError::InvalidV1Sequence)?
                    .checked_add(1)
                    .ok_or(MixedJournalError::InvalidV1Sequence)?;
                if sequence != expected_sequence {
                    return Err(MixedJournalError::InvalidV1Sequence);
                }
                if height
                    != prev
                        .height
                        .checked_add(1)
                        .ok_or(MixedJournalError::InvalidV1Height)?
                {
                    return Err(MixedJournalError::InvalidV1Height);
                }
                if parent_hash != prev.hash {
                    return Err(MixedJournalError::InvalidV1Parent);
                }
            } else if sequence != 0 {
                return Err(MixedJournalError::InvalidV1Sequence);
            }
            if records.len() >= MAX_JOURNAL_RECORDS {
                return Err(MixedJournalError::TooManyRecords);
            }
            records.push(JournalRecordSummary {
                format_version: 1,
                sequence,
                kind: if previous_tip.is_none() {
                    TransitionKind::Checkpoint
                } else {
                    TransitionKind::Connect
                },
                previous_tip,
                resulting_tip: tip,
                transition_parent_hash: parent_hash,
                byte_offset: cursor,
                byte_length: frame_len,
                snapshot,
                undo_payload,
            });
            previous_sequence = Some(sequence);
            previous_tip = Some(tip);
            cursor += frame_len;
        } else if remaining.starts_with(b"SPNDV2R\0") {
            if remaining.len() < 28 {
                return Ok((records, cursor));
            }
            let (record, consumed) = match ChainstateV2Record::decode_prefix(remaining) {
                Ok(value) => value,
                Err(V2RecordError::Truncated) => return Ok((records, cursor)),
                Err(error) => return Err(error.into()),
            };
            record
                .transition
                .validate_after(previous_sequence, previous_tip)?;
            let transition = record.transition;
            if records.len() >= MAX_JOURNAL_RECORDS {
                return Err(MixedJournalError::TooManyRecords);
            }
            records.push(JournalRecordSummary {
                format_version: 2,
                sequence: transition.sequence,
                kind: transition.kind,
                previous_tip: transition.previous_tip,
                resulting_tip: transition.resulting_tip,
                transition_parent_hash: transition.transition_parent_hash,
                byte_offset: cursor,
                byte_length: consumed,
                snapshot: record.snapshot,
                undo_payload: record.undo_payload,
            });
            previous_sequence = Some(transition.sequence);
            previous_tip = Some(transition.resulting_tip);
            cursor += consumed;
        } else {
            return Err(MixedJournalError::InvalidMagic);
        }
    }
    Ok((records, cursor))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, MixedJournalError> {
    let end = offset
        .checked_add(4)
        .ok_or(MixedJournalError::InvalidLength)?;
    Ok(u32::from_le_bytes(
        bytes
            .get(offset..end)
            .ok_or(MixedJournalError::Truncated)?
            .try_into()
            .map_err(|_| MixedJournalError::Truncated)?,
    ))
}
fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, MixedJournalError> {
    let end = offset
        .checked_add(8)
        .ok_or(MixedJournalError::InvalidLength)?;
    Ok(u64::from_le_bytes(
        bytes
            .get(offset..end)
            .ok_or(MixedJournalError::Truncated)?
            .try_into()
            .map_err(|_| MixedJournalError::Truncated)?,
    ))
}
fn array32(bytes: &[u8], offset: usize) -> Result<[u8; 32], MixedJournalError> {
    let end = offset
        .checked_add(32)
        .ok_or(MixedJournalError::InvalidLength)?;
    bytes
        .get(offset..end)
        .ok_or(MixedJournalError::Truncated)?
        .try_into()
        .map_err(|_| MixedJournalError::Truncated)
}
fn checksum64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chainstate_transition::ChainstateTransition;
    use crate::chainstate_v2_record::ChainstateV2Record;

    fn v1(sequence: u64, height: u64, parent: [u8; 32], hash: [u8; 32], subsidy: u128) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(&sequence.to_le_bytes());
        body.extend_from_slice(&height.to_le_bytes());
        body.extend_from_slice(&parent);
        body.extend_from_slice(&hash);
        body.extend_from_slice(&subsidy.to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes());
        let checksum = checksum64(&body);
        body.extend_from_slice(&checksum.to_le_bytes());
        let mut frame = V1_MAGIC.to_vec();
        frame.extend_from_slice(&(body.len() as u64).to_le_bytes());
        frame.extend_from_slice(&body);
        frame
    }

    #[test]
    fn rejects_journal_record_count_over_limit() {
        let mut stream = Vec::new();
        let mut previous_hash = [0; 32];
        for sequence in 0..=MAX_JOURNAL_RECORDS {
            let hash = [(sequence % 251 + 1) as u8; 32];
            let frame = v1(
                sequence as u64,
                sequence as u64,
                previous_hash,
                hash,
                sequence as u128,
            );
            stream.extend_from_slice(&frame);
            previous_hash = hash;
        }
        assert_eq!(
            scan_mixed_journal(&stream),
            Err(MixedJournalError::TooManyRecords)
        );
    }

    #[test]
    fn scans_legacy_v1_then_v2_connect_without_rewriting_legacy_bytes() {
        let old = v1(0, 4, [0; 32], [4; 32], 20);
        let tip = ChainTip {
            height: 5,
            hash: [5; 32],
            cumulative_subsidy_issued: 25,
        };
        let v2 = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 1,
                kind: TransitionKind::Connect,
                previous_tip: Some(ChainTip {
                    height: 4,
                    hash: [4; 32],
                    cumulative_subsidy_issued: 20,
                }),
                transition_parent_hash: [4; 32],
                resulting_tip: tip,
            },
            snapshot: vec![1, 2, 3],
            undo_payload: vec![4, 5],
        }
        .serialize()
        .unwrap();
        let mut stream = old.clone();
        stream.extend_from_slice(&v2);
        let (entries, valid_end) = scan_mixed_journal(&stream).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].format_version, 1);
        assert_eq!(entries[1].format_version, 2);
        assert_eq!(valid_end, stream.len());
        assert_eq!(&stream[..old.len()], old.as_slice());
    }

    #[test]
    fn scans_atomic_reorganization_transition_after_legacy_checkpoint() {
        let checkpoint = v1(0, 120, [0; 32], [9; 32], 600);
        let prior = ChainTip {
            height: 120,
            hash: [9; 32],
            cumulative_subsidy_issued: 600,
        };
        let reorg = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 1,
                kind: TransitionKind::Reorganization,
                previous_tip: Some(prior),
                transition_parent_hash: [4; 32],
                resulting_tip: ChainTip {
                    height: 117,
                    hash: [7; 32],
                    cumulative_subsidy_issued: 585,
                },
            },
            snapshot: vec![1, 2, 3],
            undo_payload: vec![4, 5],
        }
        .serialize()
        .unwrap();
        let mut stream = checkpoint;
        stream.extend_from_slice(&reorg);
        let (records, valid_end) = scan_mixed_journal(&stream).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].kind, TransitionKind::Reorganization);
        assert_eq!(records[1].resulting_tip.height, 117);
        assert_eq!(valid_end, stream.len());
    }

    #[test]
    fn mixed_scanner_reports_incomplete_tail_without_dropping_prefix() {
        let old = v1(0, 0, [0; 32], [1; 32], 0);
        let mut stream = old.clone();
        stream.extend_from_slice(b"SPNDV2R\0\x02");
        let (entries, valid_end) = scan_mixed_journal(&stream).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(valid_end, old.len());
    }

    #[test]
    fn mixed_scanner_rejects_complete_v1_checksum_corruption() {
        let mut frame = v1(0, 0, [0; 32], [1; 32], 0);
        let last = frame.len() - 1;
        frame[last] ^= 0x80;
        assert_eq!(
            scan_mixed_journal(&frame),
            Err(MixedJournalError::ChecksumMismatch)
        );
    }
}
