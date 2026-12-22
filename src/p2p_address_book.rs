//! Bounded outbound peer address book with deterministic retry backoff.
//!
//! Discovery sources remain application-owned. This book tracks known
//! addresses and decides when they are eligible for another dial attempt.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerAddressBookError {
    CapacityReached,
    ZeroCapacity,
    ZeroRetryDelay,
    MaxRetryDelayBelowBase,
    InvalidPersistenceHeader,
    InvalidPersistedAddress(usize),
    NonCanonicalPersistedAddress(usize),
    DuplicatePersistedAddress(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AddressState {
    failures: u32,
    next_attempt: Instant,
    connected: bool,
}

#[derive(Debug)]
pub struct PeerAddressBook {
    entries: BTreeMap<SocketAddr, AddressState>,
    capacity: usize,
    base_retry_delay: Duration,
    max_retry_delay: Duration,
}

impl PeerAddressBook {
    pub fn new(
        capacity: usize,
        base_retry_delay: Duration,
        max_retry_delay: Duration,
    ) -> Result<Self, PeerAddressBookError> {
        if capacity == 0 {
            return Err(PeerAddressBookError::ZeroCapacity);
        }
        if base_retry_delay.is_zero() {
            return Err(PeerAddressBookError::ZeroRetryDelay);
        }
        if max_retry_delay < base_retry_delay {
            return Err(PeerAddressBookError::MaxRetryDelayBelowBase);
        }
        Ok(Self {
            entries: BTreeMap::new(),
            capacity,
            base_retry_delay,
            max_retry_delay,
        })
    }

    /// Restore a bounded address book from its versioned, canonical text snapshot.
    /// Retry history is intentionally reset: persisted data contains addresses only.
    pub fn from_persisted_str(
        input: &str,
        capacity: usize,
        base_retry_delay: Duration,
        max_retry_delay: Duration,
        now: Instant,
    ) -> Result<Self, PeerAddressBookError> {
        let mut lines = input.lines();
        if lines.next() != Some("sleep-panda-peer-addresses-v1") {
            return Err(PeerAddressBookError::InvalidPersistenceHeader);
        }
        let mut book = Self::new(capacity, base_retry_delay, max_retry_delay)?;
        for (index, raw) in lines.enumerate() {
            let address = raw
                .parse::<SocketAddr>()
                .map_err(|_| PeerAddressBookError::InvalidPersistedAddress(index + 2))?;
            if address.to_string() != raw {
                return Err(PeerAddressBookError::NonCanonicalPersistedAddress(
                    index + 2,
                ));
            }
            if !book.insert(address, now)? {
                return Err(PeerAddressBookError::DuplicatePersistedAddress(index + 2));
            }
        }
        Ok(book)
    }

    /// Load a persisted address snapshot without allowing the file to exceed
    /// the configured address capacity's maximum canonical encoding size.
    pub fn load_from_path(
        path: impl AsRef<std::path::Path>,
        capacity: usize,
        base_retry_delay: Duration,
        max_retry_delay: Duration,
        now: Instant,
    ) -> std::io::Result<Self> {
        use std::io::Read;

        // Canonical SocketAddr text is at most 48 bytes; include one newline
        // per row and a small header allowance. Read one extra byte to detect
        // oversized files before parsing or allocating an unbounded string.
        let maximum_bytes = capacity
            .checked_mul(50)
            .and_then(|bytes| bytes.checked_add(64))
            .ok_or_else(|| std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "address-book capacity exceeds persistence size bounds",
            ))?;
        let file = std::fs::File::open(path)?;
        let mut input = String::new();
        file.take((maximum_bytes as u64).saturating_add(1))
            .read_to_string(&mut input)?;
        if input.len() > maximum_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "persisted address book exceeds configured capacity bound",
            ));
        }
        Self::from_persisted_str(
            &input,
            capacity,
            base_retry_delay,
            max_retry_delay,
            now,
        )
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{error:?}")))
    }

    /// Load the persisted snapshot, or initialize an empty book if it is absent.
    ///
    /// Corrupt, oversized, or otherwise unreadable existing snapshots are errors:
    /// only NotFound is treated as a first-run condition.
    pub fn load_or_create_from_path(
        path: impl AsRef<std::path::Path>,
        capacity: usize,
        base_retry_delay: Duration,
        max_retry_delay: Duration,
        now: Instant,
    ) -> std::io::Result<Self> {
        match Self::load_from_path(
            path,
            capacity,
            base_retry_delay,
            max_retry_delay,
            now,
        ) {
            Ok(book) => Ok(book),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Self::new(capacity, base_retry_delay, max_retry_delay).map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{error:?}"))
                })
            }
            Err(error) => Err(error),
        }
    }

    /// Atomically publish the canonical address snapshot to a file.
    ///
    /// The temporary file is created beside the destination, flushed to disk,
    /// then renamed over the destination so readers do not observe a partial
    /// snapshot. Retry history is intentionally not persisted.
    pub fn persist_to_path(
        &self,
        path: impl AsRef<std::path::Path>,
    ) -> std::io::Result<()> {
        use std::io::Write;
        use std::time::{SystemTime, UNIX_EPOCH};

        let path = path.as_ref();
        let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let file_name = path.file_name().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "address-book path has no file name")
        })?;
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut temporary_name = file_name.to_os_string();
        temporary_name.push(format!(".tmp-{}-{nonce}", std::process::id()));
        let temporary_path = parent.join(temporary_name);

        let result = (|| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary_path)?;
            file.write_all(self.to_persisted_string().as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&temporary_path, path)?;

            // Persist the directory entry update as well as the file contents.
            // Without this, a crash after rename may lose the new snapshot on
            // filesystems that require the containing directory to be synced.
            #[cfg(unix)]
            std::fs::File::open(parent)?.sync_all()?;
            Ok(())
        })();

        if result.is_err() {
            let _ = std::fs::remove_file(&temporary_path);
        }
        result
    }

    /// Serialize known addresses in stable order for caller-owned durable storage.
    /// The snapshot deliberately excludes connection state and retry timestamps.
    pub fn to_persisted_string(&self) -> String {
        let mut output = String::from("sleep-panda-peer-addresses-v1\n");
        for address in self.entries.keys() {
            output.push_str(&address.to_string());
            output.push('\n');
        }
        output
    }

    /// Add a discovered address. Re-adding an existing address is idempotent
    /// and does not reset its retry history.
    pub fn insert(
        &mut self,
        address: SocketAddr,
        now: Instant,
    ) -> Result<bool, PeerAddressBookError> {
        if self.entries.contains_key(&address) {
            return Ok(false);
        }
        if self.entries.len() >= self.capacity {
            return Err(PeerAddressBookError::CapacityReached);
        }
        self.entries.insert(
            address,
            AddressState {
                failures: 0,
                next_attempt: now,
                connected: false,
            },
        );
        Ok(true)
    }

    /// Return due, disconnected addresses in stable socket-address order.
    pub fn due_addresses(&self, now: Instant, limit: usize) -> Vec<SocketAddr> {
        self.entries
            .iter()
            .filter(|(_, state)| !state.connected && state.next_attempt <= now)
            .take(limit)
            .map(|(address, _)| *address)
            .collect()
    }

    /// Record a failed dial and schedule capped exponential backoff.
    pub fn record_failure(&mut self, address: SocketAddr, now: Instant) -> bool {
        let Some(state) = self.entries.get_mut(&address) else {
            return false;
        };
        state.connected = false;
        state.failures = state.failures.saturating_add(1);
        let exponent = state.failures.saturating_sub(1).min(31);
        let delay = self
            .base_retry_delay
            .saturating_mul(1u32 << exponent)
            .min(self.max_retry_delay);
        state.next_attempt = now.checked_add(delay).unwrap_or(now);
        true
    }

    /// Mark a successful connection; connected addresses are not dialed again.
    pub fn record_success(&mut self, address: SocketAddr) -> bool {
        let Some(state) = self.entries.get_mut(&address) else {
            return false;
        };
        state.connected = true;
        state.failures = 0;
        true
    }

    /// Mark a disconnected peer eligible for a fresh attempt after the base delay.
    pub fn record_disconnected(&mut self, address: SocketAddr, now: Instant) -> bool {
        let Some(state) = self.entries.get_mut(&address) else {
            return false;
        };
        state.connected = false;
        state.next_attempt = now
            .checked_add(self.base_retry_delay)
            .unwrap_or(now + self.max_retry_delay);
        true
    }

    pub fn remove(&mut self, address: SocketAddr) -> bool {
        self.entries.remove(&address).is_some()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn address(port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
    }

    #[test]
    fn persist_to_path_publishes_round_trippable_snapshot() {
        let path = std::env::temp_dir().join(format!(
            "sleep-panda-address-book-persist-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let now = Instant::now();
        let mut book =
            PeerAddressBook::new(4, Duration::from_secs(1), Duration::from_secs(60)).unwrap();
        book.insert(address(18444), now).unwrap();
        book.insert(address(18445), now).unwrap();

        book.persist_to_path(&path).unwrap();
        let persisted = std::fs::read_to_string(&path).unwrap();
        assert_eq!(persisted, book.to_persisted_string());
        let restored = PeerAddressBook::from_persisted_str(
            &persisted,
            4,
            Duration::from_secs(1),
            Duration::from_secs(60),
            now,
        )
        .unwrap();
        assert_eq!(restored.to_persisted_string(), persisted);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn load_from_path_restores_snapshot_and_enforces_file_bound() {
        let path = std::env::temp_dir().join(format!(
            "sleep-panda-address-book-load-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let now = Instant::now();
        let mut book = PeerAddressBook::new(2, Duration::from_secs(1), Duration::from_secs(8)).unwrap();
        book.insert(address(18444), now).unwrap();
        book.persist_to_path(&path).unwrap();

        let restored = PeerAddressBook::load_from_path(
            &path, 2, Duration::from_secs(1), Duration::from_secs(8), now,
        ).unwrap();
        assert_eq!(restored.to_persisted_string(), book.to_persisted_string());

        std::fs::write(&path, vec![b'x'; 165]).unwrap();
        assert_eq!(
            PeerAddressBook::load_from_path(&path, 2, Duration::from_secs(1), Duration::from_secs(8), now)
                .unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn load_or_create_only_treats_missing_file_as_first_run() {
        let path = std::env::temp_dir().join(format!(
            "sleep-panda-address-book-first-run-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let now = Instant::now();
        let empty = PeerAddressBook::load_or_create_from_path(
            &path, 3, Duration::from_secs(1), Duration::from_secs(8), now,
        ).unwrap();
        assert!(empty.is_empty());

        std::fs::write(&path, "invalid snapshot").unwrap();
        assert_eq!(
            PeerAddressBook::load_or_create_from_path(
                &path, 3, Duration::from_secs(1), Duration::from_secs(8), now,
            ).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn persistence_round_trip_is_canonical_and_resets_retry_state() {
        let now = Instant::now();
        let mut book =
            PeerAddressBook::new(3, Duration::from_secs(1), Duration::from_secs(8)).unwrap();
        book.insert(address(2), now).unwrap();
        book.insert(address(1), now).unwrap();
        book.record_failure(address(1), now);

        let encoded = book.to_persisted_string();
        assert_eq!(
            encoded,
            "sleep-panda-peer-addresses-v1\n127.0.0.1:1\n127.0.0.1:2\n"
        );
        let restored = PeerAddressBook::from_persisted_str(
            &encoded,
            3,
            Duration::from_secs(1),
            Duration::from_secs(8),
            now,
        )
        .unwrap();
        assert_eq!(restored.due_addresses(now, 3), vec![address(1), address(2)]);
        assert_eq!(restored.to_persisted_string(), encoded);
    }

    #[test]
    fn persistence_rejects_bad_headers_noncanonical_and_duplicate_addresses() {
        let now = Instant::now();
        let restore = |input| {
            PeerAddressBook::from_persisted_str(
                input,
                4,
                Duration::from_secs(1),
                Duration::from_secs(4),
                now,
            )
        };
        assert_eq!(
            restore("wrong\n").err(),
            Some(PeerAddressBookError::InvalidPersistenceHeader)
        );
        assert_eq!(
            restore("sleep-panda-peer-addresses-v1\nnot-an-address\n").err(),
            Some(PeerAddressBookError::InvalidPersistedAddress(2))
        );
        assert_eq!(
            restore("sleep-panda-peer-addresses-v1\n127.0.0.1:01\n").err(),
            Some(PeerAddressBookError::NonCanonicalPersistedAddress(2))
        );
        assert_eq!(
            restore("sleep-panda-peer-addresses-v1\n127.0.0.1:1\n127.0.0.1:1\n").err(),
            Some(PeerAddressBookError::DuplicatePersistedAddress(3))
        );
    }

    #[test]
    fn persistence_obeys_configured_capacity() {
        let now = Instant::now();
        let result = PeerAddressBook::from_persisted_str(
            "sleep-panda-peer-addresses-v1\n127.0.0.1:1\n127.0.0.1:2\n",
            1,
            Duration::from_secs(1),
            Duration::from_secs(4),
            now,
        );
        assert_eq!(result.err(), Some(PeerAddressBookError::CapacityReached));
    }

    #[test]
    fn validates_capacity_and_retry_policy() {
        assert_eq!(
            PeerAddressBook::new(0, Duration::from_secs(1), Duration::from_secs(4)).err(),
            Some(PeerAddressBookError::ZeroCapacity)
        );
        assert_eq!(
            PeerAddressBook::new(1, Duration::ZERO, Duration::from_secs(4)).err(),
            Some(PeerAddressBookError::ZeroRetryDelay)
        );
        assert_eq!(
            PeerAddressBook::new(1, Duration::from_secs(2), Duration::from_secs(1)).err(),
            Some(PeerAddressBookError::MaxRetryDelayBelowBase)
        );
    }

    #[test]
    fn insertion_is_idempotent_and_capacity_is_bounded() {
        let now = Instant::now();
        let mut book =
            PeerAddressBook::new(1, Duration::from_secs(1), Duration::from_secs(8)).unwrap();
        assert_eq!(book.insert(address(1), now), Ok(true));
        assert_eq!(book.insert(address(1), now), Ok(false));
        assert_eq!(
            book.insert(address(2), now),
            Err(PeerAddressBookError::CapacityReached)
        );
        assert_eq!(book.len(), 1);
    }

    #[test]
    fn retries_use_capped_exponential_backoff_and_stable_order() {
        let now = Instant::now();
        let base = Duration::from_secs(2);
        let mut book = PeerAddressBook::new(3, base, Duration::from_secs(5)).unwrap();
        book.insert(address(2), now).unwrap();
        book.insert(address(1), now).unwrap();

        assert_eq!(book.due_addresses(now, 8), vec![address(1), address(2)]);
        assert!(book.record_failure(address(1), now));
        assert_eq!(
            book.due_addresses(now + Duration::from_secs(1), 8),
            vec![address(2)]
        );
        assert!(book.record_failure(address(1), now + base));
        assert!(!book
            .due_addresses(now + Duration::from_secs(5), 8)
            .contains(&address(1)));
        assert!(book
            .due_addresses(now + Duration::from_secs(6), 8)
            .contains(&address(1)));
        assert!(book.record_failure(address(1), now + Duration::from_secs(6)));
        assert!(!book
            .due_addresses(now + Duration::from_secs(10), 8)
            .contains(&address(1)));
        assert!(book
            .due_addresses(now + Duration::from_secs(11), 8)
            .contains(&address(1)));
    }

    #[test]
    fn connected_addresses_are_suppressed_until_disconnected() {
        let now = Instant::now();
        let mut book =
            PeerAddressBook::new(1, Duration::from_secs(1), Duration::from_secs(4)).unwrap();
        book.insert(address(1), now).unwrap();
        assert!(book.record_success(address(1)));
        assert!(book
            .due_addresses(now + Duration::from_secs(10), 1)
            .is_empty());
        assert!(book.record_disconnected(address(1), now));
        assert!(book
            .due_addresses(now + Duration::from_secs(1), 1)
            .contains(&address(1)));
    }

    #[test]
    fn unknown_addresses_do_not_change_book() {
        let mut book =
            PeerAddressBook::new(1, Duration::from_secs(1), Duration::from_secs(4)).unwrap();
        let now = Instant::now();
        assert!(!book.record_failure(address(9), now));
        assert!(!book.record_success(address(9)));
        assert!(!book.record_disconnected(address(9), now));
        assert!(!book.remove(address(9)));
    }
}
