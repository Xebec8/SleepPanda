//! Bounded tracking for outstanding peer block-body requests.
//!
//! Requests are recorded only after their GetBlocks frame is queued. Partial
//! responses remove only the block IDs actually returned, leaving omitted IDs
//! available for a follow-up request. Timeout and disconnect policy remain
//! owned by the node event loop.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::node_resource_budget::{NodeResource, NodeResourceBudget};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpiredBlockRequest {
    pub peer_id: u64,
    pub block_ids: Vec<[u8; 32]>,
}

#[derive(Clone, Debug)]
struct PendingRequest {
    block_ids: Vec<[u8; 32]>,
    requested_at: Instant,
}

/// Temporary process-wide request-capacity reservation. Dropping an
/// uncommitted reservation returns its budget unit.
pub struct PendingBlockRequestReservation {
    budget: Option<NodeResourceBudget>,
}

impl Drop for PendingBlockRequestReservation {
    fn drop(&mut self) {
        if let Some(mut budget) = self.budget.take() {
            budget
                .release(NodeResource::OutstandingRequests, 1)
                .expect("uncommitted block request reservation must be held");
        }
    }
}

#[derive(Debug)]
pub struct PendingBlockRequests {
    capacity: usize,
    requests: HashMap<u64, PendingRequest>,
    resource_budget: Option<NodeResourceBudget>,
}

impl PendingBlockRequests {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            requests: HashMap::new(),
            resource_budget: None,
        }
    }

    /// Construct a tracker that also reserves one process-wide outstanding-
    /// request unit for each active peer request.
    pub fn new_with_resource_budget(capacity: usize, budget: NodeResourceBudget) -> Self {
        Self {
            capacity,
            requests: HashMap::new(),
            resource_budget: Some(budget),
        }
    }

    fn release_request_slot(&mut self) {
        if let Some(budget) = self.resource_budget.as_mut() {
            budget.release(NodeResource::OutstandingRequests, 1)
                .expect("each tracked block request owns one budget reservation");
        }
    }

    /// Reserve request capacity before queueing the corresponding network message.
    /// If queueing fails, dropping the returned token releases the shared budget.
    pub fn reserve_request(&mut self, peer_id: u64) -> Option<PendingBlockRequestReservation> {
        if !self.can_record(peer_id) {
            return None;
        }
        let budget = self.resource_budget.clone();
        if let Some(shared) = budget.as_ref() {
            let mut shared = shared.clone();
            if shared.reserve(NodeResource::OutstandingRequests, 1).is_err() {
                return None;
            }
        }
        Some(PendingBlockRequestReservation { budget })
    }

    /// Commit a prior reservation after the message has been accepted by the write queue.
    pub fn record_queued_reserved(
        &mut self,
        peer_id: u64,
        block_ids: &[[u8; 32]],
        now: Instant,
        mut reservation: PendingBlockRequestReservation,
    ) -> bool {
        if block_ids.is_empty()
            || self.capacity == 0
            || self.requests.len() >= self.capacity
            || self.requests.contains_key(&peer_id)
        {
            return false;
        }

        let mut unique = Vec::with_capacity(block_ids.len());
        for id in block_ids {
            if unique.contains(id) {
                return false;
            }
            unique.push(*id);
        }

        self.requests.insert(
            peer_id,
            PendingRequest {
                block_ids: unique,
                requested_at: now,
            },
        );
        // Ownership of the budget unit transfers to the tracked request.
        reservation.budget.take();
        true
    }

    /// Record one request after its message has been accepted by the write queue.
    pub fn record_queued(&mut self, peer_id: u64, block_ids: &[[u8; 32]], now: Instant) -> bool {
        let Some(reservation) = self.reserve_request(peer_id) else {
            return false;
        };
        self.record_queued_reserved(peer_id, block_ids, now, reservation)
    }

    pub fn can_record(&self, peer_id: u64) -> bool {
        self.capacity > self.requests.len()
            && !self.requests.contains_key(&peer_id)
            && self.resource_budget.as_ref().map_or(true, |budget|
                budget.available(NodeResource::OutstandingRequests) > 0)
    }

    pub fn get(&self, peer_id: u64) -> Option<&[[u8; 32]]> {
        self.requests
            .get(&peer_id)
            .map(|request| request.block_ids.as_slice())
    }

    /// Remove only IDs present in a validated response; return IDs still missing.
    pub fn complete_blocks(&mut self, peer_id: u64, received: &[[u8; 32]]) -> Vec<[u8; 32]> {
        let Some(request) = self.requests.get_mut(&peer_id) else {
            return Vec::new();
        };
        request.block_ids.retain(|id| !received.contains(id));
        if request.block_ids.is_empty() {
            self.requests.remove(&peer_id);
            self.release_request_slot();
            return Vec::new();
        }
        request.block_ids.clone()
    }

    pub fn expire(&mut self, now: Instant, timeout: Duration) -> Vec<ExpiredBlockRequest> {
        let expired: Vec<u64> = self
            .requests
            .iter()
            .filter_map(|(peer, request)| {
                (now.saturating_duration_since(request.requested_at) >= timeout).then_some(*peer)
            })
            .collect();

        let mut result = Vec::with_capacity(expired.len());
        for peer_id in expired {
            if let Some(request) = self.requests.remove(&peer_id) {
                self.release_request_slot();
                result.push(ExpiredBlockRequest {
                    peer_id,
                    block_ids: request.block_ids,
                });
            }
        }
        result
    }

    pub fn remove_peer(&mut self, peer_id: u64) -> bool {
        let removed = self.requests.remove(&peer_id).is_some();
        if removed {
            self.release_request_slot();
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.requests.len()
    }

    pub fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }
}

impl Drop for PendingBlockRequests {
    fn drop(&mut self) {
        if let Some(budget) = self.resource_budget.as_mut() {
            let outstanding = self.requests.len();
            if outstanding > 0 {
                budget.release(NodeResource::OutstandingRequests, outstanding)
                    .expect("tracked block requests must match budget reservations");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_response_retains_missing_ids_and_then_completes() {
        let now = Instant::now();
        let mut pending = PendingBlockRequests::new(2);
        let ids = [[1; 32], [2; 32], [3; 32]];
        assert!(pending.record_queued(7, &ids, now));
        assert_eq!(
            pending.complete_blocks(7, &[[2; 32]]),
            vec![[1; 32], [3; 32]]
        );
        assert_eq!(
            pending.complete_blocks(7, &[[1; 32], [3; 32]]),
            Vec::<[u8; 32]>::new()
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn bounds_requests_and_expires_for_retry() {
        let now = Instant::now();
        let mut pending = PendingBlockRequests::new(1);
        assert!(pending.record_queued(1, &[[4; 32]], now));
        assert!(!pending.record_queued(2, &[[5; 32]], now));
        assert_eq!(
            pending
                .expire(now + Duration::from_secs(5), Duration::from_secs(5))
                .len(),
            1
        );
        assert!(pending.record_queued(2, &[[5; 32]], now));
    }

    #[test]
    fn shared_request_budget_tracks_completion_expiry_disconnect_and_drop() {
        use crate::node_resource_budget::{NodeResourceBudget, NodeResourceLimits};
        let budget = NodeResourceBudget::new(NodeResourceLimits {
            peer_connections: usize::MAX,
            queued_bytes: usize::MAX,
            outstanding_requests: 2,
            validation_units: usize::MAX,
            block_storage_bytes: usize::MAX,
            mining_cpu_millis: usize::MAX,
        });
        let now = Instant::now();
        let mut pending = PendingBlockRequests::new_with_resource_budget(4, budget.clone());
        assert!(pending.can_record(1));
        assert!(pending.record_queued(1, &[[1; 32]], now));
        assert_eq!(budget.usage().outstanding_requests, 1);
        assert!(pending.record_queued(2, &[[2; 32]], now));
        assert!(!pending.can_record(3));
        assert_eq!(budget.usage().outstanding_requests, 2);

        assert!(pending.complete_blocks(1, &[[1; 32]]).is_empty());
        assert_eq!(budget.usage().outstanding_requests, 1);
        assert!(pending.record_queued(3, &[[3; 32]], now));
        assert_eq!(
            pending.expire(now + Duration::from_secs(10), Duration::from_secs(10)).len(),
            2
        );
        assert_eq!(budget.usage().outstanding_requests, 0);

        assert!(pending.record_queued(4, &[[4; 32]], now));
        assert!(pending.remove_peer(4));
        assert_eq!(budget.usage().outstanding_requests, 0);
        assert!(pending.record_queued(5, &[[5; 32]], now));
        drop(pending);
        assert_eq!(budget.usage().outstanding_requests, 0);
    }

    #[test]
    fn disconnect_clears_peer_request() {
        let mut pending = PendingBlockRequests::new(1);
        assert!(pending.record_queued(3, &[[8; 32]], Instant::now()));
        assert!(pending.remove_peer(3));
        assert!(pending.is_empty());
    }
}
