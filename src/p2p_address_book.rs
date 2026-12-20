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
