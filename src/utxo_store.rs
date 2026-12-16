//! Versioned, checksummed UTXO snapshots with same-directory atomic publication.
//!
//! This is a single-writer snapshot prototype, not a transactional database or
//! an append-only block/undo store. The checksum detects accidental corruption;
//! it is not cryptographic authentication. A snapshot does not contain chain
//! metadata, block undo records, or a chain tip.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::chainstate_journal_reader::{scan_mixed_journal, MixedJournalError};
use crate::chainstate_transition::{ChainTip, ChainstateTransition, TransitionKind};
use crate::chainstate_v2_record::ChainstateV2Record;
use crate::transaction::{OutPoint, Transaction, TxOutput};
use crate::utxo::{BlockUndo, CoinbaseOrigin, UndoCodecError, UtxoError, UtxoSet};

const MAGIC: &[u8; 8] = b"SPNDUTXO";
const FORMAT_VERSION: u32 = 2;
const CHECKSUM_BYTES: usize = 8;
const MAX_RECORDS: u64 = 10_000_000;
const MAX_SCRIPT_BYTES: usize = 1_048_576;
const MAX_SNAPSHOT_BYTES: u64 = 1_073_741_824;
const MAX_JOURNAL_BYTES: u64 = MAX_SNAPSHOT_BYTES * 10;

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
    InvalidOriginTag,
}

/// I/O or snapshot-format failure.
#[derive(Debug)]
pub enum UtxoStoreError {
    Io(io::Error),
    Snapshot(SnapshotError),
    Journal(JournalError),
    MixedJournal(MixedJournalError),
    Undo(UndoCodecError),
    Utxo(UtxoError),
}

impl From<io::Error> for UtxoStoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<MixedJournalError> for UtxoStoreError {
    fn from(error: MixedJournalError) -> Self {
        Self::MixedJournal(error)
    }
}

impl From<JournalError> for UtxoStoreError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<UtxoError> for UtxoStoreError {
    fn from(error: UtxoError) -> Self {
        Self::Utxo(error)
    }
}

impl From<UndoCodecError> for UtxoStoreError {
    fn from(error: UndoCodecError) -> Self {
        Self::Undo(error)
    }
}

impl From<SnapshotError> for UtxoStoreError {
    fn from(error: SnapshotError) -> Self {
        Self::Snapshot(error)
    }
}

/// Acquire a process-wide exclusive lock associated with a journal path.
/// The separate lock file is stable across journal truncation/replacement.
/// File-like sink whose successful sync marks the appended frame durable.
trait JournalSync: Write {
    fn sync_data(&mut self) -> io::Result<()>;
}

impl JournalSync for File {
    fn sync_data(&mut self) -> io::Result<()> {
        File::sync_data(self)
    }
}

/// Append a complete frame and acknowledge it only after the sink sync succeeds.
/// Kept generic so tests can inject short writes and sync failures.
fn check_journal_growth(
    current_len: u64,
    additional_len: usize,
    max_bytes: u64,
) -> Result<(), UtxoStoreError> {
    let additional_len = u64::try_from(additional_len)
        .map_err(|_| UtxoStoreError::Journal(JournalError::InvalidLength))?;
    let final_len = current_len
        .checked_add(additional_len)
        .ok_or(UtxoStoreError::Journal(JournalError::InvalidLength))?;
    if final_len > max_bytes {
        return Err(UtxoStoreError::Journal(JournalError::InvalidLength));
    }
    Ok(())
}

fn append_synced_frame<W: JournalSync>(writer: &mut W, frame: &[u8]) -> io::Result<()> {
    writer.write_all(frame)?;
    writer.sync_data()
}

/// Read a journal without allowing a concurrent file growth to bypass its size cap.
fn read_bounded_journal(path: &Path) -> Result<Vec<u8>, UtxoStoreError> {
    let metadata = fs::metadata(path)?;
    if metadata.len() > MAX_JOURNAL_BYTES {
        return Err(UtxoStoreError::Journal(JournalError::InvalidLength));
    }
    let read_limit = MAX_JOURNAL_BYTES
        .checked_add(1)
        .ok_or(UtxoStoreError::Journal(JournalError::InvalidLength))?;
    let mut bytes = Vec::new();
    File::open(path)?.take(read_limit).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JOURNAL_BYTES {
        return Err(UtxoStoreError::Journal(JournalError::InvalidLength));
    }
    Ok(bytes)
}

fn acquire_journal_lock(path: &Path) -> io::Result<File> {
    let mut lock_name = path.as_os_str().to_os_string();
    lock_name.push(".lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(PathBuf::from(lock_name))?;
    lock_file.lock()?;
    Ok(lock_file)
}

/// Read a snapshot while enforcing its byte limit even if the file grows
/// after the initial metadata check.
fn read_bounded_snapshot(path: &Path, max_bytes: u64) -> Result<Vec<u8>, UtxoStoreError> {
    let metadata = fs::metadata(path)?;
    if metadata.len() > max_bytes {
        return Err(SnapshotError::TooManyRecords.into());
    }
    let read_limit = max_bytes
        .checked_add(1)
        .ok_or(SnapshotError::TooManyRecords)?;
    let mut bytes = Vec::new();
    File::open(path)?.take(read_limit).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(SnapshotError::TooManyRecords.into());
    }
    Ok(bytes)
}

/// Load and atomically replace a single UTXO snapshot file.
pub struct UtxoStore;

impl UtxoStore {
    /// Load a snapshot, rejecting unsupported, truncated, oversized, or
    /// corrupted files. A missing file is returned as an I/O error.
    pub fn load(path: impl AsRef<Path>) -> Result<UtxoSet, UtxoStoreError> {
        let bytes = read_bounded_snapshot(path.as_ref(), MAX_SNAPSHOT_BYTES)?;
        decode_snapshot(&bytes).map_err(Into::into)
    }

    /// Persist a complete snapshot using a sibling temporary file, file sync,
    /// rename, and (on Unix) parent-directory sync.
    ///
    /// This legacy snapshot writer is crate-private: active chainstate must be
    /// changed through the validated block/journal commit path, not by
    /// independently replacing a UTXO snapshot. Only one writer may publish
    /// to a given path at a time. The parent directory must already exist.
    /// The rename is performed on the same filesystem so readers see the old
    /// or new complete snapshot on platforms that provide atomic replacement.
    pub(crate) fn save_atomic(path: impl AsRef<Path>, set: &UtxoSet) -> Result<(), UtxoStoreError> {
        let path = path.as_ref();
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if !parent.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "snapshot parent directory does not exist",
            )
            .into());
        }
        let bytes = encode_snapshot(set)?;
        let file_name = path.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "snapshot path must name a file",
            )
        })?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();

        let mut temporary: Option<PathBuf> = None;
        let mut file: Option<File> = None;
        for attempt in 0..32u32 {
            let name = format!(
                ".{}.{}.{}.{}.tmp",
                file_name.to_string_lossy(),
                std::process::id(),
                stamp,
                attempt
            );
            let candidate = parent.join(name);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(created) => {
                    temporary = Some(candidate);
                    file = Some(created);
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        let temporary = temporary.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "could not allocate unique snapshot temporary file",
            )
        })?;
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

fn check_snapshot_growth(
    current_len: usize,
    additional_len: usize,
    max_bytes: u64,
) -> Result<(), SnapshotError> {
    let final_len = current_len
        .checked_add(additional_len)
        .and_then(|length| length.checked_add(CHECKSUM_BYTES))
        .ok_or(SnapshotError::LengthOverflow)?;
    if u64::try_from(final_len).map_err(|_| SnapshotError::LengthOverflow)? > max_bytes {
        return Err(SnapshotError::TooManyRecords);
    }
    Ok(())
}

fn encode_snapshot(set: &UtxoSet) -> Result<Vec<u8>, SnapshotError> {
    let count = u64::try_from(set.len()).map_err(|_| SnapshotError::LengthOverflow)?;
    if count > MAX_RECORDS {
        return Err(SnapshotError::TooManyRecords);
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    bytes.extend_from_slice(&count.to_le_bytes());
    check_snapshot_growth(bytes.len(), 0, MAX_SNAPSHOT_BYTES)?;
    for (outpoint, utxo) in set.snapshot_entries() {
        let script = &utxo.output.locking_script;
        if script.len() > MAX_SCRIPT_BYTES {
            return Err(SnapshotError::ScriptTooLarge);
        }
        let origin_len = if utxo.coinbase_origin.is_some() {
            41
        } else {
            1
        };
        let record_len = 48usize
            .checked_add(script.len())
            .and_then(|length| length.checked_add(origin_len))
            .ok_or(SnapshotError::LengthOverflow)?;
        check_snapshot_growth(bytes.len(), record_len, MAX_SNAPSHOT_BYTES)?;
        let script_len = u32::try_from(script.len()).map_err(|_| SnapshotError::LengthOverflow)?;
        bytes.extend_from_slice(&outpoint.transaction_id);
        bytes.extend_from_slice(&outpoint.output_index.to_le_bytes());
        bytes.extend_from_slice(&utxo.output.value.to_le_bytes());
        bytes.extend_from_slice(&script_len.to_le_bytes());
        bytes.extend_from_slice(script);
        match (utxo.origin_metadata_known, utxo.coinbase_origin) {
            (false, _) => bytes.push(2),
            (true, None) => bytes.push(0),
            (true, Some(origin)) => {
                bytes.push(1);
                bytes.extend_from_slice(&origin.block_hash);
                bytes.extend_from_slice(&origin.height.to_le_bytes());
            }
        }
    }
    let checksum = checksum64(&bytes);
    bytes.extend_from_slice(&checksum.to_le_bytes());
    if bytes.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::TooManyRecords);
    }
    Ok(bytes)
}

fn decode_snapshot(bytes: &[u8]) -> Result<UtxoSet, SnapshotError> {
    if bytes.len() < MAGIC.len() + 4 + 8 + CHECKSUM_BYTES {
        return Err(SnapshotError::Truncated);
    }
    let payload_len = bytes.len() - CHECKSUM_BYTES;
    let (payload, checksum_bytes) = bytes.split_at(payload_len);
    let expected = u64::from_le_bytes(
        checksum_bytes
            .try_into()
            .map_err(|_| SnapshotError::Truncated)?,
    );
    if checksum64(payload) != expected {
        return Err(SnapshotError::ChecksumMismatch);
    }

    let mut cursor = 0usize;
    if take(payload, &mut cursor, 8)? != MAGIC {
        return Err(SnapshotError::InvalidMagic);
    }
    let version = read_u32(payload, &mut cursor)?;
    if version != 1 && version != FORMAT_VERSION {
        return Err(SnapshotError::UnsupportedVersion(version));
    }
    let count = read_u64(payload, &mut cursor)?;
    if count > MAX_RECORDS {
        return Err(SnapshotError::TooManyRecords);
    }

    let mut set = UtxoSet::new();
    for _ in 0..count {
        let transaction_id: [u8; 32] = take(payload, &mut cursor, 32)?
            .try_into()
            .map_err(|_| SnapshotError::Truncated)?;
        let output_index = read_u32(payload, &mut cursor)?;
        let value = read_u64(payload, &mut cursor)?;
        let script_len = read_u32(payload, &mut cursor)? as usize;
        if script_len > MAX_SCRIPT_BYTES {
            return Err(SnapshotError::ScriptTooLarge);
        }
        let locking_script = take(payload, &mut cursor, script_len)?.to_vec();
        let (origin, metadata_known) = if version == 1 {
            (None, false)
        } else {
            match take(payload, &mut cursor, 1)?[0] {
                0 => (None, true),
                1 => {
                    let block_hash = take(payload, &mut cursor, 32)?
                        .try_into()
                        .map_err(|_| SnapshotError::Truncated)?;
                    let height = read_u64(payload, &mut cursor)?;
                    (Some(CoinbaseOrigin { block_hash, height }), true)
                }
                2 => (None, false),
                _ => return Err(SnapshotError::InvalidOriginTag),
            }
        };
        let outpoint = OutPoint {
            transaction_id,
            output_index,
        };
        let output = TxOutput {
            value,
            locking_script,
        };
        let inserted = match (origin, metadata_known) {
            (Some(origin), true) => {
                set.insert_trusted_with_coinbase_origin(outpoint, output, origin)
            }
            (None, true) => set.insert_trusted(outpoint, output),
            (None, false) => set.insert_legacy_unknown_origin(outpoint, output),
            (Some(_), false) => return Err(SnapshotError::InvalidOriginTag),
        };
        inserted.map_err(|_| SnapshotError::DuplicateOutPoint)?;
    }
    if cursor != payload.len() {
        return Err(SnapshotError::TrailingBytes);
    }
    Ok(set)
}

fn take<'a>(bytes: &'a [u8], cursor: &mut usize, length: usize) -> Result<&'a [u8], SnapshotError> {
    let end = cursor
        .checked_add(length)
        .ok_or(SnapshotError::LengthOverflow)?;
    let value = bytes.get(*cursor..end).ok_or(SnapshotError::Truncated)?;
    *cursor = end;
    Ok(value)
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, SnapshotError> {
    Ok(u32::from_le_bytes(
        take(bytes, cursor, 4)?
            .try_into()
            .map_err(|_| SnapshotError::Truncated)?,
    ))
}

fn read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, SnapshotError> {
    Ok(u64::from_le_bytes(
        take(bytes, cursor, 8)?
            .try_into()
            .map_err(|_| SnapshotError::Truncated)?,
    ))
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
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "sleeppanda-utxo-{}-{nonce}.dat",
            std::process::id()
        ))
    }

    fn journal_path() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "sleeppanda-chainstate-test-{}-{nonce}.wal",
            std::process::id()
        ))
    }

    #[test]
    fn journal_growth_check_rejects_append_past_read_limit() {
        assert!(check_journal_growth(8, 2, 10).is_ok());
        assert!(matches!(
            check_journal_growth(8, 3, 10),
            Err(UtxoStoreError::Journal(JournalError::InvalidLength))
        ));
        assert!(matches!(
            check_journal_growth(u64::MAX, 1, u64::MAX),
            Err(UtxoStoreError::Journal(JournalError::InvalidLength))
        ));
    }

    fn state(value: u64) -> UtxoSet {
        let mut set = UtxoSet::new();
        set.insert_trusted(
            OutPoint {
                transaction_id: [value as u8; 32],
                output_index: 0,
            },
            TxOutput {
                value,
                locking_script: vec![0x51],
            },
        )
        .unwrap();
        set
    }

    fn checkpoint_record() -> ChainstateV2Record {
        ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 0,
                kind: TransitionKind::Checkpoint,
                previous_tip: None,
                transition_parent_hash: [0; 32],
                resulting_tip: ChainTip {
                    height: 0,
                    hash: [1; 32],
                    cumulative_subsidy_issued: 0,
                },
            },
            snapshot: encode_snapshot(&state(1)).unwrap(),
            undo_payload: Vec::new(),
        }
    }

    fn next_connect_record() -> ChainstateV2Record {
        ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 1,
                kind: TransitionKind::Connect,
                previous_tip: Some(ChainTip {
                    height: 0,
                    hash: [1; 32],
                    cumulative_subsidy_issued: 0,
                }),
                transition_parent_hash: [1; 32],
                resulting_tip: ChainTip {
                    height: 1,
                    hash: [2; 32],
                    cumulative_subsidy_issued: 5,
                },
            },
            snapshot: encode_snapshot(&state(2)).unwrap(),
            undo_payload: BlockUndo::default().serialize().unwrap(),
        }
    }

    fn seed_v2_active_tip(path: &Path, utxos: &UtxoSet) -> (ChainTip, ChainTip) {
        let genesis = ChainTip {
            height: 0,
            hash: [1; 32],
            cumulative_subsidy_issued: 0,
        };
        let active = ChainTip {
            height: 1,
            hash: [2; 32],
            cumulative_subsidy_issued: 5,
        };
        let checkpoint = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 0,
                kind: TransitionKind::Checkpoint,
                previous_tip: None,
                transition_parent_hash: [0; 32],
                resulting_tip: genesis,
            },
            snapshot: encode_snapshot(utxos).unwrap(),
            undo_payload: Vec::new(),
        };
        ChainstateJournal::append_v2_record(path, &checkpoint).unwrap();
        let connect = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 1,
                kind: TransitionKind::Connect,
                previous_tip: Some(genesis),
                transition_parent_hash: genesis.hash,
                resulting_tip: active,
            },
            snapshot: encode_snapshot(utxos).unwrap(),
            undo_payload: BlockUndo::default().serialize().unwrap(),
        };
        ChainstateJournal::append_v2_record(path, &connect).unwrap();
        (genesis, active)
    }

    #[test]
    fn snapshot_growth_check_rejects_oversized_record_before_append() {
        assert_eq!(
            check_snapshot_growth(20, 12, 39),
            Err(SnapshotError::TooManyRecords)
        );
        assert_eq!(check_snapshot_growth(20, 11, 39), Ok(()));
    }

    #[test]
    fn snapshot_bounded_read_rejects_file_larger_than_limit() {
        let path = test_path();
        fs::write(&path, [1, 2, 3, 4]).unwrap();
        assert!(matches!(
            read_bounded_snapshot(&path, 3),
            Err(UtxoStoreError::Snapshot(SnapshotError::TooManyRecords))
        ));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn journal_append_waits_until_recovery_validation_releases_lock() {
        use std::sync::mpsc;
        use std::time::Duration;

        let path = journal_path();
        ChainstateJournal::append_v2_record(&path, &checkpoint_record()).unwrap();

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let recovery_path = path.clone();
        let recovery = std::thread::spawn(move || {
            ChainstateJournal::with_recovered_mixed(recovery_path, |_checkpoint| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok::<_, ()>(())
            })
            .unwrap()
            .unwrap();
        });

        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let (attempted_tx, attempted_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();
        let append_path = path.clone();
        let append = std::thread::spawn(move || {
            attempted_tx.send(()).unwrap();
            let result = ChainstateJournal::append_v2_record(append_path, &next_connect_record());
            finished_tx.send(result.is_ok()).unwrap();
        });

        attempted_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(finished_rx
            .recv_timeout(Duration::from_millis(100))
            .is_err());
        release_tx.send(()).unwrap();
        recovery.join().unwrap();
        assert!(finished_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        append.join().unwrap();

        let _ = fs::remove_file(&path);
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let _ = fs::remove_file(PathBuf::from(lock_path));
    }

    #[test]
    fn loads_undo_for_exact_historical_tip() {
        let path = journal_path();
        ChainstateJournal::append_v2_record(&path, &checkpoint_record()).unwrap();
        let connect = next_connect_record();
        let expected_tip = connect.transition.resulting_tip;
        ChainstateJournal::append_v2_record(&path, &connect).unwrap();

        let loaded = ChainstateJournal::load_undo_for_tip(&path, expected_tip).unwrap();
        assert_eq!(loaded, BlockUndo::default());

        let _ = fs::remove_file(&path);
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let _ = fs::remove_file(PathBuf::from(lock_path));
    }

    #[test]
    fn undo_lookup_rejects_missing_or_mismatched_tip_metadata() {
        let path = journal_path();
        ChainstateJournal::append_v2_record(&path, &checkpoint_record()).unwrap();
        let connect = next_connect_record();
        let tip = connect.transition.resulting_tip;
        ChainstateJournal::append_v2_record(&path, &connect).unwrap();

        assert!(matches!(
            ChainstateJournal::load_undo_for_tip(
                &path,
                ChainTip {
                    hash: [8; 32],
                    ..tip
                },
            ),
            Err(UtxoStoreError::Journal(JournalError::UndoNotFound))
        ));
        assert!(matches!(
            ChainstateJournal::load_undo_for_tip(
                &path,
                ChainTip {
                    cumulative_subsidy_issued: 6,
                    ..tip
                },
            ),
            Err(UtxoStoreError::Journal(JournalError::UndoTipMismatch))
        ));
        assert!(matches!(
            ChainstateJournal::load_undo_for_tip(
                &path,
                ChainTip {
                    height: 0,
                    ..checkpoint_record().transition.resulting_tip
                },
            ),
            Err(UtxoStoreError::Journal(JournalError::UndoNotFound))
        ));

        let _ = fs::remove_file(&path);
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let _ = fs::remove_file(PathBuf::from(lock_path));
    }

    #[test]
    fn staged_reorganization_is_one_journal_transition_and_publishes_after_sync() {
        let path = journal_path();
        let mut active_utxos = state(1);
        let (common_ancestor, active_tip) = seed_v2_active_tip(&path, &active_utxos);
        let staged_utxos = state(3);
        let resulting_tip = ChainTip {
            height: 1,
            hash: [3; 32],
            cumulative_subsidy_issued: 5,
        };
        let sequence = ChainstateJournal::commit_reorganization_v2(
            &path,
            &mut active_utxos,
            active_tip,
            common_ancestor,
            resulting_tip,
            &staged_utxos,
            &[(resulting_tip, common_ancestor.hash, BlockUndo::default())],
        )
        .unwrap();
        assert_eq!(sequence, 2);
        assert_eq!(active_utxos, staged_utxos);
        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.sequence, 2);
        assert_eq!(recovered.height, resulting_tip.height);
        assert_eq!(recovered.block_hash, resulting_tip.hash);
        assert_eq!(recovered.utxos, staged_utxos);
        let bytes = fs::read(&path).unwrap();
        let (records, valid_end) = scan_mixed_journal(&bytes).unwrap();
        assert_eq!(valid_end, bytes.len());
        assert_eq!(records.len(), 3);
        assert_eq!(records[2].kind, TransitionKind::Reorganization);
        let _ = fs::remove_file(&path);
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let _ = fs::remove_file(PathBuf::from(lock_path));
    }

    #[test]
    fn reorganization_commit_rejects_inconsistent_undo_ancestry() {
        for invalid_case in 0..4 {
            let path = journal_path();
            let mut active_utxos = state(1);
            let (common_ancestor, active_tip) = seed_v2_active_tip(&path, &active_utxos);
            let resulting_tip = ChainTip {
                height: 4,
                hash: [5; 32],
                cumulative_subsidy_issued: 20,
            };
            let first_parent = if invalid_case == 0 {
                [99; 32]
            } else {
                common_ancestor.hash
            };
            let middle_parent = if invalid_case == 2 { [99; 32] } else { [3; 32] };
            let middle_tip = if invalid_case == 3 {
                ChainTip {
                    height: 5,
                    hash: [4; 32],
                    cumulative_subsidy_issued: 15,
                }
            } else {
                ChainTip {
                    height: 3,
                    hash: [4; 32],
                    cumulative_subsidy_issued: 15,
                }
            };
            let final_tip = if invalid_case == 1 {
                ChainTip {
                    height: 4,
                    hash: [8; 32],
                    cumulative_subsidy_issued: 20,
                }
            } else {
                resulting_tip
            };
            let undo_entries = vec![
                (
                    ChainTip {
                        height: 2,
                        hash: [3; 32],
                        cumulative_subsidy_issued: 10,
                    },
                    first_parent,
                    BlockUndo::default(),
                ),
                (middle_tip, middle_parent, BlockUndo::default()),
                (final_tip, [4; 32], BlockUndo::default()),
            ];
            let before = active_utxos.clone();
            let before_len = fs::metadata(&path).unwrap().len();

            assert!(matches!(
                ChainstateJournal::commit_reorganization_v2(
                    &path,
                    &mut active_utxos,
                    active_tip,
                    common_ancestor,
                    resulting_tip,
                    &state(4),
                    &undo_entries,
                ),
                Err(UtxoStoreError::Journal(JournalError::ParentHashMismatch))
            ));
            assert_eq!(active_utxos, before);
            assert_eq!(fs::metadata(&path).unwrap().len(), before_len);
            let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
            assert_eq!(recovered.block_hash, active_tip.hash);
            let _ = fs::remove_file(&path);
            let mut lock_path = path.as_os_str().to_os_string();
            lock_path.push(".lock");
            let _ = fs::remove_file(PathBuf::from(lock_path));
        }
    }

    #[test]
    fn reorganization_commit_rejects_stale_in_memory_state_without_mutation() {
        let path = journal_path();
        let original = state(99);
        let mut active_utxos = original.clone();
        let (common_ancestor, active_tip) = seed_v2_active_tip(&path, &state(1));
        let result = ChainstateJournal::commit_reorganization_v2(
            &path,
            &mut active_utxos,
            active_tip,
            common_ancestor,
            ChainTip {
                height: 1,
                hash: [3; 32],
                cumulative_subsidy_issued: 5,
            },
            &state(3),
            &[(
                ChainTip {
                    height: 1,
                    hash: [3; 32],
                    cumulative_subsidy_issued: 5,
                },
                common_ancestor.hash,
                BlockUndo::default(),
            )],
        );
        assert!(matches!(
            result,
            Err(UtxoStoreError::Journal(JournalError::ParentHashMismatch))
        ));
        assert_eq!(active_utxos, original);
        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.block_hash, active_tip.hash);
        let _ = fs::remove_file(&path);
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let _ = fs::remove_file(PathBuf::from(lock_path));
    }

    #[test]
    fn journal_lock_is_exclusive_across_file_handles() {
        let path = test_path();
        let first = acquire_journal_lock(&path).unwrap();
        let mut lock_name = path.as_os_str().to_os_string();
        lock_name.push(".lock");
        let second = OpenOptions::new()
            .read(true)
            .write(true)
            .open(PathBuf::from(lock_name))
            .unwrap();
        assert!(matches!(
            second.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(first);
        assert!(second.try_lock().is_ok());
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn snapshot_roundtrips_coinbase_origin_metadata() {
        let path = test_path();
        let mut set = UtxoSet::new();
        let point = OutPoint {
            transaction_id: [0x71; 32],
            output_index: 2,
        };
        let origin = CoinbaseOrigin {
            block_hash: [0x72; 32],
            height: 321,
        };
        set.insert_trusted_with_coinbase_origin(
            point,
            TxOutput {
                value: 42,
                locking_script: vec![0x51],
            },
            origin,
        )
        .unwrap();
        UtxoStore::save_atomic(&path, &set).unwrap();
        let loaded = UtxoStore::load(&path).unwrap();
        assert_eq!(loaded.get(&point).unwrap().coinbase_origin, Some(origin));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn snapshot_roundtrip_preserves_deterministic_utxo_state() {
        let path = test_path();
        let mut set = UtxoSet::new();
        set.insert_trusted(
            OutPoint {
                transaction_id: [7; 32],
                output_index: 3,
            },
            TxOutput {
                value: 42_000,
                locking_script: vec![0x51, 0x21, 0xac],
            },
        )
        .unwrap();
        set.insert_trusted(
            OutPoint {
                transaction_id: [2; 32],
                output_index: 0,
            },
            TxOutput {
                value: 9,
                locking_script: vec![],
            },
        )
        .unwrap();

        UtxoStore::save_atomic(&path, &set).unwrap();
        let loaded = UtxoStore::load(&path).unwrap();
        assert_eq!(loaded, set);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_corrupted_snapshot_checksum() {
        let mut set = UtxoSet::new();
        set.insert_trusted(
            OutPoint {
                transaction_id: [1; 32],
                output_index: 0,
            },
            TxOutput {
                value: 1,
                locking_script: vec![1],
            },
        )
        .unwrap();
        let mut bytes = encode_snapshot(&set).unwrap();
        bytes[20] ^= 1;
        assert_eq!(
            decode_snapshot(&bytes),
            Err(SnapshotError::ChecksumMismatch)
        );
    }

    #[test]
    fn rejects_truncated_snapshot() {
        assert_eq!(decode_snapshot(b"SPNDUTXO"), Err(SnapshotError::Truncated));
    }

    #[test]
    fn rejects_trailing_bytes_even_with_valid_checksum() {
        let mut set = UtxoSet::new();
        set.insert_trusted(
            OutPoint {
                transaction_id: [3; 32],
                output_index: 0,
            },
            TxOutput {
                value: 10,
                locking_script: vec![],
            },
        )
        .unwrap();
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
        first
            .insert_trusted(
                OutPoint {
                    transaction_id: [1; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 1,
                    locking_script: vec![],
                },
            )
            .unwrap();
        UtxoStore::save_atomic(&path, &first).unwrap();

        let mut second = UtxoSet::new();
        second
            .insert_trusted(
                OutPoint {
                    transaction_id: [2; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 2,
                    locking_script: vec![],
                },
            )
            .unwrap();
        UtxoStore::save_atomic(&path, &second).unwrap();
        assert_eq!(UtxoStore::load(&path).unwrap(), second);
        fs::remove_file(path).unwrap();
    }
}

const JOURNAL_MAGIC: &[u8; 8] = b"SPNDWAL1";
const JOURNAL_VERSION: u32 = 1;
const MAX_UNDO_BYTES: u64 = 64 * 1024 * 1024;
const JOURNAL_FIXED_BODY_BYTES: u64 = 4 + 8 + 8 + 32 + 32 + 16 + 8 + 8 + 8;

/// Metadata and state recovered from the last complete journal commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveredChainstate {
    pub sequence: u64,
    pub height: u64,
    pub block_hash: [u8; 32],
    pub cumulative_subsidy_issued: u128,
    pub utxos: UtxoSet,
    /// Versioned serialized `BlockUndo` data for the previous block.
    pub undo_payload: Vec<u8>,
}

impl RecoveredChainstate {
    /// Decode the previous block's reversible UTXO changes.
    pub fn decode_undo(&self) -> Result<BlockUndo, UtxoStoreError> {
        if self.undo_payload.starts_with(REORG_UNDO_BUNDLE_MAGIC) {
            let entries = decode_reorganization_undo_bundle(&self.undo_payload)?;
            let expected_tip = ChainTip {
                height: self.height,
                hash: self.block_hash,
                cumulative_subsidy_issued: self.cumulative_subsidy_issued,
            };
            return entries
                .into_iter()
                .find_map(|(tip, _, undo)| (tip == expected_tip).then_some(undo))
                .ok_or(UtxoStoreError::Journal(JournalError::UndoNotFound));
        }
        BlockUndo::deserialize(&self.undo_payload).map_err(UtxoStoreError::Undo)
    }
}

/// Errors from the append-only chainstate journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalError {
    CorruptRecord,
    UnsupportedVersion(u32),
    InvalidLength,
    ChecksumMismatch,
    SequenceDiscontinuity,
    HeightDiscontinuity,
    ParentHashMismatch,
    UndoTooLarge,
    SnapshotTooLarge,
    UndoNotFound,
    UndoTipMismatch,
}

const REORG_UNDO_BUNDLE_MAGIC: &[u8; 8] = b"SPNDURB1";
const REORG_UNDO_BUNDLE_VERSION: u32 = 2;
const MAX_REORG_UNDO_BUNDLE_ITEMS: usize = 100_000;
const MAX_REORG_UNDO_BUNDLE_BYTES: usize = 64 * 1024 * 1024;

fn encode_reorganization_undo_bundle(
    entries: &[(ChainTip, [u8; 32], BlockUndo)],
) -> Result<Vec<u8>, UtxoStoreError> {
    if entries.is_empty() || entries.len() > MAX_REORG_UNDO_BUNDLE_ITEMS {
        return Err(UtxoStoreError::Journal(JournalError::UndoTooLarge));
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(REORG_UNDO_BUNDLE_MAGIC);
    bytes.extend_from_slice(&REORG_UNDO_BUNDLE_VERSION.to_le_bytes());
    bytes.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    let mut previous_height: Option<u64> = None;
    let mut hashes = std::collections::BTreeSet::new();
    for (tip, parent_hash, undo) in entries {
        if tip.hash == [0; 32]
            || !hashes.insert(tip.hash)
            || previous_height.is_some_and(|height| height.checked_add(1) != Some(tip.height))
        {
            return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
        }
        previous_height = Some(tip.height);
        let payload = undo.serialize()?;
        let payload_len = u32::try_from(payload.len())
            .map_err(|_| UtxoStoreError::Journal(JournalError::UndoTooLarge))?;
        bytes.extend_from_slice(&tip.height.to_le_bytes());
        bytes.extend_from_slice(&tip.hash);
        bytes.extend_from_slice(&tip.cumulative_subsidy_issued.to_le_bytes());
        bytes.extend_from_slice(parent_hash);
        bytes.extend_from_slice(&payload_len.to_le_bytes());
        bytes.extend_from_slice(&payload);
        if bytes.len() > MAX_REORG_UNDO_BUNDLE_BYTES {
            return Err(UtxoStoreError::Journal(JournalError::UndoTooLarge));
        }
    }
    Ok(bytes)
}

fn decode_reorganization_undo_bundle(
    bytes: &[u8],
) -> Result<Vec<(ChainTip, [u8; 32], BlockUndo)>, UtxoStoreError> {
    if bytes.len() > MAX_REORG_UNDO_BUNDLE_BYTES
        || bytes.len() < 16
        || &bytes[..8] != REORG_UNDO_BUNDLE_MAGIC
    {
        return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if version != 1 && version != REORG_UNDO_BUNDLE_VERSION {
        return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
    }
    let count = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    if count == 0 || count > MAX_REORG_UNDO_BUNDLE_ITEMS {
        return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
    }
    let mut cursor = 16usize;
    let fixed_bytes = if version == 1 { 60 } else { 92 };
    // Do not reserve entries that cannot possibly fit in the remaining frame.
    if count > (bytes.len() - cursor) / fixed_bytes {
        return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
    }
    let mut entries = Vec::with_capacity(count);
    let mut hashes = std::collections::BTreeSet::new();
    let mut previous_height: Option<u64> = None;
    let mut previous_hash: Option<[u8; 32]> = None;
    for _ in 0..count {
        let fixed_bytes = if version == 1 { 60 } else { 92 };
        let fixed_end = cursor
            .checked_add(fixed_bytes)
            .ok_or(UtxoStoreError::Journal(JournalError::CorruptRecord))?;
        let fixed = bytes
            .get(cursor..fixed_end)
            .ok_or(UtxoStoreError::Journal(JournalError::CorruptRecord))?;
        let height = u64::from_le_bytes(fixed[0..8].try_into().unwrap());
        let hash: [u8; 32] = fixed[8..40].try_into().unwrap();
        let cumulative_subsidy_issued = u128::from_le_bytes(fixed[40..56].try_into().unwrap());
        let (parent_hash, payload_len) = if version == 1 {
            (
                [0; 32],
                u32::from_le_bytes(fixed[56..60].try_into().unwrap()) as usize,
            )
        } else {
            (
                fixed[56..88].try_into().unwrap(),
                u32::from_le_bytes(fixed[88..92].try_into().unwrap()) as usize,
            )
        };
        cursor = fixed_end;
        let payload_end = cursor
            .checked_add(payload_len)
            .ok_or(UtxoStoreError::Journal(JournalError::CorruptRecord))?;
        let payload = bytes
            .get(cursor..payload_end)
            .ok_or(UtxoStoreError::Journal(JournalError::CorruptRecord))?;
        if hash == [0; 32]
            || !hashes.insert(hash)
            || previous_height.is_some_and(|previous| previous.checked_add(1) != Some(height))
            || (version == 2
                && (parent_hash == [0; 32]
                    || previous_hash.is_some_and(|previous| parent_hash != previous)))
        {
            return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
        }
        previous_height = Some(height);
        previous_hash = Some(hash);
        let undo = BlockUndo::deserialize(payload)?;
        entries.push((
            ChainTip {
                height,
                hash,
                cumulative_subsidy_issued,
            },
            parent_hash,
            undo,
        ));
        cursor = payload_end;
    }
    if cursor != bytes.len() {
        return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
    }
    Ok(entries)
}
/// Append-only, single-writer journal of committed full chainstate after-images.
///
/// Each durable record contains chain-tip metadata, a complete UTXO snapshot,
/// and a versioned serialized `BlockUndo` payload. A record is acknowledged only
/// after sync_data succeeds. Recovery accepts an incomplete final frame as a
/// torn tail, but rejects a complete frame with a bad checksum or broken chain.
/// This is a compact prototype, not an ARIES page-level WAL: it writes full
/// snapshots rather than replaying individual UTXO deltas. Block undo is
/// encoded and decoded by the UTXO module, but still requires caller validation.
pub struct ChainstateJournal;

impl ChainstateJournal {
    /// Recover the latest state from a journal containing legacy v1 frames,
    /// v2 transition records, or a mixture of both. Only an incomplete final
    /// frame is truncated; complete invalid records are returned as errors.
    ///
    /// This is a read/recovery API. The existing append methods still emit v1
    /// records and must not be used to append after a v2 disconnect history.
    pub(crate) fn recover_mixed(
        path: impl AsRef<Path>,
    ) -> Result<Option<RecoveredChainstate>, UtxoStoreError> {
        let path = path.as_ref();
        let _lock = acquire_journal_lock(path)?;
        Self::recover_mixed_unlocked(path)
    }

    /// Keep the journal's exclusive lock held while the caller validates the
    /// recovered checkpoint against other durable state. Writers using this
    /// journal API cannot append a newer checkpoint during that validation.
    pub(crate) fn with_recovered_mixed<R, E, F>(
        path: impl AsRef<Path>,
        validate: F,
    ) -> Result<Result<R, E>, UtxoStoreError>
    where
        F: FnOnce(Option<RecoveredChainstate>) -> Result<R, E>,
    {
        let path = path.as_ref();
        let _lock = acquire_journal_lock(path)?;
        let checkpoint = Self::recover_mixed_unlocked(path)?;
        Ok(validate(checkpoint))
    }

    fn recover_mixed_unlocked(path: &Path) -> Result<Option<RecoveredChainstate>, UtxoStoreError> {
        if !path.exists() {
            return Ok(None);
        }
        let bytes = read_bounded_journal(path)?;
        let (records, valid_end) = scan_mixed_journal(&bytes)?;
        if valid_end < bytes.len() {
            let file = OpenOptions::new().write(true).open(path)?;
            file.set_len(valid_end as u64)?;
            file.sync_all()?;
        }
        let Some(last) = records.last() else {
            return Ok(None);
        };
        // Validate every after-image, not only the final one, so a malformed
        // earlier record cannot be hidden by a later valid snapshot.
        let mut latest_utxos = None;
        for record in &records {
            latest_utxos = Some(decode_snapshot(&record.snapshot)?);
            if record.format_version == 2 && !record.undo_payload.is_empty() {
                if record.undo_payload.starts_with(REORG_UNDO_BUNDLE_MAGIC) {
                    decode_reorganization_undo_bundle(&record.undo_payload)?;
                } else {
                    BlockUndo::deserialize(&record.undo_payload)?;
                }
            } else if record.format_version == 2 && record.kind == TransitionKind::Connect {
                return Err(UtxoStoreError::Journal(JournalError::UndoNotFound));
            }
        }
        let utxos = latest_utxos.expect("non-empty record list has a final snapshot");
        Ok(Some(RecoveredChainstate {
            sequence: last.sequence,
            height: last.resulting_tip.height,
            block_hash: last.resulting_tip.hash,
            cumulative_subsidy_issued: last.resulting_tip.cumulative_subsidy_issued,
            utxos,
            undo_payload: last.undo_payload.clone(),
        }))
    }

    /// Load the persisted undo data associated with an exact committed tip.
    ///
    /// This scans and validates the complete journal framing/transition chain
    /// under the journal lock, then decodes the most recent matching record.
    /// It is intended for a future reorganization executor; it does not prove
    /// that the requested tip belongs to a particular active branch.
    pub(crate) fn load_undo_for_tip(
        path: impl AsRef<Path>,
        expected_tip: ChainTip,
    ) -> Result<BlockUndo, UtxoStoreError> {
        let path = path.as_ref();
        let _lock = acquire_journal_lock(path)?;
        let bytes = read_bounded_journal(path)?;
        let (records, valid_end) = scan_mixed_journal(&bytes)?;
        if valid_end != bytes.len() {
            return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
        }
        for record in records.iter().rev() {
            if record.undo_payload.is_empty() {
                if record.resulting_tip == expected_tip {
                    return Err(UtxoStoreError::Journal(JournalError::UndoNotFound));
                }
                continue;
            }
            if record.undo_payload.starts_with(REORG_UNDO_BUNDLE_MAGIC) {
                let entries = decode_reorganization_undo_bundle(&record.undo_payload)?;
                if let Some((tip, _, undo)) = entries
                    .into_iter()
                    .find(|(tip, _, _)| tip.hash == expected_tip.hash)
                {
                    if tip != expected_tip {
                        return Err(UtxoStoreError::Journal(JournalError::UndoTipMismatch));
                    }
                    return Ok(undo);
                }
            } else if record.resulting_tip.hash == expected_tip.hash {
                if record.resulting_tip != expected_tip {
                    return Err(UtxoStoreError::Journal(JournalError::UndoTipMismatch));
                }
                return Ok(BlockUndo::deserialize(&record.undo_payload)?);
            }
        }
        Err(UtxoStoreError::Journal(JournalError::UndoNotFound))
    }

    /// Initialize an empty journal with an explicit version-2 genesis checkpoint.
    /// This must be called once before the first block is connected through the v2 path.
    pub(crate) fn initialize_v2_checkpoint(
        path: impl AsRef<Path>,
        genesis_tip: ChainTip,
        utxos: &UtxoSet,
    ) -> Result<u64, UtxoStoreError> {
        let record = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 0,
                kind: TransitionKind::Checkpoint,
                previous_tip: None,
                transition_parent_hash: [0; 32],
                resulting_tip: genesis_tip,
            },
            snapshot: encode_snapshot(utxos)?,
            undo_payload: Vec::new(),
        };
        Self::append_v2_record(path, &record)
    }

    /// Append a normal block connection as a version-2 transition.
    /// The sequence is read from mixed-format history; append-time transition
    /// validation rejects a concurrent writer that changed the tip meanwhile.
    pub(crate) fn append_block_commit_v2(
        path: impl AsRef<Path>,
        height: u64,
        parent_block_hash: [u8; 32],
        block_hash: [u8; 32],
        cumulative_subsidy_issued: u128,
        utxos: &UtxoSet,
        undo: &BlockUndo,
    ) -> Result<u64, UtxoStoreError> {
        let path = path.as_ref();
        // Hold one exclusive lock across tip recovery, sequence selection, and
        // append. This makes the read/construct/write operation one atomic
        // journal transition rather than relying on a later append-time check
        // to detect a competing writer.
        let _lock = acquire_journal_lock(path)?;
        let previous = Self::recover_mixed_unlocked(path)?
            .ok_or(UtxoStoreError::Journal(JournalError::CorruptRecord))?;
        let previous_tip = ChainTip {
            height: previous.height,
            hash: previous.block_hash,
            cumulative_subsidy_issued: previous.cumulative_subsidy_issued,
        };
        let sequence = previous
            .sequence
            .checked_add(1)
            .ok_or(UtxoStoreError::Journal(JournalError::SequenceDiscontinuity))?;
        let record = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence,
                kind: TransitionKind::Connect,
                previous_tip: Some(previous_tip),
                transition_parent_hash: parent_block_hash,
                resulting_tip: ChainTip {
                    height,
                    hash: block_hash,
                    cumulative_subsidy_issued,
                },
            },
            snapshot: encode_snapshot(utxos)?,
            undo_payload: undo.serialize()?,
        };
        Self::append_v2_record_unlocked(path, &record)
    }

    /// Append one validated v2 transition. The record is written as one
    /// encoded frame and acknowledged only after its contents are synced.
    /// The exclusive sibling lock serializes cooperating writer processes.
    fn append_v2_record(
        path: impl AsRef<Path>,
        record: &ChainstateV2Record,
    ) -> Result<u64, UtxoStoreError> {
        let path = path.as_ref();
        let _lock = acquire_journal_lock(path)?;
        Self::append_v2_record_unlocked(path, record)
    }

    fn append_v2_record_unlocked(
        path: &Path,
        record: &ChainstateV2Record,
    ) -> Result<u64, UtxoStoreError> {
        let previous = Self::recover_mixed_unlocked(path)?;
        let (previous_sequence, previous_tip) = match previous.as_ref() {
            Some(last) => (
                Some(last.sequence),
                Some(ChainTip {
                    height: last.height,
                    hash: last.block_hash,
                    cumulative_subsidy_issued: last.cumulative_subsidy_issued,
                }),
            ),
            None => (None, None),
        };
        record
            .transition
            .validate_after(previous_sequence, previous_tip)
            .map_err(|error| {
                UtxoStoreError::MixedJournal(MixedJournalError::InvalidTransition(error))
            })?;
        if record.snapshot.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(UtxoStoreError::Journal(JournalError::SnapshotTooLarge));
        }
        if record.undo_payload.len() as u64 > MAX_UNDO_BYTES {
            return Err(UtxoStoreError::Journal(JournalError::UndoTooLarge));
        }
        decode_snapshot(&record.snapshot)?;
        if record.undo_payload.is_empty() {
            if record.transition.kind == TransitionKind::Connect {
                return Err(UtxoStoreError::Journal(JournalError::UndoNotFound));
            }
        } else if record.undo_payload.starts_with(REORG_UNDO_BUNDLE_MAGIC) {
            if record.transition.kind != TransitionKind::Reorganization {
                return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
            }
            decode_reorganization_undo_bundle(&record.undo_payload)?;
        } else {
            BlockUndo::deserialize(&record.undo_payload)?;
        }
        let encoded = record
            .serialize()
            .map_err(|error| UtxoStoreError::MixedJournal(MixedJournalError::InvalidV2(error)))?;
        let current_len = match fs::metadata(path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        check_journal_growth(current_len, encoded.len(), MAX_JOURNAL_BYTES)?;
        #[cfg(unix)]
        let existed = path.exists();
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        append_synced_frame(&mut file, &encoded)?;
        drop(file);
        // Persist the directory entry when this call creates the journal.
        #[cfg(unix)]
        if !existed {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            File::open(parent)?.sync_all()?;
        }
        Ok(record.transition.sequence)
    }

    /// Commit a fully staged branch replacement as one version-2 journal
    /// record. The caller must have already disconnected the old branch and
    /// validated/replayed the replacement branch against `staged_utxos`.
    ///
    /// This method verifies the currently published tip/state, confirms that
    /// the supplied common ancestor appears in retained journal history, then
    /// appends one after-image containing the resulting tip and all replacement-branch undo data.
    /// In-memory UTXOs are replaced only after the append and sync succeed.
    /// Branch ancestry and consensus validity remain the caller's responsibility.
    pub(crate) fn commit_reorganization_v2(
        path: impl AsRef<Path>,
        active_utxos: &mut UtxoSet,
        expected_active_tip: ChainTip,
        common_ancestor: ChainTip,
        resulting_tip: ChainTip,
        staged_utxos: &UtxoSet,
        reorganization_undos: &[(ChainTip, [u8; 32], BlockUndo)],
    ) -> Result<u64, UtxoStoreError> {
        let path = path.as_ref();
        let _lock = acquire_journal_lock(path)?;
        let current = Self::recover_mixed_unlocked(path)?
            .ok_or(UtxoStoreError::Journal(JournalError::CorruptRecord))?;
        let current_tip = ChainTip {
            height: current.height,
            hash: current.block_hash,
            cumulative_subsidy_issued: current.cumulative_subsidy_issued,
        };
        if current_tip != expected_active_tip || current.utxos != *active_utxos {
            return Err(UtxoStoreError::Journal(JournalError::ParentHashMismatch));
        }
        if common_ancestor.hash == [0; 32]
            || common_ancestor.height > current.height
            || common_ancestor.height >= resulting_tip.height
            || resulting_tip.hash == [0; 32]
            || resulting_tip == current_tip
        {
            return Err(UtxoStoreError::Journal(JournalError::HeightDiscontinuity));
        }

        // Require the common ancestor's exact metadata to be represented in
        // the retained journal. The block index must additionally prove that
        // it is an ancestor of both branch tips.
        let journal_bytes = read_bounded_journal(path)?;
        let (history, _) = scan_mixed_journal(&journal_bytes)?;
        if !history
            .iter()
            .any(|record| record.resulting_tip == common_ancestor)
        {
            return Err(UtxoStoreError::Journal(JournalError::ParentHashMismatch));
        }

        let first_undo = reorganization_undos
            .first()
            .ok_or(UtxoStoreError::Journal(JournalError::UndoNotFound))?;
        let first_height_matches =
            common_ancestor.height.checked_add(1) == Some(first_undo.0.height);
        let ancestry_is_contiguous = reorganization_undos.windows(2).all(|pair| {
            pair[0].0.height.checked_add(1) == Some(pair[1].0.height) && pair[1].1 == pair[0].0.hash
        });
        if !first_height_matches
            || first_undo.1 != common_ancestor.hash
            || reorganization_undos.last().map(|entry| entry.0) != Some(resulting_tip)
            || !ancestry_is_contiguous
        {
            return Err(UtxoStoreError::Journal(JournalError::ParentHashMismatch));
        }

        let sequence = current.sequence.checked_add(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "journal sequence overflow")
        })?;
        let transition = ChainstateTransition {
            sequence,
            kind: TransitionKind::Reorganization,
            previous_tip: Some(current_tip),
            transition_parent_hash: common_ancestor.hash,
            resulting_tip,
        };
        let record = ChainstateV2Record {
            transition,
            snapshot: encode_snapshot(staged_utxos)?,
            undo_payload: encode_reorganization_undo_bundle(reorganization_undos)?,
        };
        Self::append_v2_record_unlocked(path, &record)?;
        *active_utxos = staged_utxos.clone();
        Ok(sequence)
    }

    /// Disconnect the current tip using its persisted undo payload, then
    /// durably append the v2 after-image before publishing it in memory.
    /// The caller supplies the parent tip metadata obtained from validated
    /// block-chain state; this method checks it against the undo transition.
    fn undo_for_tip_in_history(
        history: &[crate::chainstate_journal_reader::JournalRecordSummary],
        expected_tip: ChainTip,
    ) -> Result<BlockUndo, UtxoStoreError> {
        for record in history.iter().rev() {
            if record.undo_payload.starts_with(REORG_UNDO_BUNDLE_MAGIC) {
                if let Some((tip, _, undo)) =
                    decode_reorganization_undo_bundle(&record.undo_payload)?
                        .into_iter()
                        .find(|(tip, _, _)| tip.hash == expected_tip.hash)
                {
                    if tip != expected_tip {
                        return Err(UtxoStoreError::Journal(JournalError::UndoTipMismatch));
                    }
                    return Ok(undo);
                }
            } else if record.resulting_tip.hash == expected_tip.hash
                && !record.undo_payload.is_empty()
            {
                if record.resulting_tip != expected_tip {
                    return Err(UtxoStoreError::Journal(JournalError::UndoTipMismatch));
                }
                return Ok(BlockUndo::deserialize(&record.undo_payload)?);
            }
        }
        Err(UtxoStoreError::Journal(JournalError::UndoNotFound))
    }

    fn parent_hash_for_tip_in_history(
        history: &[crate::chainstate_journal_reader::JournalRecordSummary],
        expected_tip: ChainTip,
    ) -> Result<[u8; 32], UtxoStoreError> {
        for record in history.iter().rev() {
            if record.undo_payload.starts_with(REORG_UNDO_BUNDLE_MAGIC) {
                let entries = decode_reorganization_undo_bundle(&record.undo_payload)?;
                if let Some(index) = entries
                    .iter()
                    .position(|(tip, _, _)| tip.hash == expected_tip.hash)
                {
                    let (tip, parent_hash, _) = &entries[index];
                    if *tip != expected_tip {
                        return Err(UtxoStoreError::Journal(JournalError::UndoTipMismatch));
                    }
                    if *parent_hash != [0; 32] {
                        return Ok(*parent_hash);
                    }

                    // Version-1 bundles did not persist each block's parent
                    // hash. Their entries are height-ordered, so ancestry is
                    // recoverable from the preceding entry, or from the
                    // reorganization's common-ancestor hash for the first.
                    if record.kind != TransitionKind::Reorganization {
                        return Err(UtxoStoreError::Journal(JournalError::UndoNotFound));
                    }
                    return if index > 0 {
                        Ok(entries[index - 1].0.hash)
                    } else if record.transition_parent_hash != [0; 32] {
                        Ok(record.transition_parent_hash)
                    } else {
                        Err(UtxoStoreError::Journal(JournalError::UndoNotFound))
                    };
                }
            }
            if record.kind == TransitionKind::Connect && record.resulting_tip == expected_tip {
                if let Some(parent) = record.previous_tip {
                    return Ok(parent.hash);
                }
            }
        }
        Err(UtxoStoreError::Journal(JournalError::UndoNotFound))
    }

    pub(crate) fn disconnect_tip_and_commit_v2(
        path: impl AsRef<Path>,
        active_utxos: &mut UtxoSet,
        expected_disconnected_tip: [u8; 32],
        resulting_parent_height: u64,
        resulting_parent_hash: [u8; 32],
        resulting_cumulative_subsidy_issued: u128,
    ) -> Result<(), UtxoStoreError> {
        let path = path.as_ref();
        let _lock = acquire_journal_lock(path)?;
        let current = Self::recover_mixed_unlocked(path)?
            .ok_or_else(|| UtxoStoreError::Journal(JournalError::CorruptRecord))?;
        if current.block_hash != expected_disconnected_tip || current.utxos != *active_utxos {
            return Err(UtxoStoreError::Journal(JournalError::ParentHashMismatch));
        }
        if resulting_parent_height.checked_add(1) != Some(current.height) {
            return Err(UtxoStoreError::Journal(JournalError::HeightDiscontinuity));
        }
        // A checkpoint is not disconnectable: require the exact parent
        // tip to exist in retained history and use its recorded subsidy/undo.
        let journal_bytes = read_bounded_journal(path)?;
        let (history, _) = scan_mixed_journal(&journal_bytes)?;
        let expected_parent = ChainTip {
            height: resulting_parent_height,
            hash: resulting_parent_hash,
            cumulative_subsidy_issued: resulting_cumulative_subsidy_issued,
        };
        let active_tip = ChainTip {
            height: current.height,
            hash: current.block_hash,
            cumulative_subsidy_issued: current.cumulative_subsidy_issued,
        };
        let recorded_parent_hash = Self::parent_hash_for_tip_in_history(&history, active_tip)?;
        if recorded_parent_hash != expected_parent.hash {
            return Err(UtxoStoreError::Journal(JournalError::ParentHashMismatch));
        }
        let undo = Self::undo_for_tip_in_history(&history, active_tip)?;
        let parent_undo = Self::undo_for_tip_in_history(&history, expected_parent)?;
        let parent_undo_payload = parent_undo.serialize()?;
        let mut staged = active_utxos.clone();
        staged.disconnect_transactions(&undo)?;
        let transition = ChainstateTransition {
            sequence: current.sequence.checked_add(1).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "journal sequence overflow")
            })?,
            kind: TransitionKind::Disconnect,
            previous_tip: Some(ChainTip {
                height: current.height,
                hash: current.block_hash,
                cumulative_subsidy_issued: current.cumulative_subsidy_issued,
            }),
            transition_parent_hash: resulting_parent_hash,
            resulting_tip: ChainTip {
                height: resulting_parent_height,
                hash: resulting_parent_hash,
                cumulative_subsidy_issued: resulting_cumulative_subsidy_issued,
            },
        };
        let record = ChainstateV2Record {
            transition,
            snapshot: encode_snapshot(&staged)?,
            undo_payload: parent_undo_payload,
        };
        Self::append_v2_record_unlocked(path, &record)?;
        *active_utxos = staged;
        Ok(())
    }

    /// Apply a block to a staged UTXO copy, durably journal it, then publish it
    /// to the caller's in-memory set. If validation or journaling fails, the
    /// caller's set is left unchanged.
    ///
    /// An I/O error during sync can leave commit status uncertain: after a
    /// restart, recovery may find a complete valid record even if this method
    /// returned an error. Callers must treat restart recovery as authoritative.
    pub(crate) fn connect_block_and_commit(
        path: impl AsRef<Path>,
        active_utxos: &mut UtxoSet,
        height: u64,
        parent_block_hash: [u8; 32],
        block_hash: [u8; 32],
        cumulative_subsidy_issued_after_block: u128,
        coinbase_transaction_id: [u8; 32],
        coinbase_outputs: &[TxOutput],
        transactions: &[(&Transaction, [u8; 32])],
        subsidy_issued_before_block: u128,
    ) -> Result<u64, UtxoStoreError> {
        let mut staged = active_utxos.clone();
        let (total_fees, undo) = staged.apply_block(
            coinbase_transaction_id,
            coinbase_outputs,
            transactions,
            subsidy_issued_before_block,
        )?;
        Self::append_block_commit(
            path,
            height,
            parent_block_hash,
            block_hash,
            cumulative_subsidy_issued_after_block,
            &staged,
            &undo,
        )?;
        *active_utxos = staged;
        Ok(total_fees)
    }

    /// Append a block commit with its typed, versioned UTXO undo record.
    pub(crate) fn append_block_commit(
        path: impl AsRef<Path>,
        height: u64,
        parent_block_hash: [u8; 32],
        block_hash: [u8; 32],
        cumulative_subsidy_issued: u128,
        utxos: &UtxoSet,
        undo: &BlockUndo,
    ) -> Result<u64, UtxoStoreError> {
        let undo_payload = undo.serialize()?;
        Self::append_commit(
            path,
            height,
            parent_block_hash,
            block_hash,
            cumulative_subsidy_issued,
            utxos,
            &undo_payload,
        )
    }

    /// Append and durably flush one committed chainstate record.
    ///
    /// For the first record, height and parent hash define the chosen starting
    /// checkpoint. Every later record must extend the previous record by one
    /// block and name its hash as parent.
    pub(crate) fn append_commit(
        path: impl AsRef<Path>,
        height: u64,
        parent_block_hash: [u8; 32],
        block_hash: [u8; 32],
        cumulative_subsidy_issued: u128,
        utxos: &UtxoSet,
        undo_payload: &[u8],
    ) -> Result<u64, UtxoStoreError> {
        if undo_payload.len() as u64 > MAX_UNDO_BYTES {
            return Err(UtxoStoreError::Journal(JournalError::UndoTooLarge));
        }
        let snapshot = encode_snapshot(utxos)?;
        if snapshot.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(UtxoStoreError::Journal(JournalError::SnapshotTooLarge));
        }
        let path = path.as_ref();
        let _lock = acquire_journal_lock(path)?;
        let previous = if path.exists() {
            Self::recover_unlocked(path)?
        } else {
            None
        };
        let sequence = if let Some(last) = previous.as_ref() {
            if height
                != last
                    .height
                    .checked_add(1)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "height overflow"))?
            {
                return Err(UtxoStoreError::Journal(JournalError::HeightDiscontinuity));
            }
            if parent_block_hash != last.block_hash {
                return Err(UtxoStoreError::Journal(JournalError::ParentHashMismatch));
            }
            last.sequence.checked_add(1).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "journal sequence overflow")
            })?
        } else {
            0
        };

        let mut body = Vec::new();
        body.extend_from_slice(&JOURNAL_VERSION.to_le_bytes());
        body.extend_from_slice(&sequence.to_le_bytes());
        body.extend_from_slice(&height.to_le_bytes());
        body.extend_from_slice(&parent_block_hash);
        body.extend_from_slice(&block_hash);
        body.extend_from_slice(&cumulative_subsidy_issued.to_le_bytes());
        body.extend_from_slice(&(snapshot.len() as u64).to_le_bytes());
        body.extend_from_slice(&(undo_payload.len() as u64).to_le_bytes());
        body.extend_from_slice(&snapshot);
        body.extend_from_slice(undo_payload);
        let checksum = checksum64(&body);
        body.extend_from_slice(&checksum.to_le_bytes());

        let mut frame = Vec::with_capacity(16 + body.len());
        frame.extend_from_slice(JOURNAL_MAGIC);
        frame.extend_from_slice(&(body.len() as u64).to_le_bytes());
        frame.extend_from_slice(&body);
        let current_len = match fs::metadata(path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        check_journal_growth(current_len, frame.len(), MAX_JOURNAL_BYTES)?;
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        append_synced_frame(&mut file, &frame)?;
        Ok(sequence)
    }

    /// Recover the latest complete record. A truncated final frame is ignored;
    /// a complete but corrupted frame is a hard error.
    pub(crate) fn recover(
        path: impl AsRef<Path>,
    ) -> Result<Option<RecoveredChainstate>, UtxoStoreError> {
        let path = path.as_ref();
        let _lock = acquire_journal_lock(path)?;
        Self::recover_unlocked(path)
    }

    fn recover_unlocked(path: &Path) -> Result<Option<RecoveredChainstate>, UtxoStoreError> {
        if !path.exists() {
            return Ok(None);
        }
        let bytes = read_bounded_journal(path)?;
        let mut cursor = 0usize;
        let mut latest: Option<RecoveredChainstate> = None;
        while cursor < bytes.len() {
            let remaining = bytes.len() - cursor;
            if remaining < 16 {
                break;
            } // torn final frame prefix
            if take(&bytes, &mut cursor, 8)? != JOURNAL_MAGIC {
                return Err(UtxoStoreError::Journal(JournalError::CorruptRecord));
            }
            let frame_len = read_u64(&bytes, &mut cursor)?;
            if frame_len < JOURNAL_FIXED_BODY_BYTES
                || frame_len > MAX_SNAPSHOT_BYTES + MAX_UNDO_BYTES + JOURNAL_FIXED_BODY_BYTES
            {
                return Err(UtxoStoreError::Journal(JournalError::InvalidLength));
            }
            let frame_len = usize::try_from(frame_len).map_err(|_| JournalError::InvalidLength)?;
            if bytes.len() - cursor < frame_len {
                break;
            } // incomplete final frame
            let body = take(&bytes, &mut cursor, frame_len)?;
            let payload_len = body
                .len()
                .checked_sub(8)
                .ok_or(JournalError::InvalidLength)?;
            let (payload, checksum_bytes) = body.split_at(payload_len);
            let stored_checksum = u64::from_le_bytes(
                checksum_bytes
                    .try_into()
                    .map_err(|_| JournalError::InvalidLength)?,
            );
            if checksum64(payload) != stored_checksum {
                return Err(UtxoStoreError::Journal(JournalError::ChecksumMismatch));
            }
            let mut at = 0usize;
            let version = read_u32(payload, &mut at)?;
            if version != JOURNAL_VERSION {
                return Err(UtxoStoreError::Journal(JournalError::UnsupportedVersion(
                    version,
                )));
            }
            let sequence = read_u64(payload, &mut at)?;
            let height = read_u64(payload, &mut at)?;
            let parent_hash: [u8; 32] = take(payload, &mut at, 32)?
                .try_into()
                .map_err(|_| JournalError::InvalidLength)?;
            let block_hash: [u8; 32] = take(payload, &mut at, 32)?
                .try_into()
                .map_err(|_| JournalError::InvalidLength)?;
            let cumulative_subsidy_issued = u128::from_le_bytes(
                take(payload, &mut at, 16)?
                    .try_into()
                    .map_err(|_| JournalError::InvalidLength)?,
            );
            let snapshot_len = read_u64(payload, &mut at)?;
            let undo_len = read_u64(payload, &mut at)?;
            if snapshot_len > MAX_SNAPSHOT_BYTES || undo_len > MAX_UNDO_BYTES {
                return Err(UtxoStoreError::Journal(JournalError::InvalidLength));
            }
            let snapshot_len =
                usize::try_from(snapshot_len).map_err(|_| JournalError::InvalidLength)?;
            let undo_len = usize::try_from(undo_len).map_err(|_| JournalError::InvalidLength)?;
            let snapshot_bytes = take(payload, &mut at, snapshot_len)?;
            let undo_payload = take(payload, &mut at, undo_len)?.to_vec();
            if at != payload.len() {
                return Err(UtxoStoreError::Journal(JournalError::InvalidLength));
            }
            let utxos = decode_snapshot(snapshot_bytes)?;
            if let Some(previous) = latest.as_ref() {
                let previous: &RecoveredChainstate = previous;
                if sequence
                    != previous
                        .sequence
                        .checked_add(1)
                        .ok_or(JournalError::SequenceDiscontinuity)?
                {
                    return Err(UtxoStoreError::Journal(JournalError::SequenceDiscontinuity));
                }
                if height
                    != previous
                        .height
                        .checked_add(1)
                        .ok_or(JournalError::HeightDiscontinuity)?
                {
                    return Err(UtxoStoreError::Journal(JournalError::HeightDiscontinuity));
                }
                if parent_hash != previous.block_hash {
                    return Err(UtxoStoreError::Journal(JournalError::ParentHashMismatch));
                }
            } else if sequence != 0 {
                return Err(UtxoStoreError::Journal(JournalError::SequenceDiscontinuity));
            }
            latest = Some(RecoveredChainstate {
                sequence,
                height,
                block_hash,
                cumulative_subsidy_issued,
                utxos,
                undo_payload,
            });
        }
        if cursor < bytes.len() {
            // Remove only an incomplete final frame. Complete records with bad
            // checksums or invalid metadata have already failed above.
            let file = OpenOptions::new().write(true).open(path)?;
            file.set_len(cursor as u64)?;
            file.sync_all()?;
        }
        Ok(latest)
    }
}

#[cfg(test)]
mod journal_tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn journal_path() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "sleeppanda-chainstate-{}-{nonce}.wal",
            std::process::id()
        ))
    }

    fn state(value: u64) -> UtxoSet {
        let mut set = UtxoSet::new();
        set.insert_trusted(
            OutPoint {
                transaction_id: [value as u8; 32],
                output_index: 0,
            },
            TxOutput {
                value,
                locking_script: vec![0x51],
            },
        )
        .unwrap();
        set
    }

    /// Minimal append-only disk model: writes are volatile until sync_data.
    /// A simulated power loss keeps only the selected prefix of pending bytes.
    struct CrashModelSink {
        durable: Vec<u8>,
        pending: Vec<u8>,
        fail_after: Option<usize>,
        fail_sync: bool,
    }

    impl Write for CrashModelSink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if let Some(limit) = self.fail_after {
                let remaining = limit.saturating_sub(self.pending.len());
                if remaining == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::Other,
                        "simulated process interruption",
                    ));
                }
                let count = remaining.min(bytes.len());
                self.pending.extend_from_slice(&bytes[..count]);
                Ok(count)
            } else {
                self.pending.extend_from_slice(bytes);
                Ok(bytes.len())
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl JournalSync for CrashModelSink {
        fn sync_data(&mut self) -> io::Result<()> {
            if self.fail_sync {
                return Err(io::Error::new(
                    io::ErrorKind::Other,
                    "simulated sync failure",
                ));
            }
            self.durable.extend_from_slice(&self.pending);
            self.pending.clear();
            Ok(())
        }
    }

    struct FaultingJournalSink {
        file: File,
        bytes_before_error: Option<usize>,
        fail_sync: bool,
    }

    impl Write for FaultingJournalSink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if let Some(remaining) = self.bytes_before_error {
                if remaining == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::Other,
                        "injected write failure",
                    ));
                }
                let count = remaining.min(bytes.len());
                let written = self.file.write(&bytes[..count])?;
                self.bytes_before_error = Some(remaining - written);
                Ok(written)
            } else {
                self.file.write(bytes)
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    impl JournalSync for FaultingJournalSink {
        fn sync_data(&mut self) -> io::Result<()> {
            if self.fail_sync {
                Err(io::Error::new(
                    io::ErrorKind::Other,
                    "injected sync failure",
                ))
            } else {
                self.file.sync_data()
            }
        }
    }

    fn checkpoint_record() -> ChainstateV2Record {
        ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 0,
                kind: TransitionKind::Checkpoint,
                previous_tip: None,
                transition_parent_hash: [0; 32],
                resulting_tip: ChainTip {
                    height: 0,
                    hash: [1; 32],
                    cumulative_subsidy_issued: 0,
                },
            },
            snapshot: encode_snapshot(&state(1)).unwrap(),
            undo_payload: Vec::new(),
        }
    }

    fn next_connect_record() -> ChainstateV2Record {
        ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 1,
                kind: TransitionKind::Connect,
                previous_tip: Some(ChainTip {
                    height: 0,
                    hash: [1; 32],
                    cumulative_subsidy_issued: 0,
                }),
                transition_parent_hash: [1; 32],
                resulting_tip: ChainTip {
                    height: 1,
                    hash: [2; 32],
                    cumulative_subsidy_issued: 5,
                },
            },
            snapshot: encode_snapshot(&state(2)).unwrap(),
            undo_payload: BlockUndo::default().serialize().unwrap(),
        }
    }

    fn sink_power_loss_image(sink: &CrashModelSink, persisted_pending_bytes: usize) -> Vec<u8> {
        let kept = persisted_pending_bytes.min(sink.pending.len());
        let mut disk = sink.durable.clone();
        disk.extend_from_slice(&sink.pending[..kept]);
        disk
    }

    #[test]
    fn journal_crash_child() {
        let Ok(path) = std::env::var("SPND_CRASH_CHILD_PATH") else {
            return;
        };
        ChainstateJournal::append_v2_record(path, &checkpoint_record()).unwrap();
        println!("SPND_DURABLE_CHECKPOINT_READY");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }

    #[test]
    fn synced_checkpoint_survives_forced_process_termination_and_restart() {
        let path = journal_path();
        let executable = std::env::current_exe().unwrap();
        let mut child = Command::new(executable)
            .args([
                "--exact",
                "utxo_store::journal_tests::journal_crash_child",
                "--nocapture",
            ])
            .env("SPND_CRASH_CHILD_PATH", &path)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let stdout = child.stdout.take().unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if line.contains("SPND_DURABLE_CHECKPOINT_READY") {
                    let _ = ready_tx.send(());
                    break;
                }
            }
        });
        let ready = ready_rx.recv_timeout(Duration::from_secs(15)).is_ok();

        if !ready {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child exited without confirming its synced checkpoint");
        }

        child.kill().unwrap();
        let status = child.wait().unwrap();
        assert!(
            !status.success(),
            "child should have been forcibly terminated"
        );

        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.height, 0);
        assert_eq!(recovered.block_hash, [1; 32]);

        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn power_loss_at_each_append_boundary_recovers_a_valid_prefix() {
        let path = journal_path();
        ChainstateJournal::append_v2_record(&path, &checkpoint_record()).unwrap();
        let durable_prefix = fs::read(&path).unwrap();
        let frame = next_connect_record().serialize().unwrap();

        // Each prefix is one possible write/crash boundary. Treat all
        // bytes written before the crash as having reached disk.
        for write_boundary in 0..frame.len() {
            let mut sink = CrashModelSink {
                durable: durable_prefix.clone(),
                pending: Vec::new(),
                fail_after: Some(write_boundary),
                fail_sync: false,
            };
            assert!(append_synced_frame(&mut sink, &frame).is_err());
            let disk_image = sink_power_loss_image(&sink, sink.pending.len());
            fs::write(&path, &disk_image).unwrap();

            let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
            assert_eq!(recovered.height, 0, "write boundary {write_boundary}");
            assert_eq!(
                recovered.block_hash, [1; 32],
                "write boundary {write_boundary}"
            );
            assert_eq!(
                fs::metadata(&path).unwrap().len(),
                durable_prefix.len() as u64
            );
        }

        // A full frame whose sync fails is still volatile. Enumerate all
        // prefixes that might reach disk before power is lost.
        let mut sync_failed = CrashModelSink {
            durable: durable_prefix.clone(),
            pending: Vec::new(),
            fail_after: None,
            fail_sync: true,
        };
        assert!(append_synced_frame(&mut sync_failed, &frame).is_err());
        for durable_suffix in 0..=sync_failed.pending.len() {
            let disk_image = sink_power_loss_image(&sync_failed, durable_suffix);
            fs::write(&path, &disk_image).unwrap();
            let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
            if durable_suffix == frame.len() {
                assert_eq!(recovered.height, 1);
                assert_eq!(recovered.block_hash, [2; 32]);
            } else {
                assert_eq!(recovered.height, 0);
                assert_eq!(recovered.block_hash, [1; 32]);
                assert_eq!(
                    fs::metadata(&path).unwrap().len(),
                    durable_prefix.len() as u64
                );
            }
        }

        // A successful sync moves the complete frame to durable storage.
        let mut synced = CrashModelSink {
            durable: durable_prefix.clone(),
            pending: Vec::new(),
            fail_after: None,
            fail_sync: false,
        };
        append_synced_frame(&mut synced, &frame).unwrap();
        let durable_image = sink_power_loss_image(&synced, 0);
        fs::write(&path, durable_image).unwrap();
        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.height, 1);
        assert_eq!(recovered.block_hash, [2; 32]);

        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn injected_partial_write_is_repaired_to_previous_durable_tip() {
        let path = journal_path();
        ChainstateJournal::append_v2_record(&path, &checkpoint_record()).unwrap();
        let base_len = fs::metadata(&path).unwrap().len();
        let frame = next_connect_record().serialize().unwrap();
        let file = OpenOptions::new().append(true).open(&path).unwrap();
        let mut sink = FaultingJournalSink {
            file,
            bytes_before_error: Some(19),
            fail_sync: false,
        };

        assert!(append_synced_frame(&mut sink, &frame).is_err());
        drop(sink);

        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.height, 0);
        assert_eq!(recovered.block_hash, [1; 32]);
        assert_eq!(fs::metadata(&path).unwrap().len(), base_len);
        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn injected_sync_failure_has_an_uncertain_outcome_resolved_by_recovery() {
        let path = journal_path();
        ChainstateJournal::append_v2_record(&path, &checkpoint_record()).unwrap();
        let frame = next_connect_record().serialize().unwrap();
        let file = OpenOptions::new().append(true).open(&path).unwrap();
        let mut sink = FaultingJournalSink {
            file,
            bytes_before_error: None,
            fail_sync: true,
        };

        assert!(append_synced_frame(&mut sink, &frame).is_err());
        drop(sink);

        // The bytes are visible in this process, but the failed sync means the
        // caller cannot assume either outcome. Recovery decides what is valid.
        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.height, 1);
        assert_eq!(recovered.block_hash, [2; 32]);
        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn journal_roundtrip_persists_state_tip_and_opaque_undo() {
        let path = journal_path();
        let first = state(50);
        assert_eq!(
            ChainstateJournal::append_commit(
                &path,
                100,
                [0; 32],
                [1; 32],
                500,
                &first,
                b"undo-100"
            )
            .unwrap(),
            0
        );
        let second = state(75);
        assert_eq!(
            ChainstateJournal::append_commit(
                &path,
                101,
                [1; 32],
                [2; 32],
                600,
                &second,
                b"undo-101"
            )
            .unwrap(),
            1
        );
        let recovered = ChainstateJournal::recover(&path).unwrap().unwrap();
        assert_eq!(recovered.sequence, 1);
        assert_eq!(recovered.height, 101);
        assert_eq!(recovered.block_hash, [2; 32]);
        assert_eq!(recovered.cumulative_subsidy_issued, 600);
        assert_eq!(recovered.utxos, second);
        assert_eq!(recovered.undo_payload, b"undo-101");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn typed_block_commit_recovers_decodable_undo() {
        let path = journal_path();
        let undo = BlockUndo::default();
        ChainstateJournal::append_block_commit(&path, 7, [6; 32], [7; 32], 35, &state(35), &undo)
            .unwrap();
        let recovered = ChainstateJournal::recover(&path).unwrap().unwrap();
        assert_eq!(recovered.decode_undo().unwrap(), undo);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn block_commit_journals_before_publishing_memory_state() {
        let path = journal_path();
        let mut active = UtxoSet::new();
        let fees = ChainstateJournal::connect_block_and_commit(
            &path,
            &mut active,
            0,
            [0; 32],
            [1; 32],
            500_000_000,
            [1; 32],
            &[TxOutput {
                value: 500_000_000,
                locking_script: vec![0x51],
            }],
            &[],
            0,
        )
        .unwrap();
        assert_eq!(fees, 0);
        assert_eq!(active.len(), 1);
        let recovered = ChainstateJournal::recover(&path).unwrap().unwrap();
        assert_eq!(recovered.utxos, active);
        assert_eq!(recovered.decode_undo().unwrap().coinbase_output_count(), 1);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_block_does_not_change_memory_or_create_journal() {
        let path = journal_path();
        let mut active = state(25);
        let before = active.clone();
        let result = ChainstateJournal::connect_block_and_commit(
            &path,
            &mut active,
            0,
            [0; 32],
            [1; 32],
            5_000_000_001,
            [1; 32],
            &[TxOutput {
                value: 5_000_000_001,
                locking_script: vec![0x51],
            }],
            &[],
            0,
        );
        assert!(matches!(
            result,
            Err(UtxoStoreError::Utxo(UtxoError::Reward(_)))
        ));
        assert_eq!(active, before);
        assert!(!path.exists());
    }

    #[test]
    fn journal_truncates_incomplete_tail_and_can_append_after_recovery() {
        let path = journal_path();
        let first = state(50);
        ChainstateJournal::append_commit(&path, 100, [0; 32], [1; 32], 500, &first, b"undo")
            .unwrap();
        let valid_len = fs::metadata(&path).unwrap().len();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"SPNDWAL1\\x20")
            .unwrap();
        assert_eq!(
            ChainstateJournal::recover(&path).unwrap().unwrap().height,
            100
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), valid_len);
        ChainstateJournal::append_commit(&path, 101, [1; 32], [2; 32], 600, &state(75), b"next")
            .unwrap();
        assert_eq!(
            ChainstateJournal::recover(&path).unwrap().unwrap().height,
            101
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn journal_rejects_complete_checksum_corruption() {
        let path = journal_path();
        ChainstateJournal::append_commit(&path, 1, [0; 32], [1; 32], 5, &state(5), b"undo")
            .unwrap();
        let mut bytes = fs::read(&path).unwrap();
        let last = bytes.len() - 9;
        bytes[last] ^= 0x40;
        fs::write(&path, bytes).unwrap();
        assert!(matches!(
            ChainstateJournal::recover(&path),
            Err(UtxoStoreError::Journal(JournalError::ChecksumMismatch))
        ));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn sequential_block_commits_recover_latest_undo_for_tip_disconnect() {
        use crate::transaction::TxInput;

        let path = journal_path();
        let mut active = UtxoSet::new();
        ChainstateJournal::connect_block_and_commit(
            &path,
            &mut active,
            0,
            [0; 32],
            [10; 32],
            500_000_000,
            [11; 32],
            &[TxOutput {
                value: 500_000_000,
                locking_script: vec![0x51],
            }],
            &[],
            0,
        )
        .unwrap();

        let before_second = active.clone();
        let spend = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: OutPoint {
                    transaction_id: [11; 32],
                    output_index: 0,
                },
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 499_000_000,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        };
        ChainstateJournal::connect_block_and_commit(
            &path,
            &mut active,
            1,
            [10; 32],
            [12; 32],
            600_000_000,
            [13; 32],
            &[TxOutput {
                value: 101_000_000,
                locking_script: vec![0x51],
            }],
            &[(&spend, [14; 32])],
            500_000_000,
        )
        .unwrap();

        let recovered = ChainstateJournal::recover(&path).unwrap().unwrap();
        assert_eq!(recovered.height, 1);
        assert_eq!(recovered.block_hash, [12; 32]);
        assert_eq!(recovered.utxos, active);
        let undo = recovered.decode_undo().unwrap();
        assert_eq!(undo.transaction_count(), 1);
        assert_eq!(undo.coinbase_output_count(), 1);

        let mut disconnected = recovered.utxos;
        disconnected.disconnect_transactions(&undo).unwrap();
        assert_eq!(disconnected, before_second);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn mixed_recovery_loads_v2_state_after_legacy_v1_history() {
        use crate::chainstate_transition::{ChainTip, ChainstateTransition, TransitionKind};
        use crate::chainstate_v2_record::ChainstateV2Record;

        let path = journal_path();
        let first_state = state(50);
        ChainstateJournal::append_commit(
            &path,
            10,
            [0; 32],
            [1; 32],
            500,
            &first_state,
            b"undo-v1",
        )
        .unwrap();

        let second_state = state(75);
        let transition = ChainstateTransition {
            sequence: 1,
            kind: TransitionKind::Connect,
            previous_tip: Some(ChainTip {
                height: 10,
                hash: [1; 32],
                cumulative_subsidy_issued: 500,
            }),
            transition_parent_hash: [1; 32],
            resulting_tip: ChainTip {
                height: 11,
                hash: [2; 32],
                cumulative_subsidy_issued: 600,
            },
        };
        let record = ChainstateV2Record {
            transition,
            snapshot: encode_snapshot(&second_state).unwrap(),
            undo_payload: BlockUndo::default().serialize().unwrap(),
        };
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&record.serialize().unwrap())
            .unwrap();

        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.sequence, 1);
        assert_eq!(recovered.height, 11);
        assert_eq!(recovered.block_hash, [2; 32]);
        assert_eq!(recovered.cumulative_subsidy_issued, 600);
        assert_eq!(recovered.utxos, second_state);
        assert_eq!(recovered.decode_undo().unwrap(), BlockUndo::default());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn mixed_recovery_truncates_only_incomplete_final_v2_record() {
        use crate::chainstate_transition::{ChainTip, ChainstateTransition, TransitionKind};
        use crate::chainstate_v2_record::ChainstateV2Record;

        let path = journal_path();
        ChainstateJournal::append_commit(&path, 0, [0; 32], [1; 32], 0, &state(1), b"").unwrap();
        let valid_len = fs::metadata(&path).unwrap().len();
        let transition = ChainstateTransition {
            sequence: 1,
            kind: TransitionKind::Connect,
            previous_tip: Some(ChainTip {
                height: 0,
                hash: [1; 32],
                cumulative_subsidy_issued: 0,
            }),
            transition_parent_hash: [1; 32],
            resulting_tip: ChainTip {
                height: 1,
                hash: [2; 32],
                cumulative_subsidy_issued: 5,
            },
        };
        let record = ChainstateV2Record {
            transition,
            snapshot: encode_snapshot(&state(2)).unwrap(),
            undo_payload: vec![1, 2, 3],
        }
        .serialize()
        .unwrap();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&record[..record.len() - 3])
            .unwrap();

        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.height, 0);
        assert_eq!(fs::metadata(&path).unwrap().len(), valid_len);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn every_incomplete_v2_tail_recovers_to_the_last_synced_v1_record() {
        use crate::chainstate_transition::{ChainTip, ChainstateTransition, TransitionKind};
        use crate::chainstate_v2_record::ChainstateV2Record;

        let seed_path = journal_path();
        ChainstateJournal::append_block_commit(
            &seed_path,
            0,
            [0; 32],
            [1; 32],
            0,
            &state(1),
            &BlockUndo::default(),
        )
        .unwrap();
        let base = fs::read(&seed_path).unwrap();
        let record = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 1,
                kind: TransitionKind::Connect,
                previous_tip: Some(ChainTip {
                    height: 0,
                    hash: [1; 32],
                    cumulative_subsidy_issued: 0,
                }),
                transition_parent_hash: [1; 32],
                resulting_tip: ChainTip {
                    height: 1,
                    hash: [2; 32],
                    cumulative_subsidy_issued: 5,
                },
            },
            snapshot: encode_snapshot(&state(2)).unwrap(),
            undo_payload: BlockUndo::default().serialize().unwrap(),
        }
        .serialize()
        .unwrap();

        for cut in 1..record.len() {
            let path = journal_path();
            let mut bytes = base.clone();
            bytes.extend_from_slice(&record[..cut]);
            fs::write(&path, bytes).unwrap();

            let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
            assert_eq!(recovered.height, 0, "cut point {cut}");
            assert_eq!(recovered.block_hash, [1; 32], "cut point {cut}");
            assert_eq!(recovered.utxos, state(1), "cut point {cut}");
            assert_eq!(
                fs::metadata(&path).unwrap().len(),
                base.len() as u64,
                "cut point {cut}"
            );

            fs::remove_file(&path).unwrap();
            let mut lock_path = path.as_os_str().to_os_string();
            lock_path.push(".lock");
            fs::remove_file(PathBuf::from(lock_path)).unwrap();
        }

        fs::remove_file(&seed_path).unwrap();
        let mut seed_lock = seed_path.as_os_str().to_os_string();
        seed_lock.push(".lock");
        fs::remove_file(PathBuf::from(seed_lock)).unwrap();
    }

    #[test]
    fn complete_corrupt_v2_record_is_not_mistaken_for_a_torn_tail() {
        use crate::chainstate_transition::{ChainTip, ChainstateTransition, TransitionKind};
        use crate::chainstate_v2_record::ChainstateV2Record;

        let path = journal_path();
        ChainstateJournal::append_block_commit(
            &path,
            0,
            [0; 32],
            [1; 32],
            0,
            &state(1),
            &BlockUndo::default(),
        )
        .unwrap();
        let base_len = fs::metadata(&path).unwrap().len() as usize;
        let record = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 1,
                kind: TransitionKind::Connect,
                previous_tip: Some(ChainTip {
                    height: 0,
                    hash: [1; 32],
                    cumulative_subsidy_issued: 0,
                }),
                transition_parent_hash: [1; 32],
                resulting_tip: ChainTip {
                    height: 1,
                    hash: [2; 32],
                    cumulative_subsidy_issued: 5,
                },
            },
            snapshot: encode_snapshot(&state(2)).unwrap(),
            undo_payload: BlockUndo::default().serialize().unwrap(),
        }
        .serialize()
        .unwrap();
        let mut bytes = fs::read(&path).unwrap();
        let mut corrupt = record;
        corrupt[32] ^= 0x40;
        bytes.extend_from_slice(&corrupt);
        fs::write(&path, bytes).unwrap();

        assert!(matches!(
            ChainstateJournal::recover_mixed(&path),
            Err(UtxoStoreError::MixedJournal(MixedJournalError::InvalidV2(
                crate::chainstate_v2_record::V2RecordError::ChecksumMismatch
            )))
        ));
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            (base_len + corrupt.len()) as u64
        );
        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn v2_disconnect_is_durable_before_memory_state_changes() {
        let path = journal_path();
        let mut active = state(42);
        let undo = BlockUndo::default();
        ChainstateJournal::append_block_commit(
            &path,
            9,
            [0; 32],
            [9; 32],
            400,
            &active,
            &BlockUndo::default(),
        )
        .unwrap();
        ChainstateJournal::append_block_commit(&path, 10, [9; 32], [10; 32], 500, &active, &undo)
            .unwrap();

        ChainstateJournal::disconnect_tip_and_commit_v2(
            &path,
            &mut active,
            [10; 32],
            9,
            [9; 32],
            400,
        )
        .unwrap();

        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.sequence, 2);
        assert_eq!(recovered.height, 9);
        assert_eq!(recovered.block_hash, [9; 32]);
        assert_eq!(recovered.cumulative_subsidy_issued, 400);
        assert_eq!(recovered.utxos, active);
        assert_eq!(recovered.decode_undo().unwrap(), BlockUndo::default());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn successive_v2_disconnects_preserve_parent_undo() {
        use crate::chainstate_transition::{ChainTip, ChainstateTransition, TransitionKind};
        use crate::chainstate_v2_record::ChainstateV2Record;

        let path = journal_path();
        let mut active = state(42);
        let undo = BlockUndo::default();
        ChainstateJournal::append_block_commit(
            &path,
            9,
            [0; 32],
            [9; 32],
            400,
            &active,
            &BlockUndo::default(),
        )
        .unwrap();
        ChainstateJournal::append_block_commit(&path, 10, [9; 32], [10; 32], 500, &active, &undo)
            .unwrap();
        let connect = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 2,
                kind: TransitionKind::Connect,
                previous_tip: Some(ChainTip {
                    height: 10,
                    hash: [10; 32],
                    cumulative_subsidy_issued: 500,
                }),
                transition_parent_hash: [10; 32],
                resulting_tip: ChainTip {
                    height: 11,
                    hash: [11; 32],
                    cumulative_subsidy_issued: 505,
                },
            },
            snapshot: encode_snapshot(&active).unwrap(),
            undo_payload: undo.serialize().unwrap(),
        };
        ChainstateJournal::append_v2_record(&path, &connect).unwrap();

        ChainstateJournal::disconnect_tip_and_commit_v2(
            &path,
            &mut active,
            [11; 32],
            10,
            [10; 32],
            500,
        )
        .unwrap();
        let after_first = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(after_first.undo_payload, undo.serialize().unwrap());

        ChainstateJournal::disconnect_tip_and_commit_v2(
            &path,
            &mut active,
            [10; 32],
            9,
            [9; 32],
            400,
        )
        .unwrap();
        let after_second = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(after_second.height, 9);
        assert_eq!(after_second.block_hash, [9; 32]);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn v2_disconnect_rejects_stale_active_utxos_without_appending_or_mutating() {
        let path = journal_path();
        let mut active = state(43);
        let before = active.clone();
        let recorded = state(42);
        ChainstateJournal::append_block_commit(
            &path,
            9,
            [0; 32],
            [9; 32],
            400,
            &recorded,
            &BlockUndo::default(),
        )
        .unwrap();
        ChainstateJournal::append_block_commit(
            &path,
            10,
            [9; 32],
            [10; 32],
            500,
            &recorded,
            &BlockUndo::default(),
        )
        .unwrap();
        let before_len = fs::metadata(&path).unwrap().len();

        assert!(ChainstateJournal::disconnect_tip_and_commit_v2(
            &path,
            &mut active,
            [10; 32],
            9,
            [9; 32],
            400,
        )
        .is_err());
        assert_eq!(active, before);
        assert_eq!(fs::metadata(&path).unwrap().len(), before_len);
        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn v2_disconnect_rejects_wrong_tip_without_appending_or_mutating() {
        let path = journal_path();
        let mut active = state(42);
        let before = active.clone();
        let undo = BlockUndo::default();
        ChainstateJournal::append_block_commit(
            &path,
            9,
            [0; 32],
            [9; 32],
            400,
            &active,
            &BlockUndo::default(),
        )
        .unwrap();
        ChainstateJournal::append_block_commit(&path, 10, [9; 32], [10; 32], 500, &active, &undo)
            .unwrap();
        let before_len = fs::metadata(&path).unwrap().len();

        assert!(ChainstateJournal::disconnect_tip_and_commit_v2(
            &path,
            &mut active,
            [77; 32],
            9,
            [9; 32],
            400,
        )
        .is_err());
        assert_eq!(active, before);
        assert_eq!(fs::metadata(&path).unwrap().len(), before_len);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn checkpoint_cannot_be_disconnected() {
        let path = journal_path();
        let mut active = state(42);
        ChainstateJournal::append_block_commit(
            &path,
            10,
            [0; 32],
            [10; 32],
            500,
            &active,
            &BlockUndo::default(),
        )
        .unwrap();
        let before_len = fs::metadata(&path).unwrap().len();
        let before = active.clone();

        assert!(ChainstateJournal::disconnect_tip_and_commit_v2(
            &path,
            &mut active,
            [10; 32],
            9,
            [9; 32],
            400,
        )
        .is_err());
        assert_eq!(active, before);
        assert_eq!(fs::metadata(&path).unwrap().len(), before_len);
        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn disconnect_rejects_parent_metadata_not_in_the_connect_record() {
        let path = journal_path();
        let mut active = state(42);
        ChainstateJournal::append_block_commit(
            &path,
            9,
            [0; 32],
            [9; 32],
            400,
            &active,
            &BlockUndo::default(),
        )
        .unwrap();
        ChainstateJournal::append_block_commit(
            &path,
            10,
            [9; 32],
            [10; 32],
            500,
            &active,
            &BlockUndo::default(),
        )
        .unwrap();
        let before_len = fs::metadata(&path).unwrap().len();
        let before = active.clone();

        assert!(ChainstateJournal::disconnect_tip_and_commit_v2(
            &path,
            &mut active,
            [10; 32],
            9,
            [77; 32],
            400,
        )
        .is_err());
        assert_eq!(active, before);
        assert_eq!(fs::metadata(&path).unwrap().len(), before_len);

        assert!(ChainstateJournal::disconnect_tip_and_commit_v2(
            &path,
            &mut active,
            [10; 32],
            9,
            [9; 32],
            399,
        )
        .is_err());
        assert_eq!(active, before);
        assert_eq!(fs::metadata(&path).unwrap().len(), before_len);
        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn concurrent_v2_block_commits_from_same_parent_allow_exactly_one_winner() {
        let path = journal_path();
        let initial = state(5);
        let genesis = ChainTip {
            height: 0,
            hash: [1; 32],
            cumulative_subsidy_issued: 0,
        };
        ChainstateJournal::initialize_v2_checkpoint(&path, genesis, &initial).unwrap();

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let mut workers = Vec::new();
        for block_hash in [[2; 32], [3; 32]] {
            let worker_path = path.clone();
            let worker_state = initial.clone();
            let worker_barrier = barrier.clone();
            workers.push(std::thread::spawn(move || {
                worker_barrier.wait();
                ChainstateJournal::append_block_commit_v2(
                    &worker_path,
                    1,
                    [1; 32],
                    block_hash,
                    5,
                    &worker_state,
                    &BlockUndo::default(),
                )
            }));
        }

        barrier.wait();
        let results: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(results.iter().filter(|result| result.is_err()).count(), 1);

        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.sequence, 1);
        assert_eq!(recovered.height, 1);
        assert!([[2; 32], [3; 32]].contains(&recovered.block_hash));

        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn power_loss_during_reorganization_append_recovers_old_or_new_branch() {
        let path = journal_path();
        ChainstateJournal::append_v2_record(&path, &checkpoint_record()).unwrap();
        ChainstateJournal::append_v2_record(&path, &next_connect_record()).unwrap();
        let durable_prefix = fs::read(&path).unwrap();
        let reorganization = ChainstateV2Record {
            transition: ChainstateTransition {
                sequence: 2,
                kind: TransitionKind::Reorganization,
                previous_tip: Some(ChainTip {
                    height: 1,
                    hash: [2; 32],
                    cumulative_subsidy_issued: 5,
                }),
                transition_parent_hash: [1; 32],
                resulting_tip: ChainTip {
                    height: 2,
                    hash: [3; 32],
                    cumulative_subsidy_issued: 10,
                },
            },
            snapshot: encode_snapshot(&state(3)).unwrap(),
            undo_payload: BlockUndo::default().serialize().unwrap(),
        };
        let frame = reorganization.serialize().unwrap();

        for write_boundary in 0..frame.len() {
            let mut sink = CrashModelSink {
                durable: durable_prefix.clone(),
                pending: Vec::new(),
                fail_after: Some(write_boundary),
                fail_sync: false,
            };
            assert!(append_synced_frame(&mut sink, &frame).is_err());
            let disk_image = sink_power_loss_image(&sink, sink.pending.len());
            fs::write(&path, disk_image).unwrap();

            let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
            assert_eq!(recovered.sequence, 1, "write boundary {write_boundary}");
            assert_eq!(recovered.height, 1, "write boundary {write_boundary}");
            assert_eq!(
                recovered.block_hash, [2; 32],
                "write boundary {write_boundary}"
            );
            assert_eq!(
                fs::metadata(&path).unwrap().len(),
                durable_prefix.len() as u64,
                "write boundary {write_boundary}"
            );
        }

        let mut synced = CrashModelSink {
            durable: durable_prefix.clone(),
            pending: Vec::new(),
            fail_after: None,
            fail_sync: false,
        };
        append_synced_frame(&mut synced, &frame).unwrap();
        fs::write(&path, sink_power_loss_image(&synced, 0)).unwrap();
        let recovered = ChainstateJournal::recover_mixed(&path).unwrap().unwrap();
        assert_eq!(recovered.sequence, 2);
        assert_eq!(recovered.height, 2);
        assert_eq!(recovered.block_hash, [3; 32]);
        assert_eq!(recovered.utxos, state(3));

        fs::remove_file(&path).unwrap();
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        fs::remove_file(PathBuf::from(lock_path)).unwrap();
    }

    #[test]
    fn reorganization_bundle_decoder_rejects_every_truncated_prefix() {
        let undo = BlockUndo::default().serialize().unwrap();
        let mut bundle = Vec::new();
        bundle.extend_from_slice(REORG_UNDO_BUNDLE_MAGIC);
        bundle.extend_from_slice(&REORG_UNDO_BUNDLE_VERSION.to_le_bytes());
        bundle.extend_from_slice(&1u32.to_le_bytes());
        bundle.extend_from_slice(&5u64.to_le_bytes());
        bundle.extend_from_slice(&[5; 32]);
        bundle.extend_from_slice(&25u128.to_le_bytes());
        bundle.extend_from_slice(&[4; 32]);
        bundle.extend_from_slice(&(undo.len() as u32).to_le_bytes());
        bundle.extend_from_slice(&undo);

        assert_eq!(decode_reorganization_undo_bundle(&bundle).unwrap().len(), 1);
        for end in 0..bundle.len() {
            assert!(
                decode_reorganization_undo_bundle(&bundle[..end]).is_err(),
                "truncated bundle unexpectedly accepted at byte {end}"
            );
        }
    }

    #[test]
    fn reorganization_bundle_decoder_rejects_impossible_count_before_allocation() {
        let mut bundle = Vec::new();
        bundle.extend_from_slice(REORG_UNDO_BUNDLE_MAGIC);
        bundle.extend_from_slice(&REORG_UNDO_BUNDLE_VERSION.to_le_bytes());
        bundle.extend_from_slice(&(MAX_REORG_UNDO_BUNDLE_ITEMS as u32).to_le_bytes());
        assert!(decode_reorganization_undo_bundle(&bundle).is_err());
    }

    #[test]
    fn reorganization_bundle_decoder_rejects_invalid_metadata_and_trailing_bytes() {
        let undo = BlockUndo::default().serialize().unwrap();
        let mut bundle = Vec::new();
        bundle.extend_from_slice(REORG_UNDO_BUNDLE_MAGIC);
        bundle.extend_from_slice(&REORG_UNDO_BUNDLE_VERSION.to_le_bytes());
        bundle.extend_from_slice(&2u32.to_le_bytes());
        for (height, hash, parent_hash) in [(5u64, [5; 32], [4; 32]), (6, [6; 32], [5; 32])] {
            bundle.extend_from_slice(&height.to_le_bytes());
            bundle.extend_from_slice(&hash);
            bundle.extend_from_slice(&25u128.to_le_bytes());
            bundle.extend_from_slice(&parent_hash);
            bundle.extend_from_slice(&(undo.len() as u32).to_le_bytes());
            bundle.extend_from_slice(&undo);
        }
        assert_eq!(decode_reorganization_undo_bundle(&bundle).unwrap().len(), 2);

        let mut invalid = Vec::new();
        let mut zero_count = bundle.clone();
        zero_count[12..16].copy_from_slice(&0u32.to_le_bytes());
        invalid.push(zero_count);

        let mut unsupported_version = bundle.clone();
        unsupported_version[8..12].copy_from_slice(&99u32.to_le_bytes());
        invalid.push(unsupported_version);

        let mut zero_hash = bundle.clone();
        zero_hash[24..56].fill(0);
        invalid.push(zero_hash);

        let mut duplicate_hash = bundle.clone();
        let second_hash_offset = 16 + 92 + undo.len() + 8;
        duplicate_hash[second_hash_offset..second_hash_offset + 32].copy_from_slice(&[5; 32]);
        invalid.push(duplicate_hash);

        let mut discontinuous_height = bundle.clone();
        let second_height_offset = 16 + 92 + undo.len();
        discontinuous_height[second_height_offset..second_height_offset + 8]
            .copy_from_slice(&8u64.to_le_bytes());
        invalid.push(discontinuous_height);

        let mut trailing_bytes = bundle.clone();
        trailing_bytes.push(0);
        invalid.push(trailing_bytes);

        let mut zero_parent_hash = bundle.clone();
        zero_parent_hash[16 + 56..16 + 88].fill(0);
        invalid.push(zero_parent_hash);

        let mut discontinuous_parent_hash = bundle.clone();
        let second_parent_offset = second_height_offset + 8 + 32 + 16;
        discontinuous_parent_hash[second_parent_offset..second_parent_offset + 32]
            .copy_from_slice(&[99; 32]);
        invalid.push(discontinuous_parent_hash);

        for malformed in invalid {
            assert!(
                matches!(
                    decode_reorganization_undo_bundle(&malformed),
                    Err(UtxoStoreError::Journal(JournalError::CorruptRecord))
                ),
                "malformed bundle was not rejected as a corrupt record"
            );
        }
    }

    #[test]
    fn legacy_v1_reorganization_bundle_recovers_parent_ancestry() {
        use crate::chainstate_journal_reader::JournalRecordSummary;

        let first = ChainTip {
            height: 5,
            hash: [5; 32],
            cumulative_subsidy_issued: 25,
        };
        let second = ChainTip {
            height: 6,
            hash: [6; 32],
            cumulative_subsidy_issued: 30,
        };
        let undo = BlockUndo::default().serialize().unwrap();
        let mut bundle = Vec::new();
        bundle.extend_from_slice(REORG_UNDO_BUNDLE_MAGIC);
        bundle.extend_from_slice(&1u32.to_le_bytes());
        bundle.extend_from_slice(&2u32.to_le_bytes());
        for tip in [first, second] {
            bundle.extend_from_slice(&tip.height.to_le_bytes());
            bundle.extend_from_slice(&tip.hash);
            bundle.extend_from_slice(&tip.cumulative_subsidy_issued.to_le_bytes());
            bundle.extend_from_slice(&(undo.len() as u32).to_le_bytes());
            bundle.extend_from_slice(&undo);
        }

        let record = JournalRecordSummary {
            format_version: 2,
            sequence: 7,
            kind: TransitionKind::Reorganization,
            previous_tip: None,
            resulting_tip: second,
            transition_parent_hash: [4; 32],
            byte_offset: 0,
            byte_length: 0,
            snapshot: Vec::new(),
            undo_payload: bundle.clone(),
        };
        assert_eq!(
            ChainstateJournal::parent_hash_for_tip_in_history(&[record.clone()], first).unwrap(),
            [4; 32]
        );
        assert_eq!(
            ChainstateJournal::parent_hash_for_tip_in_history(&[record], second).unwrap(),
            first.hash
        );

        let mut missing_ancestor = JournalRecordSummary {
            transition_parent_hash: [0; 32],
            undo_payload: bundle,
            ..JournalRecordSummary {
                format_version: 2,
                sequence: 7,
                kind: TransitionKind::Reorganization,
                previous_tip: None,
                resulting_tip: second,
                transition_parent_hash: [4; 32],
                byte_offset: 0,
                byte_length: 0,
                snapshot: Vec::new(),
                undo_payload: Vec::new(),
            }
        };
        assert!(matches!(
            ChainstateJournal::parent_hash_for_tip_in_history(&[missing_ancestor.clone()], first),
            Err(UtxoStoreError::Journal(JournalError::UndoNotFound))
        ));
        missing_ancestor.transition_parent_hash = [0; 32];
    }

    #[test]
    fn journal_rejects_non_extending_block_tip() {
        let path = journal_path();
        ChainstateJournal::append_commit(&path, 10, [0; 32], [1; 32], 5, &state(5), b"undo")
            .unwrap();
        assert!(matches!(
            ChainstateJournal::append_commit(&path, 12, [1; 32], [2; 32], 6, &state(6), b"undo"),
            Err(UtxoStoreError::Journal(JournalError::HeightDiscontinuity))
        ));
        fs::remove_file(path).unwrap();
    }
}
