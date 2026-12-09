//! Versioned, checksummed UTXO snapshots with same-directory atomic publication.
//!
//! This is a single-writer snapshot prototype, not a transactional database or
//! an append-only block/undo store. The checksum detects accidental corruption;
//! it is not cryptographic authentication. A snapshot does not contain chain
//! metadata, block undo records, or a chain tip.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::transaction::{OutPoint, TxOutput};
use crate::utxo::UtxoSet;

const MAGIC: &[u8; 8] = b"SPNDUTXO";
const FORMAT_VERSION: u32 = 1;
const CHECKSUM_BYTES: usize = 8;
const MAX_RECORDS: u64 = 10_000_000;
const MAX_SCRIPT_BYTES: usize = 1_048_576;
const MAX_SNAPSHOT_BYTES: u64 = 1_073_741_824;

/// Snapshot decoding failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    InvalidMagic,
    UnsupportedVersion(u32),
    Truncated,
    TrailingBytes,
    ChecksumMismatch,
    TooManyRecords,
    ScriptTooLarge,
    DuplicateOutPoint,
    LengthOverflow,
}

/// I/O or snapshot-format failure.
#[derive(Debug)]
pub enum UtxoStoreError {
    Io(io::Error),
    Snapshot(SnapshotError),
}

impl From<io::Error> for UtxoStoreError {
    fn from(error: io::Error) -> Self { Self::Io(error) }
}

impl From<SnapshotError> for UtxoStoreError {
    fn from(error: SnapshotError) -> Self { Self::Snapshot(error) }
}

/// Load and atomically replace a single UTXO snapshot file.
pub struct UtxoStore;

impl UtxoStore {
    /// Load a snapshot, rejecting unsupported, truncated, oversized, or
    /// corrupted files. A missing file is returned as an I/O error.
    pub fn load(path: impl AsRef<Path>) -> Result<UtxoSet, UtxoStoreError> {
        let path = path.as_ref();
        let metadata = fs::metadata(path)?;
        if metadata.len() > MAX_SNAPSHOT_BYTES {
            return Err(SnapshotError::TooManyRecords.into());
        }
        let bytes = fs::read(path)?;
        decode_snapshot(&bytes).map_err(Into::into)
    }

    /// Persist a complete snapshot using a sibling temporary file, file sync,
    /// rename, and (on Unix) parent-directory sync.
    ///
    /// Only one writer may publish to a given path at a time. The parent
    /// directory must already exist. The rename is performed on the same
    /// filesystem so readers see the old or new complete snapshot on platforms
    /// that provide atomic replacement rename semantics.
    pub fn save_atomic(
        path: impl AsRef<Path>,
        set: &UtxoSet,
    ) -> Result<(), UtxoStoreError> {
        let path = path.as_ref();
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        if !parent.is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "snapshot parent directory does not exist").into());
        }
        let bytes = encode_snapshot(set)?;
        let file_name = path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "snapshot path must name a file")
        })?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)
            .unwrap_or_default().as_nanos();

        let mut temporary: Option<PathBuf> = None;
        let mut file: Option<File> = None;
        for attempt in 0..32u32 {
            let name = format!(".{}.{}.{}.{}.tmp", file_name.to_string_lossy(), std::process::id(), stamp, attempt);
            let candidate = parent.join(name);
            match OpenOptions::new().write(true).create_new(true).open(&candidate) {
                Ok(created) => {
                    temporary = Some(candidate);
                    file = Some(created);
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        let temporary = temporary.ok_or_else(|| io::Error::new(io::ErrorKind::AlreadyExists, "could not allocate unique snapshot temporary file"))?;
        let write_result = (|| -> io::Result<()> {
            let mut created = file.expect("temporary file is set with its path");
            created.write_all(&bytes)?;
            created.sync_all()?;
            drop(created);
            fs::rename(&temporary, path)?;
            #[cfg(unix)]
            File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        write_result.map_err(Into::into)
    }
}

fn encode_snapshot(set: &UtxoSet) -> Result<Vec<u8>, SnapshotError> {
    let count = u64::try_from(set.len()).map_err(|_| SnapshotError::LengthOverflow)?;
    if count > MAX_RECORDS { return Err(SnapshotError::TooManyRecords); }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    bytes.extend_from_slice(&count.to_le_bytes());
    for (outpoint, utxo) in set.snapshot_entries() {
        let script = &utxo.output.locking_script;
        if script.len() > MAX_SCRIPT_BYTES { return Err(SnapshotError::ScriptTooLarge); }
        let script_len = u32::try_from(script.len()).map_err(|_| SnapshotError::LengthOverflow)?;
        bytes.extend_from_slice(&outpoint.transaction_id);
        bytes.extend_from_slice(&outpoint.output_index.to_le_bytes());
        bytes.extend_from_slice(&utxo.output.value.to_le_bytes());
        bytes.extend_from_slice(&script_len.to_le_bytes());
        bytes.extend_from_slice(script);
    }
    let checksum = checksum64(&bytes);
    bytes.extend_from_slice(&checksum.to_le_bytes());
    if bytes.len() as u64 > MAX_SNAPSHOT_BYTES { return Err(SnapshotError::TooManyRecords); }
    Ok(bytes)
}

fn decode_snapshot(bytes: &[u8]) -> Result<UtxoSet, SnapshotError> {
    if bytes.len() < MAGIC.len() + 4 + 8 + CHECKSUM_BYTES {
        return Err(SnapshotError::Truncated);
    }
    let payload_len = bytes.len() - CHECKSUM_BYTES;
    let (payload, checksum_bytes) = bytes.split_at(payload_len);
    let expected = u64::from_le_bytes(checksum_bytes.try_into().map_err(|_| SnapshotError::Truncated)?);
    if checksum64(payload) != expected { return Err(SnapshotError::ChecksumMismatch); }

    let mut cursor = 0usize;
    if take(payload, &mut cursor, 8)? != MAGIC { return Err(SnapshotError::InvalidMagic); }
    let version = read_u32(payload, &mut cursor)?;
    if version != FORMAT_VERSION { return Err(SnapshotError::UnsupportedVersion(version)); }
    let count = read_u64(payload, &mut cursor)?;
    if count > MAX_RECORDS { return Err(SnapshotError::TooManyRecords); }

    let mut set = UtxoSet::new();
    for _ in 0..count {
        let transaction_id: [u8; 32] = take(payload, &mut cursor, 32)?
            .try_into().map_err(|_| SnapshotError::Truncated)?;
        let output_index = read_u32(payload, &mut cursor)?;
        let value = read_u64(payload, &mut cursor)?;
        let script_len = read_u32(payload, &mut cursor)? as usize;
        if script_len > MAX_SCRIPT_BYTES { return Err(SnapshotError::ScriptTooLarge); }
        let locking_script = take(payload, &mut cursor, script_len)?.to_vec();
        let outpoint = OutPoint { transaction_id, output_index };
        set.insert_trusted(outpoint, TxOutput { value, locking_script })
            .map_err(|_| SnapshotError::DuplicateOutPoint)?;
    }
    if cursor != payload.len() { return Err(SnapshotError::TrailingBytes); }
    Ok(set)
}

fn take<'a>(bytes: &'a [u8], cursor: &mut usize, length: usize) -> Result<&'a [u8], SnapshotError> {
    let end = cursor.checked_add(length).ok_or(SnapshotError::LengthOverflow)?;
    let value = bytes.get(*cursor..end).ok_or(SnapshotError::Truncated)?;
    *cursor = end;
    Ok(value)
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, SnapshotError> {
    Ok(u32::from_le_bytes(take(bytes, cursor, 4)?.try_into().map_err(|_| SnapshotError::Truncated)?))
}

fn read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, SnapshotError> {
    Ok(u64::from_le_bytes(take(bytes, cursor, 8)?.try_into().map_err(|_| SnapshotError::Truncated)?))
}

// FNV-1a is used only for accidental-corruption detection, never consensus or security.
fn checksum64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_path() -> PathBuf {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("sleeppanda-utxo-{}-{nonce}.dat", std::process::id()))
    }

    #[test]
    fn snapshot_roundtrip_preserves_deterministic_utxo_state() {
        let path = test_path();
        let mut set = UtxoSet::new();
        set.insert_trusted(
            OutPoint { transaction_id: [7; 32], output_index: 3 },
            TxOutput { value: 42_000, locking_script: vec![0x51, 0x21, 0xac] },
        ).unwrap();
        set.insert_trusted(
            OutPoint { transaction_id: [2; 32], output_index: 0 },
            TxOutput { value: 9, locking_script: vec![] },
        ).unwrap();

        UtxoStore::save_atomic(&path, &set).unwrap();
        let loaded = UtxoStore::load(&path).unwrap();
        assert_eq!(loaded, set);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_corrupted_snapshot_checksum() {
        let mut set = UtxoSet::new();
        set.insert_trusted(
            OutPoint { transaction_id: [1; 32], output_index: 0 },
            TxOutput { value: 1, locking_script: vec![1] },
        ).unwrap();
        let mut bytes = encode_snapshot(&set).unwrap();
        bytes[20] ^= 1;
        assert_eq!(decode_snapshot(&bytes), Err(SnapshotError::ChecksumMismatch));
    }

    #[test]
    fn rejects_truncated_snapshot() {
        assert_eq!(decode_snapshot(b"SPNDUTXO"), Err(SnapshotError::Truncated));
    }

    #[test]
    fn rejects_trailing_bytes_even_with_valid_checksum() {
        let mut set = UtxoSet::new();
        set.insert_trusted(
            OutPoint { transaction_id: [3; 32], output_index: 0 },
            TxOutput { value: 10, locking_script: vec![] },
        ).unwrap();
        let mut bytes = encode_snapshot(&set).unwrap();
        let checksum_at = bytes.len() - CHECKSUM_BYTES;
        bytes.insert(checksum_at, 0xaa);
        let new_checksum = checksum64(&bytes[..bytes.len() - CHECKSUM_BYTES]);
        let end = bytes.len();
        bytes[end - CHECKSUM_BYTES..].copy_from_slice(&new_checksum.to_le_bytes());
        assert_eq!(decode_snapshot(&bytes), Err(SnapshotError::TrailingBytes));
    }

    #[test]
    fn atomic_save_replaces_existing_snapshot() {
        let path = test_path();
        let mut first = UtxoSet::new();
        first.insert_trusted(OutPoint { transaction_id: [1; 32], output_index: 0 },
            TxOutput { value: 1, locking_script: vec![] }).unwrap();
        UtxoStore::save_atomic(&path, &first).unwrap();

        let mut second = UtxoSet::new();
        second.insert_trusted(OutPoint { transaction_id: [2; 32], output_index: 0 },
            TxOutput { value: 2, locking_script: vec![] }).unwrap();
        UtxoStore::save_atomic(&path, &second).unwrap();
        assert_eq!(UtxoStore::load(&path).unwrap(), second);
        fs::remove_file(path).unwrap();
    }
}
