//! Bounded tracking for outstanding peer transaction-body requests.
//!
//! This tracker is transport-agnostic: callers choose request timeouts, retry
//! policy, and whether an expired request should be sent to another peer.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::node_resource_budget::{NodeResource, NodeResourceBudget};

/// A request that timed out and is eligible for caller-managed retry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExpiredTransactionRequest {
    pub peer_id: u64,
    pub transaction_id: [u8; 32],
}

/// Tracks outstanding GetData requests, keyed by source peer and transaction ID.
#[derive(Debug)]
pub struct PendingTransactionRequests {
    capacity: usize,
    requested_at: HashMap<(u64, [u8; 32]), Instant>,
    resource_budget: Option<NodeResourceBudget>,
}

impl PendingTransactionRequests {
    /// Create a tracker with a hard upper bound on outstanding peer/ID pairs.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            requested_at: HashMap::new(),
            resource_budget: None,
        }
    }

    /// Create a tracker that shares the node-wide outstanding-request ceiling.
    pub fn new_with_resource_budget(capacity: usize, budget: NodeResourceBudget) -> Self {
        Self {
            capacity,
            requested_at: HashMap::new(),
            resource_budget: Some(budget),
        }
    }

    fn release_slots(&mut self, count: usize) {
        if count > 0 {
            if let Some(budget) = self.resource_budget.as_mut() {
                budget.release(NodeResource::OutstandingRequests, count)
                    .expect("each tracked transaction request owns one budget reservation");
            }
        }
    }

    /// Reserve request slots before queueing the corresponding GetData message.
    ///
    /// Callers must complete each returned ID if queueing fails. Existing pairs
    /// are left unchanged, and IDs beyond available capacity are omitted.
    pub fn record_queued(
        &mut self,
        peer_id: u64,
        transaction_ids: &[[u8; 32]],
        now: Instant,
    ) -> Vec<[u8; 32]> {
        let mut recorded = Vec::new();
        for transaction_id in transaction_ids {
            let key = (peer_id, *transaction_id);
            if self.requested_at.contains_key(&key) {
                continue;
            }
            if self.requested_at.len() >= self.capacity {
                break;
            }
            if let Some(budget) = self.resource_budget.as_mut() {
                if budget.reserve(NodeResource::OutstandingRequests, 1).is_err() {
                    break;
                }
            }
            self.requested_at.insert(key, now);
            recorded.push(*transaction_id);
        }
        recorded
    }

    /// Mark a transaction response complete for the peer that supplied it.
    pub fn complete(&mut self, peer_id: u64, transaction_id: &[u8; 32]) -> bool {
        let removed = self.requested_at
            .remove(&(peer_id, *transaction_id))
            .is_some();
        if removed { self.release_slots(1); }
        removed
    }

    /// Complete a transaction request regardless of which peer supplied it.
    ///
    /// Receiving the body from any peer makes outstanding duplicate requests
    /// unnecessary, so all peer entries for this transaction ID are removed.
    pub fn complete_transaction(&mut self, transaction_id: &[u8; 32]) -> usize {
        let before = self.requested_at.len();
        self.requested_at
            .retain(|(_, requested_id), _| requested_id != transaction_id);
        let removed = before - self.requested_at.len();
        self.release_slots(removed);
        removed
    }

    /// Number of additional peer/transaction request pairs that can be tracked.
    pub fn available_capacity(&self) -> usize {
        let local = self.capacity.saturating_sub(self.requested_at.len());
        self.resource_budget.as_ref().map_or(local, |budget|
            local.min(budget.available(NodeResource::OutstandingRequests)))
    }

    /// Return and remove requests whose age is at least the supplied timeout.
    pub fn expire(&mut self, now: Instant, timeout: Duration) -> Vec<ExpiredTransactionRequest> {
        let mut expired_keys: Vec<(u64, [u8; 32])> = self
            .requested_at
            .iter()
            .filter_map(|(key, requested_at)| {
                (now.saturating_duration_since(*requested_at) >= timeout).then_some(*key)
            })
            .collect();
        // HashMap iteration is nondeterministic; stable retry scheduling and
        // reproducible callers benefit from a canonical peer/transaction order.
        expired_keys.sort_unstable();
        for key in &expired_keys {
            self.requested_at.remove(key);
        }
        self.release_slots(expired_keys.len());
        expired_keys
            .into_iter()
            .map(|(peer_id, transaction_id)| ExpiredTransactionRequest {
                peer_id,
                transaction_id,
            })
            .collect()
    }

    /// Remove every outstanding request associated with a disconnected peer.
    pub fn remove_peer(&mut self, peer_id: u64) -> usize {
        let before = self.requested_at.len();
        self.requested_at
            .retain(|(requested_peer, _), _| *requested_peer != peer_id);
        let removed = before - self.requested_at.len();
        self.release_slots(removed);
        removed
    }

    pub fn contains(&self, peer_id: u64, transaction_id: &[u8; 32]) -> bool {
        self.requested_at.contains_key(&(peer_id, *transaction_id))
    }

    /// Whether any peer currently has an outstanding request for this transaction.
    pub fn contains_transaction(&self, transaction_id: &[u8; 32]) -> bool {
        self.requested_at
            .keys()
            .any(|(_, requested_id)| requested_id == transaction_id)
    }

    pub fn len(&self) -> usize {
        self.requested_at.len()
    }

    pub fn is_empty(&self) -> bool {
        self.requested_at.is_empty()
    }
}

impl Drop for PendingTransactionRequests {
    fn drop(&mut self) {
        self.release_slots(self.requested_at.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_requests_per_peer_and_completes_only_matching_source() {
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new(4);
        let txid = [7; 32];
        assert_eq!(tracker.record_queued(1, &[txid], now), vec![txid]);
        assert!(tracker.contains(1, &txid));
        assert!(!tracker.contains(2, &txid));
        assert!(!tracker.complete(2, &txid));
        assert!(tracker.complete(1, &txid));
        assert!(tracker.is_empty());
    }

    #[test]
    fn enforces_capacity_and_does_not_refresh_duplicate_requests() {
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new(2);
        let first = [1; 32];
        let second = [2; 32];
        let third = [3; 32];
        assert_eq!(tracker.record_queued(4, &[first], now), vec![first]);
        assert!(tracker
            .record_queued(4, &[first], now + Duration::from_secs(5))
            .is_empty());
        assert_eq!(
            tracker.record_queued(4, &[second, third], now),
            vec![second]
        );
        assert_eq!(tracker.len(), 2);
    }

    #[test]
    fn expires_requests_at_timeout_and_allows_retry() {
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new(2);
        let txid = [9; 32];
        tracker.record_queued(8, &[txid], now);
        assert!(tracker
            .expire(now + Duration::from_secs(9), Duration::from_secs(10))
            .is_empty());
        assert_eq!(
            tracker.expire(now + Duration::from_secs(10), Duration::from_secs(10)),
            vec![ExpiredTransactionRequest {
                peer_id: 8,
                transaction_id: txid
            }]
        );
        assert_eq!(
            tracker.record_queued(8, &[txid], now + Duration::from_secs(10)),
            vec![txid]
        );
    }

    #[test]
    fn expired_request_can_be_retried_through_an_alternate_peer() {
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new(1);
        let txid = [4; 32];
        tracker.record_queued(8, &[txid], now);

        let expired = tracker.expire(now + Duration::from_secs(10), Duration::from_secs(10));
        assert_eq!(
            expired,
            vec![ExpiredTransactionRequest {
                peer_id: 8,
                transaction_id: txid,
            }]
        );
        assert_eq!(
            tracker.record_queued(9, &[txid], now + Duration::from_secs(10)),
            vec![txid]
        );
        assert!(!tracker.contains(8, &txid));
        assert!(tracker.contains(9, &txid));
    }

    #[test]
    fn expires_multiple_requests_in_deterministic_peer_and_id_order() {
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new(4);
        let low_id = [1; 32];
        let high_id = [9; 32];
        tracker.record_queued(2, &[high_id, low_id], now);
        tracker.record_queued(1, &[high_id, low_id], now);

        assert_eq!(
            tracker.expire(now + Duration::from_secs(1), Duration::from_secs(1)),
            vec![
                ExpiredTransactionRequest {
                    peer_id: 1,
                    transaction_id: low_id,
                },
                ExpiredTransactionRequest {
                    peer_id: 1,
                    transaction_id: high_id,
                },
                ExpiredTransactionRequest {
                    peer_id: 2,
                    transaction_id: low_id,
                },
                ExpiredTransactionRequest {
                    peer_id: 2,
                    transaction_id: high_id,
                },
            ]
        );
    }

    #[test]
    fn contains_transaction_across_all_requesting_peers() {
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new(2);
        let txid = [7; 32];
        tracker.record_queued(1, &[txid], now);
        assert!(tracker.contains_transaction(&txid));
        assert!(!tracker.contains_transaction(&[8; 32]));
        tracker.complete(1, &txid);
        assert!(!tracker.contains_transaction(&txid));
    }

    #[test]
    fn completes_transaction_from_any_peer_and_frees_capacity() {
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new(2);
        let txid = [5; 32];
        tracker.record_queued(1, &[txid], now);
        tracker.record_queued(2, &[txid], now);
        assert_eq!(tracker.complete_transaction(&txid), 2);
        assert!(tracker.is_empty());
        assert_eq!(tracker.available_capacity(), 2);
    }

    #[test]
    fn reports_zero_available_capacity_without_evicting_requests() {
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new(1);
        let txid = [6; 32];
        tracker.record_queued(3, &[txid], now);
        assert_eq!(tracker.available_capacity(), 0);
        assert!(tracker.contains(3, &txid));
    }

    #[test]
    fn removes_all_requests_for_disconnected_peer() {
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new(4);
        tracker.record_queued(1, &[[1; 32], [2; 32]], now);
        tracker.record_queued(2, &[[3; 32]], now);
        assert_eq!(tracker.remove_peer(1), 2);
        assert_eq!(tracker.len(), 1);
        assert!(tracker.contains(2, &[3; 32]));
    }
    #[test]
    fn shared_request_budget_tracks_completion_expiry_disconnect_and_drop() {
        let budget = NodeResourceBudget::new(crate::node_resource_budget::NodeResourceLimits {
            peer_connections: usize::MAX,
            queued_bytes: usize::MAX,
            outstanding_requests: 2,
            validation_units: usize::MAX,
            block_storage_bytes: usize::MAX,
            mining_cpu_millis: usize::MAX,
        });
        let now = Instant::now();
        let mut tracker = PendingTransactionRequests::new_with_resource_budget(8, budget.clone());
        let first = [1; 32];
        let second = [2; 32];
        let third = [3; 32];

        assert_eq!(tracker.record_queued(1, &[first], now), vec![first]);
        assert_eq!(tracker.record_queued(2, &[second], now), vec![second]);
        assert!(tracker.record_queued(3, &[third], now).is_empty());
        assert_eq!(budget.usage().outstanding_requests, 2);

        assert!(tracker.complete(1, &first));
        assert_eq!(budget.usage().outstanding_requests, 1);
        assert_eq!(tracker.record_queued(3, &[third], now), vec![third]);

        assert_eq!(
            tracker.expire(now + Duration::from_secs(5), Duration::from_secs(5)).len(),
            2
        );
        assert_eq!(budget.usage().outstanding_requests, 0);

        tracker.record_queued(4, &[first], now);
        assert_eq!(tracker.remove_peer(4), 1);
        assert_eq!(budget.usage().outstanding_requests, 0);

        tracker.record_queued(5, &[second], now);
        drop(tracker);
        assert_eq!(budget.usage().outstanding_requests, 0);
    }

}
