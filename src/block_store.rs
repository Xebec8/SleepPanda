//! Immutable, content-addressed storage for already-validated serialized blocks.
//!
//! The store checks framing, size bounds, stored block identifier, and a
//! SHA-256 corruption checksum. It does not parse blocks or prove that the
//! caller-supplied identifier hashes the payload: callers must validate and
//! derive that identifier before insertion. Chain metadata and active-tip
//! recovery remain the responsibility of the chainstate journal and index.

use crate::block::{Block, BlockEncodingError, BlockEncodingLimits};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAGIC: &[u8; 8] = b"SPNDBLK1";
const VERSION: u32 = 1;
const FIXED_BYTES: usize = 8 + 4 + 32 + 8 + 32;

/// Aggregate limits applied before recovery loads the decoded block graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockStoreRecoveryLimits {
    pub max_blocks: usize,
    pub max_total_bytes: u64,
}

impl Default for BlockStoreRecoveryLimits {
    fn default() -> Self {
        Self {
            max_blocks: 1_000_000,
            max_total_bytes: 64 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockStoreError {
    InvalidMagic,
    UnsupportedVersion(u32),
    IdentifierMismatch,
    ChecksumMismatch,
    Truncated,
    TrailingBytes,
    PayloadTooLarge,
    LengthOverflow,
    HashCollision,
    InvalidIdentifierFilename,
    GenesisMissing,
    OrphanedBlocks,
    BatchPayloadTooLarge,
    RecoveryBlockCountLimit,
    RecoveryByteLimit,
    StorageByteLimit,
}

impl std::fmt::Display for BlockStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for BlockStoreError {}

#[derive(Debug)]
pub enum BlockStoreIoError {
    Io(io::Error),
    Format(BlockStoreError),
    BlockEncoding(BlockEncodingError),
}
impl From<io::Error> for BlockStoreIoError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<BlockEncodingError> for BlockStoreIoError {
    fn from(e: BlockEncodingError) -> Self {
        Self::BlockEncoding(e)
    }
}
impl From<BlockStoreError> for BlockStoreIoError {
    fn from(e: BlockStoreError) -> Self {
        Self::Format(e)
    }
}

#[derive(Clone)]
pub struct BlockStore {
    directory: PathBuf,
}

impl BlockStore {
    /// Hold an exclusive store-wide lock while taking a consistent recovery
    /// snapshot. All writes through this API acquire the same lock first.
    pub fn lock_exclusive(&self) -> Result<File, BlockStoreIoError> {
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(self.directory.join(".store.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Open an existing block-store directory without creating it.
    ///
    /// Startup code should use this after validating trusted network/profile
    /// metadata when it must refuse missing storage rather than implicitly
    /// creating a new directory. This constructor performs no writes; methods
    /// that acquire locks or persist blocks retain their normal write behavior.
    pub fn open_existing(directory: impl AsRef<Path>) -> Result<Self, BlockStoreIoError> {
        let metadata = fs::metadata(directory.as_ref())?;
        if !metadata.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "block store path is not a directory",
            )
            .into());
        }
        Ok(Self {
            directory: directory.as_ref().to_path_buf(),
        })
    }

    /// Open a block-store directory, creating it if it does not yet exist.
    ///
    /// Use only after startup has validated the trusted network/profile
    /// configuration and decided that creating fresh storage is permitted.
    pub fn open(directory: impl AsRef<Path>) -> Result<Self, BlockStoreIoError> {
        fs::create_dir_all(directory.as_ref())?;
        Self::open_existing(directory)
    }

    /// Insert validated serialized block bytes. Returns false for an identical existing record.
    pub fn put(
        &self,
        block_id: &[u8; 32],
        payload: &[u8],
        max_payload_bytes: usize,
    ) -> Result<bool, BlockStoreIoError> {
        let _store_lock = self.lock_exclusive()?;
        self.put_unlocked(block_id, payload, max_payload_bytes, None)
    }

    /// Insert a record under an aggregate on-disk byte ceiling.
    pub fn put_with_total_limit(&self, block_id: &[u8; 32], payload: &[u8], max_payload_bytes: usize, max_total_bytes: u64) -> Result<bool, BlockStoreIoError> {
        let _store_lock = self.lock_exclusive()?;
        self.put_unlocked(block_id, payload, max_payload_bytes, Some(max_total_bytes))
    }

    /// Insert while the caller already holds this store's exclusive lock.
    /// Used to keep block publication and the matching journal transition
    /// inside one store-before-journal critical section.
    fn put_unlocked(
        &self,
        block_id: &[u8; 32],
        payload: &[u8],
        max_payload_bytes: usize,
        max_total_bytes: Option<u64>,
    ) -> Result<bool, BlockStoreIoError> {
        if payload.is_empty() || payload.len() > max_payload_bytes {
            return Err(BlockStoreError::PayloadTooLarge.into());
        }
        let destination = self.block_path(block_id);
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(self.lock_path(block_id))?;
        lock.lock()?;
        if destination.exists() {
            let existing = self.read_unlocked(block_id, max_payload_bytes)?;
            if existing == payload {
                return Ok(false);
            }
            return Err(BlockStoreError::HashCollision.into());
        }

        let frame = encode_frame(block_id, payload)?;
        if let Some(limit) = max_total_bytes {
            let mut used = 0u64;
            for id in self.list_block_ids()? {
                used = used.checked_add(fs::metadata(self.block_path(&id))?.len())
                    .ok_or(BlockStoreError::LengthOverflow)?;
            }
            let next = used.checked_add(frame.len() as u64)
                .ok_or(BlockStoreError::LengthOverflow)?;
            if next > limit { return Err(BlockStoreError::StorageByteLimit.into()); }
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut temporary = None;
        let mut file = None;
        for attempt in 0..32u32 {
            let candidate = self.directory.join(format!(
                ".{}.{}.{}.tmp",
                hex(block_id),
                std::process::id(),
                stamp + u128::from(attempt)
            ));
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
                "could not allocate block-store temporary file",
            )
        })?;
        let write_result = (|| -> io::Result<()> {
            let mut output = file.expect("temporary file is allocated with its path");
            output.write_all(&frame)?;
            output.sync_all()?;
            drop(output);
            fs::rename(&temporary, &destination)?;
            sync_directory(&self.directory)?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        write_result?;
        Ok(true)
    }

    pub fn get(
        &self,
        block_id: &[u8; 32],
        max_payload_bytes: usize,
    ) -> Result<Vec<u8>, BlockStoreIoError> {
        self.read_unlocked(block_id, max_payload_bytes)
    }

    /// Load a sequence of serialized block bodies for peer serving, preserving
    /// request order and stopping before the aggregate payload byte budget.
    /// Each body is independently checksum-verified and size-limited.
    /// If the first body alone exceeds the batch budget, returns an error
    /// rather than an empty response that could hide an invalid budget.
    pub fn get_payload_batch(
        &self,
        block_ids: &[[u8; 32]],
        max_block_bytes: usize,
        max_batch_bytes: usize,
    ) -> Result<Vec<Vec<u8>>, BlockStoreIoError> {
        let mut payloads = Vec::new();
        let mut total_bytes = 0usize;
        for block_id in block_ids {
            let payload = self.get(block_id, max_block_bytes)?;
            let next_total = total_bytes
                .checked_add(payload.len())
                .ok_or(BlockStoreError::LengthOverflow)?;
            if next_total > max_batch_bytes {
                if payloads.is_empty() {
                    return Err(BlockStoreError::BatchPayloadTooLarge.into());
                }
                break;
            }
            total_bytes = next_total;
            payloads.push(payload);
        }
        Ok(payloads)
    }

    /// Enumerate block identifiers present in the store. This is discovery
    /// only: callers must load and fully consensus-validate each block before
    /// treating it as part of a chain. Lock files and temporary files are ignored.
    pub fn list_block_ids(&self) -> Result<Vec<[u8; 32]>, BlockStoreIoError> {
        let mut identifiers = Vec::new();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("blk") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|value| value.to_str())
                .ok_or(BlockStoreError::InvalidIdentifierFilename)?;
            let id = decode_hex_id(stem).ok_or(BlockStoreError::InvalidIdentifierFilename)?;
            identifiers.push(id);
        }
        identifiers.sort_unstable();
        identifiers.dedup();
        Ok(identifiers)
    }

    /// Load all stored canonical blocks in deterministic parent-before-child
    /// order from the configured genesis identifier. This checks graph linkage
    /// only; callers must still perform full consensus validation before indexing.
    pub fn load_linked_blocks_from_genesis(
        &self,
        genesis_id: &[u8; 32],
        limits: BlockEncodingLimits,
    ) -> Result<Vec<([u8; 32], Block)>, BlockStoreIoError> {
        self.load_linked_blocks_from_genesis_with_limits(
            genesis_id,
            limits,
            BlockStoreRecoveryLimits::default(),
        )
    }

    pub fn load_linked_blocks_from_genesis_with_limits(
        &self,
        genesis_id: &[u8; 32],
        limits: BlockEncodingLimits,
        recovery_limits: BlockStoreRecoveryLimits,
    ) -> Result<Vec<([u8; 32], Block)>, BlockStoreIoError> {
        use std::collections::{BTreeMap, VecDeque};

        let identifiers = self.list_block_ids()?;
        if identifiers.len() > recovery_limits.max_blocks {
            return Err(BlockStoreError::RecoveryBlockCountLimit.into());
        }
        let mut total_bytes = 0u64;
        for id in &identifiers {
            let size = fs::metadata(self.block_path(id))?.len();
            total_bytes = total_bytes
                .checked_add(size)
                .ok_or(BlockStoreError::LengthOverflow)?;
            if total_bytes > recovery_limits.max_total_bytes {
                return Err(BlockStoreError::RecoveryByteLimit.into());
            }
        }
        if !identifiers.iter().any(|id| id == genesis_id) {
            return Err(BlockStoreError::GenesisMissing.into());
        }

        let mut blocks = BTreeMap::new();
        let mut children: BTreeMap<[u8; 32], Vec<[u8; 32]>> = BTreeMap::new();
        for id in identifiers {
            let block = self.get_block(&id, limits)?;
            children
                .entry(block.header.previous_block_hash)
                .or_default()
                .push(id);
            blocks.insert(id, block);
        }
        for ids in children.values_mut() {
            ids.sort_unstable();
        }

        let mut ordered = Vec::with_capacity(blocks.len());
        let mut visited = std::collections::BTreeSet::new();
        let mut queue = VecDeque::from([*genesis_id]);
        while let Some(parent_id) = queue.pop_front() {
            if !visited.insert(parent_id) {
                continue;
            }
            let block = blocks
                .remove(&parent_id)
                .ok_or(BlockStoreError::GenesisMissing)?;
            ordered.push((parent_id, block));
            if let Some(child_ids) = children.get(&parent_id) {
                queue.extend(child_ids.iter().copied());
            }
        }
        if !blocks.is_empty() {
            return Err(BlockStoreError::OrphanedBlocks.into());
        }
        Ok(ordered)
    }

    /// Encode and persist a canonical block envelope. The identifier must
    /// already have been derived by the caller from fully validated consensus data.
    pub fn put_block(
        &self,
        block_id: &[u8; 32],
        block: &Block,
        limits: BlockEncodingLimits,
    ) -> Result<bool, BlockStoreIoError> {
        let payload = block.serialize(limits)?;
        self.put(block_id, &payload, limits.max_block_bytes)
    }

    /// Persist a block while the caller holds the store-wide exclusive lock.
    /// The lock must remain held through the corresponding journal commit.
    pub(crate) fn put_block_with_store_lock(
        &self,
        _store_lock: &File,
        block_id: &[u8; 32],
        block: &Block,
        limits: BlockEncodingLimits,
    ) -> Result<bool, BlockStoreIoError> {
        let payload = block.serialize(limits)?;
        self.put_unlocked(block_id, &payload, limits.max_block_bytes, None)
    }

    /// Persist a block under an aggregate framed-byte ceiling while the caller holds the store lock.
    pub(crate) fn put_block_with_store_lock_and_total_limit(&self, _store_lock: &File, block_id: &[u8; 32], block: &Block, limits: BlockEncodingLimits, max_total_bytes: u64) -> Result<bool, BlockStoreIoError> {
        let payload = block.serialize(limits)?;
        self.put_unlocked(block_id, &payload, limits.max_block_bytes, Some(max_total_bytes))
    }

    /// Load, checksum, and decode a canonical block envelope from disk.
    pub fn get_block(
        &self,
        block_id: &[u8; 32],
        limits: BlockEncodingLimits,
    ) -> Result<Block, BlockStoreIoError> {
        let payload = self.get(block_id, limits.max_block_bytes)?;
        Ok(Block::deserialize(&payload, limits)?)
    }

    fn read_unlocked(
        &self,
        expected_id: &[u8; 32],
        max_payload_bytes: usize,
    ) -> Result<Vec<u8>, BlockStoreIoError> {
        let path = self.block_path(expected_id);
        let metadata = fs::metadata(&path)?;
        let max_file = u64::try_from(max_payload_bytes)
            .map_err(|_| BlockStoreError::LengthOverflow)?
            .checked_add(FIXED_BYTES as u64)
            .ok_or(BlockStoreError::LengthOverflow)?;
        if metadata.len() > max_file {
            return Err(BlockStoreError::PayloadTooLarge.into());
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        let read_limit = max_file.checked_add(1).unwrap_or(max_file);
        File::open(path)?.take(read_limit).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).map_err(|_| BlockStoreError::LengthOverflow)? > max_file {
            return Err(BlockStoreError::PayloadTooLarge.into());
        }
        decode_frame(&bytes, expected_id, max_payload_bytes).map_err(Into::into)
    }

    fn block_path(&self, id: &[u8; 32]) -> PathBuf {
        self.directory.join(format!("{}.blk", hex(id)))
    }
    fn lock_path(&self, id: &[u8; 32]) -> PathBuf {
        self.directory.join(format!("{}.lock", hex(id)))
    }
}

fn encode_frame(id: &[u8; 32], payload: &[u8]) -> Result<Vec<u8>, BlockStoreError> {
    let length = u64::try_from(payload.len()).map_err(|_| BlockStoreError::LengthOverflow)?;
    let mut frame = Vec::with_capacity(FIXED_BYTES + payload.len());
    frame.extend_from_slice(MAGIC);
    frame.extend_from_slice(&VERSION.to_le_bytes());
    frame.extend_from_slice(id);
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend_from_slice(payload);
    let checksum = Sha256::digest(&frame);
    frame.extend_from_slice(&checksum);
    Ok(frame)
}

fn decode_frame(
    bytes: &[u8],
    expected_id: &[u8; 32],
    max_payload_bytes: usize,
) -> Result<Vec<u8>, BlockStoreError> {
    if bytes.len() < FIXED_BYTES {
        return Err(BlockStoreError::Truncated);
    }
    if &bytes[..8] != MAGIC {
        return Err(BlockStoreError::InvalidMagic);
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().expect("fixed frame slice"));
    if version != VERSION {
        return Err(BlockStoreError::UnsupportedVersion(version));
    }
    if &bytes[12..44] != expected_id {
        return Err(BlockStoreError::IdentifierMismatch);
    }
    let length = u64::from_le_bytes(bytes[44..52].try_into().expect("fixed frame slice"));
    let length = usize::try_from(length).map_err(|_| BlockStoreError::LengthOverflow)?;
    if length == 0 || length > max_payload_bytes {
        return Err(BlockStoreError::PayloadTooLarge);
    }
    let expected_len = 52usize
        .checked_add(length)
        .and_then(|n| n.checked_add(32))
        .ok_or(BlockStoreError::LengthOverflow)?;
    if bytes.len() < expected_len {
        return Err(BlockStoreError::Truncated);
    }
    if bytes.len() > expected_len {
        return Err(BlockStoreError::TrailingBytes);
    }
    let checksum_start = 52 + length;
    let checksum = Sha256::digest(&bytes[..checksum_start]);
    if checksum.as_slice() != &bytes[checksum_start..] {
        return Err(BlockStoreError::ChecksumMismatch);
    }
    Ok(bytes[52..checksum_start].to_vec())
}

fn decode_hex_id(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 {
        return None;
    }
    let mut result = [0u8; 32];
    for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
        let high = hex_nibble(pair[0])?;
        let low = hex_nibble(pair[1])?;
        result[index] = (high << 4) | low;
    }
    Some(result)
}

fn hex_nibble(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        _ => None,
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    result
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TEST_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    fn directory() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "sleeppanda-block-store-{}-{stamp}-{sequence}",
            std::process::id()
        ))
    }

    #[test]
    fn recovery_rejects_aggregate_block_count_and_byte_budget_excess() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [0x31; 32];
        let child = [0x32; 32];
        store.put(&genesis, b"genesis payload", 100).unwrap();
        store.put(&child, b"child payload", 100).unwrap();
        let encoding_limits = BlockEncodingLimits {
            max_block_bytes: 4096,
            max_transactions: 2,
            max_transaction_bytes: 1024,
        };

        assert!(matches!(
            store.load_linked_blocks_from_genesis_with_limits(
                &genesis,
                encoding_limits,
                BlockStoreRecoveryLimits {
                    max_blocks: 1,
                    max_total_bytes: u64::MAX,
                },
            ),
            Err(BlockStoreIoError::Format(
                BlockStoreError::RecoveryBlockCountLimit
            ))
        ));

        let aggregate_size = fs::metadata(store.block_path(&genesis)).unwrap().len()
            + fs::metadata(store.block_path(&child)).unwrap().len();
        assert!(matches!(
            store.load_linked_blocks_from_genesis_with_limits(
                &genesis,
                encoding_limits,
                BlockStoreRecoveryLimits {
                    max_blocks: 2,
                    max_total_bytes: aggregate_size - 1,
                },
            ),
            Err(BlockStoreIoError::Format(
                BlockStoreError::RecoveryByteLimit
            ))
        ));

        // Exact boundary passes the aggregate gate and proceeds to decode;
        // these deliberately opaque payloads fail at block-envelope decoding.
        assert!(matches!(
            store.load_linked_blocks_from_genesis_with_limits(
                &genesis,
                encoding_limits,
                BlockStoreRecoveryLimits {
                    max_blocks: 2,
                    max_total_bytes: aggregate_size,
                },
            ),
            Err(BlockStoreIoError::BlockEncoding(_))
        ));
        drop(store);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn store_wide_lock_blocks_concurrent_block_insertions() {
        use std::sync::mpsc;
        use std::time::Duration;

        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let guard = store.lock_exclusive().unwrap();
        let worker_path = path.clone();
        let (attempted_tx, attempted_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();

        let worker = std::thread::spawn(move || {
            let worker_store = BlockStore::open(worker_path).unwrap();
            attempted_tx.send(()).unwrap();
            let result = worker_store.put(&[0x77; 32], b"new block", 1024);
            finished_tx.send(result.is_ok()).unwrap();
        });

        attempted_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(finished_rx
            .recv_timeout(Duration::from_millis(100))
            .is_err());
        drop(guard);
        assert!(finished_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        worker.join().unwrap();
        drop(store);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn stores_and_reloads_immutable_block_bytes_after_reopen() {
        let path = directory();
        let id = [0x42; 32];
        let payload = b"canonical serialized block bytes";
        let store = BlockStore::open(&path).unwrap();
        assert!(store.put(&id, payload, 1024).unwrap());
        assert!(!store.put(&id, payload, 1024).unwrap());
        drop(store);
        let reopened = BlockStore::open(&path).unwrap();
        assert_eq!(reopened.get(&id, 1024).unwrap(), payload);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn stores_and_decodes_canonical_block_after_reopen() {
        use crate::block::{Block, BlockEncodingLimits};
        use crate::header::BlockHeader;

        let path = directory();
        let id = [0x55; 32];
        let limits = BlockEncodingLimits {
            max_block_bytes: 4096,
            max_transactions: 4,
            max_transaction_bytes: 1024,
        };
        let block = Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: [0x11; 32],
                transaction_merkle_root: [0x22; 32],
                timestamp: 1_700_000_000,
                target: [0x33; 32],
                nonce: 9,
            },
            transactions: vec![vec![1, 2, 3], vec![4, 5]],
        };
        {
            let store = BlockStore::open(&path).unwrap();
            assert!(store.put_block(&id, &block, limits).unwrap());
        }
        let reopened = BlockStore::open(&path).unwrap();
        assert_eq!(reopened.get_block(&id, limits).unwrap(), block);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn loads_linked_blocks_parent_before_children_and_reports_orphans() {
        use crate::block::{Block, BlockEncodingLimits};
        use crate::header::BlockHeader;

        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let limits = BlockEncodingLimits {
            max_block_bytes: 4096,
            max_transactions: 2,
            max_transaction_bytes: 1024,
        };
        let make_block = |parent, marker| Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: parent,
                transaction_merkle_root: [marker; 32],
                timestamp: 1_700_000_000 + u64::from(marker),
                target: [0x33; 32],
                nonce: u64::from(marker),
            },
            transactions: vec![vec![marker]],
        };
        let genesis = [1; 32];
        let child = [2; 32];
        let grandchild = [3; 32];
        store
            .put_block(&grandchild, &make_block(child, 3), limits)
            .unwrap();
        store
            .put_block(&child, &make_block(genesis, 2), limits)
            .unwrap();
        store
            .put_block(&genesis, &make_block([0; 32], 1), limits)
            .unwrap();
        let ordered = store
            .load_linked_blocks_from_genesis(&genesis, limits)
            .unwrap();
        assert_eq!(
            ordered.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![genesis, child, grandchild]
        );

        let orphan = [9; 32];
        store
            .put_block(&orphan, &make_block([8; 32], 9), limits)
            .unwrap();
        assert!(matches!(
            store.load_linked_blocks_from_genesis(&genesis, limits),
            Err(BlockStoreIoError::Format(BlockStoreError::OrphanedBlocks))
        ));
        drop(store);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn payload_batch_preserves_order_and_stops_at_aggregate_byte_budget() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let first = [0x01; 32];
        let second = [0x02; 32];
        let third = [0x03; 32];
        store.put(&first, b"one", 100).unwrap();
        store.put(&second, b"two2", 100).unwrap();
        store.put(&third, b"three", 100).unwrap();

        assert_eq!(
            store
                .get_payload_batch(&[third, first, second], 100, 8)
                .unwrap(),
            vec![b"three".to_vec(), b"one".to_vec()]
        );
        assert!(matches!(
            store.get_payload_batch(&[third], 100, 4),
            Err(BlockStoreIoError::Format(
                BlockStoreError::BatchPayloadTooLarge
            ))
        ));
        assert_eq!(
            store.get_payload_batch(&[], 100, 0).unwrap(),
            Vec::<Vec<u8>>::new()
        );
        drop(store);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn lists_block_ids_in_stable_order_and_ignores_other_files() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let high = [0xf0; 32];
        let low = [0x01; 32];
        store.put(&high, b"high", 100).unwrap();
        store.put(&low, b"low", 100).unwrap();
        assert_eq!(store.list_block_ids().unwrap(), vec![low, high]);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn rejects_malformed_block_identifier_filename() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        fs::write(path.join("not-a-block-id.blk"), b"ignored?").unwrap();
        assert!(matches!(
            store.list_block_ids(),
            Err(BlockStoreIoError::Format(
                BlockStoreError::InvalidIdentifierFilename
            ))
        ));
        drop(store);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn rejects_different_payload_for_existing_identifier() {
        let path = directory();
        let id = [0x11; 32];
        let store = BlockStore::open(&path).unwrap();
        store.put(&id, b"first", 100).unwrap();
        assert!(matches!(
            store.put(&id, b"second", 100),
            Err(BlockStoreIoError::Format(BlockStoreError::HashCollision))
        ));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn rejects_corrupt_truncated_and_oversized_records() {
        let id = [0x22; 32];
        let encoded = encode_frame(&id, b"payload").unwrap();
        assert_eq!(
            decode_frame(&encoded[..encoded.len() - 1], &id, 100),
            Err(BlockStoreError::Truncated)
        );
        let mut corrupt = encoded.clone();
        corrupt[53] ^= 1;
        assert_eq!(
            decode_frame(&corrupt, &id, 100),
            Err(BlockStoreError::ChecksumMismatch)
        );
        assert_eq!(
            decode_frame(&encoded, &id, 2),
            Err(BlockStoreError::PayloadTooLarge)
        );
    }

    #[test]
    fn rejects_identifier_mismatch_and_trailing_bytes() {
        let id = [0x33; 32];
        let encoded = encode_frame(&id, b"payload").unwrap();
        assert_eq!(
            decode_frame(&encoded, &[0x34; 32], 100),
            Err(BlockStoreError::IdentifierMismatch)
        );
        let mut trailing = encoded;
        trailing.push(0);
        assert_eq!(
            decode_frame(&trailing, &id, 100),
            Err(BlockStoreError::TrailingBytes)
        );
    }

    #[test]
    fn open_existing_does_not_create_missing_directory() {
        let path = directory();
        assert!(!path.exists());
        assert!(matches!(
            BlockStore::open_existing(&path),
            Err(BlockStoreIoError::Io(error)) if error.kind() == io::ErrorKind::NotFound
        ));
        assert!(!path.exists());

        fs::create_dir_all(&path).unwrap();
        let store = BlockStore::open_existing(&path).unwrap();
        assert!(store.list_block_ids().unwrap().is_empty());
        assert!(!path.join(".store.lock").exists());
        drop(store);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn open_existing_rejects_regular_file_without_mutation() {
        let path = directory();
        fs::write(&path, b"not a directory").unwrap();
        assert!(matches!(
            BlockStore::open_existing(&path),
            Err(BlockStoreIoError::Io(error)) if error.kind() == io::ErrorKind::NotADirectory
        ));
        assert_eq!(fs::read(&path).unwrap(), b"not a directory");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn cloned_handle_reads_and_writes_the_same_persistent_store() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let shared = store.clone();
        let first_id = [0x41; 32];
        let second_id = [0x42; 32];

        store.put(&first_id, b"written by original", 100).unwrap();
        assert_eq!(shared.get(&first_id, 100).unwrap(), b"written by original");

        shared.put(&second_id, b"written by clone", 100).unwrap();
        assert_eq!(store.get(&second_id, 100).unwrap(), b"written by clone");

        drop(shared);
        drop(store);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn live_write_enforces_aggregate_framed_byte_limit_and_allows_duplicates() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let existing_id = [0x61; 32];
        let candidate_id = [0x62; 32];
        store.put(&existing_id, b"existing", 100).unwrap();
        let existing_bytes = fs::metadata(store.block_path(&existing_id)).unwrap().len();
        let candidate_frame_bytes = encode_frame(&candidate_id, b"candidate").unwrap().len() as u64;

        assert!(matches!(
            store.put_with_total_limit(
                &candidate_id, b"candidate", 100,
                existing_bytes + candidate_frame_bytes - 1,
            ),
            Err(BlockStoreIoError::Format(BlockStoreError::StorageByteLimit))
        ));
        assert!(!store.list_block_ids().unwrap().contains(&candidate_id));

        assert!(store.put_with_total_limit(
            &candidate_id, b"candidate", 100,
            existing_bytes + candidate_frame_bytes,
        ).unwrap());
        assert!(!store.put_with_total_limit(
            &candidate_id, b"candidate", 100,
            existing_bytes + candidate_frame_bytes,
        ).unwrap(), "identical duplicate remains a no-op at the exact ceiling");

        drop(store);
        fs::remove_dir_all(path).unwrap();
    }
}
