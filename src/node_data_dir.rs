//! Process-lifetime exclusive lock for a node data directory.
//!
//! Acquire this only after selecting and validating the trusted network profile,
//! but before opening or mutating chainstate. The lock file is intentionally
//! persistent: the operating-system file lock, not file existence, represents
//! ownership, so a crash does not leave a stale lock that needs unsafe cleanup.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

const LOCK_FILE_NAME: &str = ".spnd-node.lock";

/// Holds the data-directory lock until this value is dropped.
#[derive(Debug)]
pub struct NodeDataDirLock {
    _file: File,
    path: PathBuf,
}

impl NodeDataDirLock {
    /// Acquire the directory's exclusive lock without creating the directory.
    ///
    /// Returns WouldBlock when another process already owns the lock.
    /// The caller must retain this guard for the entire period in which it
    /// accesses chainstate. The directory must already exist and be a directory.
    pub fn acquire(directory: impl AsRef<Path>) -> io::Result<Self> {
        let directory = directory.as_ref();
        let metadata = fs::metadata(directory)?;
        if !metadata.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "node data path is not a directory",
            ));
        }

        let path = directory.join(LOCK_FILE_NAME);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)?;
        file.try_lock()?;

        Ok(Self { _file: file, path })
    }

    /// Path of the stable lock file (existence does not indicate ownership).
    pub fn lock_path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "spnd-data-lock-{}-{nonce}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lock_is_exclusive_and_released_when_guard_drops() {
        let directory = TestDirectory::new();
        let first = NodeDataDirLock::acquire(&directory.0).unwrap();
        assert!(first.lock_path().is_file());

        let second = NodeDataDirLock::acquire(&directory.0);
        assert_eq!(second.unwrap_err().kind(), io::ErrorKind::WouldBlock);

        drop(first);
        assert!(NodeDataDirLock::acquire(&directory.0).is_ok());
    }

    #[test]
    fn acquisition_does_not_create_missing_data_directory() {
        let directory = TestDirectory::new();
        let missing = directory.0.join("not-created");
        assert_eq!(
            NodeDataDirLock::acquire(&missing).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(!missing.exists());
    }

    #[test]
    fn rejects_a_regular_file_as_data_directory() {
        let directory = TestDirectory::new();
        let file_path = directory.0.join("not-a-directory");
        File::create(&file_path).unwrap();
        assert_eq!(
            NodeDataDirLock::acquire(&file_path).unwrap_err().kind(),
            io::ErrorKind::NotADirectory
        );
    }
}
