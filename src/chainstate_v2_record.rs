//! Canonical, bounded envelope for a version-2 chainstate journal record.
//!
//! This codec is deliberately separate from the version-1 journal reader. It
//! does not change or reinterpret existing on-disk files. The envelope carries
//! validated transition metadata, a complete UTXO after-image, and the undo
//! payload for the resulting active tip. Durable append/recovery integration
//! is a separate step.

use crate::chainstate_transition::{ChainstateTransition, TransitionCodecError};

const MAGIC: &[u8; 8] = b"SPNDV2R\0";
const VERSION: u32 = 2;
const HEADER_BYTES: usize = 8 + 4 + 4 + 8 + 8;
const CHECKSUM_BYTES: usize = 8;
const MAX_METADATA_BYTES: usize = 256;
const MAX_SNAPSHOT_BYTES: u64 = 1_073_741_824;
const MAX_UNDO_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum encoded record size, including header and checksum.
pub const MAX_V2_RECORD_BYTES: usize = HEADER_BYTES
    + MAX_METADATA_BYTES
    + MAX_SNAPSHOT_BYTES as usize
    + MAX_UNDO_BYTES as usize
    + CHECKSUM_BYTES;

/// One complete version-2 chainstate transition envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainstateV2Record {
    pub transition: ChainstateTransition,
    /// Encoded full UTXO after-image. Decoding it is the caller's responsibility.
    pub snapshot: Vec<u8>,
    /// Typed undo payload for the resulting active tip (empty at checkpoint).
    pub undo_payload: Vec<u8>,
}

/// Errors returned by the version-2 record envelope codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V2RecordError {
    Truncated,
    TrailingBytes,
    InvalidMagic,
    UnsupportedVersion(u32),
    MetadataTooLarge,
    SnapshotTooLarge,
    UndoTooLarge,
    LengthOverflow,
    ChecksumMismatch,
    Transition(TransitionCodecError),
}

impl From<TransitionCodecError> for V2RecordError {
    fn from(error: TransitionCodecError) -> Self {
        Self::Transition(error)
    }
}

impl ChainstateV2Record {
    /// Encode a self-framing record with bounded component lengths and checksum.
    pub fn serialize(&self) -> Result<Vec<u8>, V2RecordError> {
        let metadata = self.transition.serialize();
        if metadata.len() > MAX_METADATA_BYTES {
            return Err(V2RecordError::MetadataTooLarge);
        }
        if u64::try_from(self.snapshot.len()).map_err(|_| V2RecordError::LengthOverflow)?
            > MAX_SNAPSHOT_BYTES
        {
            return Err(V2RecordError::SnapshotTooLarge);
        }
        if u64::try_from(self.undo_payload.len()).map_err(|_| V2RecordError::LengthOverflow)?
            > MAX_UNDO_BYTES
        {
            return Err(V2RecordError::UndoTooLarge);
        }

        let total = HEADER_BYTES
            .checked_add(metadata.len())
            .and_then(|n| n.checked_add(self.snapshot.len()))
            .and_then(|n| n.checked_add(self.undo_payload.len()))
            .and_then(|n| n.checked_add(CHECKSUM_BYTES))
            .ok_or(V2RecordError::LengthOverflow)?;
        if total > MAX_V2_RECORD_BYTES {
            return Err(V2RecordError::LengthOverflow);
        }

        let metadata_len =
            u32::try_from(metadata.len()).map_err(|_| V2RecordError::LengthOverflow)?;
        let snapshot_len =
            u64::try_from(self.snapshot.len()).map_err(|_| V2RecordError::LengthOverflow)?;
        let undo_len =
            u64::try_from(self.undo_payload.len()).map_err(|_| V2RecordError::LengthOverflow)?;

        let mut bytes = Vec::with_capacity(total);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&VERSION.to_le_bytes());
        bytes.extend_from_slice(&metadata_len.to_le_bytes());
        bytes.extend_from_slice(&snapshot_len.to_le_bytes());
        bytes.extend_from_slice(&undo_len.to_le_bytes());
        bytes.extend_from_slice(&metadata);
        bytes.extend_from_slice(&self.snapshot);
        bytes.extend_from_slice(&self.undo_payload);
        let checksum = checksum64(&bytes);
        bytes.extend_from_slice(&checksum.to_le_bytes());
        Ok(bytes)
    }

    /// Decode one complete record. No partial/torn-tail policy is applied here;
    /// the outer journal scanner owns framing and tail repair.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, V2RecordError> {
        if bytes.len() < HEADER_BYTES + CHECKSUM_BYTES {
            return Err(V2RecordError::Truncated);
        }
        if bytes.len() > MAX_V2_RECORD_BYTES {
            return Err(V2RecordError::LengthOverflow);
        }
        if &bytes[..8] != MAGIC {
            return Err(V2RecordError::InvalidMagic);
        }
        let stored_checksum = u64::from_le_bytes(
            bytes[bytes.len() - CHECKSUM_BYTES..]
                .try_into()
                .map_err(|_| V2RecordError::Truncated)?,
        );
        if checksum64(&bytes[..bytes.len() - CHECKSUM_BYTES]) != stored_checksum {
            return Err(V2RecordError::ChecksumMismatch);
        }

        let mut cursor = 8usize;
        let version = read_u32(bytes, &mut cursor)?;
        if version != VERSION {
            return Err(V2RecordError::UnsupportedVersion(version));
        }
        let metadata_len = read_u32(bytes, &mut cursor)? as usize;
        let snapshot_len = read_u64(bytes, &mut cursor)?;
        let undo_len = read_u64(bytes, &mut cursor)?;
        if metadata_len > MAX_METADATA_BYTES {
            return Err(V2RecordError::MetadataTooLarge);
        }
        if snapshot_len > MAX_SNAPSHOT_BYTES {
            return Err(V2RecordError::SnapshotTooLarge);
        }
        if undo_len > MAX_UNDO_BYTES {
            return Err(V2RecordError::UndoTooLarge);
        }
        let snapshot_len =
            usize::try_from(snapshot_len).map_err(|_| V2RecordError::LengthOverflow)?;
        let undo_len = usize::try_from(undo_len).map_err(|_| V2RecordError::LengthOverflow)?;
        let payload_end = bytes.len() - CHECKSUM_BYTES;
        let expected_end = cursor
            .checked_add(metadata_len)
            .and_then(|n| n.checked_add(snapshot_len))
            .and_then(|n| n.checked_add(undo_len))
            .ok_or(V2RecordError::LengthOverflow)?;
        if expected_end > payload_end {
            return Err(V2RecordError::Truncated);
        }
        if expected_end < payload_end {
            return Err(V2RecordError::TrailingBytes);
        }

        let metadata = &bytes[cursor..cursor + metadata_len];
        cursor += metadata_len;
        let transition = ChainstateTransition::deserialize(metadata)?;
        let snapshot = bytes[cursor..cursor + snapshot_len].to_vec();
        cursor += snapshot_len;
        let undo_payload = bytes[cursor..cursor + undo_len].to_vec();
        Ok(Self {
            transition,
            snapshot,
            undo_payload,
        })
    }
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, V2RecordError> {
    let end = cursor.checked_add(4).ok_or(V2RecordError::LengthOverflow)?;
    let slice = bytes.get(*cursor..end).ok_or(V2RecordError::Truncated)?;
    *cursor = end;
    Ok(u32::from_le_bytes(
        slice.try_into().map_err(|_| V2RecordError::Truncated)?,
    ))
}

fn read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, V2RecordError> {
    let end = cursor.checked_add(8).ok_or(V2RecordError::LengthOverflow)?;
    let slice = bytes.get(*cursor..end).ok_or(V2RecordError::Truncated)?;
    *cursor = end;
    Ok(u64::from_le_bytes(
        slice.try_into().map_err(|_| V2RecordError::Truncated)?,
    ))
}

// Accidental-corruption checksum only; not a cryptographic authenticator.
fn checksum64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

impl ChainstateV2Record {
    /// Determine the complete encoded record length from its fixed header.
    /// A journal scanner can use this before allocating or decoding a payload.
    pub fn encoded_len_from_prefix(prefix: &[u8]) -> Result<usize, V2RecordError> {
        if prefix.len() < HEADER_BYTES {
            return Err(V2RecordError::Truncated);
        }
        if &prefix[..8] != MAGIC {
            return Err(V2RecordError::InvalidMagic);
        }
        let mut cursor = 8usize;
        let version = read_u32(prefix, &mut cursor)?;
        if version != VERSION {
            return Err(V2RecordError::UnsupportedVersion(version));
        }
        let metadata_len = read_u32(prefix, &mut cursor)? as usize;
        let snapshot_len = read_u64(prefix, &mut cursor)?;
        let undo_len = read_u64(prefix, &mut cursor)?;
        if metadata_len > MAX_METADATA_BYTES {
            return Err(V2RecordError::MetadataTooLarge);
        }
        if snapshot_len > MAX_SNAPSHOT_BYTES {
            return Err(V2RecordError::SnapshotTooLarge);
        }
        if undo_len > MAX_UNDO_BYTES {
            return Err(V2RecordError::UndoTooLarge);
        }
        let total = HEADER_BYTES
            .checked_add(metadata_len)
            .and_then(|n| n.checked_add(usize::try_from(snapshot_len).ok()?))
            .and_then(|n| n.checked_add(usize::try_from(undo_len).ok()?))
            .and_then(|n| n.checked_add(CHECKSUM_BYTES))
            .ok_or(V2RecordError::LengthOverflow)?;
        if total > MAX_V2_RECORD_BYTES {
            return Err(V2RecordError::LengthOverflow);
        }
        Ok(total)
    }

    /// Decode the first record in a byte stream and return bytes consumed.
    pub fn decode_prefix(bytes: &[u8]) -> Result<(Self, usize), V2RecordError> {
        let record_len = Self::encoded_len_from_prefix(bytes)?;
        if bytes.len() < record_len {
            return Err(V2RecordError::Truncated);
        }
        let record = Self::deserialize(&bytes[..record_len])?;
        Ok((record, record_len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chainstate_transition::{ChainTip, TransitionKind};

    fn sample() -> ChainstateV2Record {
        let tip = ChainTip {
            height: 7,
            hash: [7; 32],
            cumulative_subsidy_issued: 35,
        };
        ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 0,
                kind: TransitionKind::Checkpoint,
                previous_tip: None,
                transition_parent_hash: [0; 32],
                resulting_tip: tip,
            },
            snapshot: b"encoded-utxo-snapshot".to_vec(),
            undo_payload: Vec::new(),
        }
    }

    #[test]
    fn prefix_decoder_finds_record_boundary_and_allows_following_record() {
        let first = sample().serialize().unwrap();
        let second = sample().serialize().unwrap();
        let mut stream = first.clone();
        stream.extend_from_slice(&second);
        assert_eq!(
            ChainstateV2Record::encoded_len_from_prefix(&stream[..HEADER_BYTES]).unwrap(),
            first.len()
        );
        let (decoded, consumed) = ChainstateV2Record::decode_prefix(&stream).unwrap();
        assert_eq!(decoded, sample());
        assert_eq!(consumed, first.len());
        let (decoded_second, consumed_second) =
            ChainstateV2Record::decode_prefix(&stream[consumed..]).unwrap();
        assert_eq!(decoded_second, sample());
        assert_eq!(consumed_second, second.len());
    }

    #[test]
    fn prefix_decoder_treats_partial_final_record_as_truncated() {
        let encoded = sample().serialize().unwrap();
        assert_eq!(
            ChainstateV2Record::decode_prefix(&encoded[..HEADER_BYTES - 1]),
            Err(V2RecordError::Truncated)
        );
        assert_eq!(
            ChainstateV2Record::decode_prefix(&encoded[..encoded.len() - 1]),
            Err(V2RecordError::Truncated)
        );
    }

    #[test]
    fn v2_record_roundtrips_all_components() {
        let record = sample();
        assert_eq!(
            ChainstateV2Record::deserialize(&record.serialize().unwrap()),
            Ok(record)
        );
    }

    #[test]
    fn v2_record_rejects_truncation_and_trailing_bytes() {
        let encoded = sample().serialize().unwrap();
        assert_eq!(
            ChainstateV2Record::deserialize(&encoded[..encoded.len() - 1]),
            Err(V2RecordError::ChecksumMismatch)
        );
        let mut trailing = encoded;
        let checksum_at = trailing.len() - CHECKSUM_BYTES;
        trailing.insert(checksum_at, 0xaa);
        let checksum = checksum64(&trailing[..trailing.len() - CHECKSUM_BYTES]);
        let end = trailing.len();
        trailing[end - CHECKSUM_BYTES..].copy_from_slice(&checksum.to_le_bytes());
        assert_eq!(
            ChainstateV2Record::deserialize(&trailing),
            Err(V2RecordError::TrailingBytes)
        );
    }

    #[test]
    fn v2_record_rejects_corruption_and_unknown_version() {
        let encoded = sample().serialize().unwrap();
        let mut corrupt = encoded.clone();
        corrupt[HEADER_BYTES] ^= 1;
        assert_eq!(
            ChainstateV2Record::deserialize(&corrupt),
            Err(V2RecordError::ChecksumMismatch)
        );

        let mut unknown = encoded;
        unknown[8..12].copy_from_slice(&99u32.to_le_bytes());
        let checksum = checksum64(&unknown[..unknown.len() - CHECKSUM_BYTES]);
        let end = unknown.len();
        unknown[end - CHECKSUM_BYTES..].copy_from_slice(&checksum.to_le_bytes());
        assert_eq!(
            ChainstateV2Record::deserialize(&unknown),
            Err(V2RecordError::UnsupportedVersion(99))
        );
    }

    #[test]
    fn v2_record_rejects_bad_magic() {
        let mut encoded = sample().serialize().unwrap();
        encoded[0] ^= 1;
        let checksum = checksum64(&encoded[..encoded.len() - CHECKSUM_BYTES]);
        let end = encoded.len();
        encoded[end - CHECKSUM_BYTES..].copy_from_slice(&checksum.to_le_bytes());
        assert_eq!(
            ChainstateV2Record::deserialize(&encoded),
            Err(V2RecordError::InvalidMagic)
        );
    }
}
