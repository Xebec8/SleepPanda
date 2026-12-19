//! Bounded tracking for outstanding peer block-body requests.
//!
//! Requests are recorded only after their GetBlocks frame is queued. Partial
//! responses remove only the block IDs actually returned, leaving omitted IDs
//! available for a follow-up request. Timeout and disconnect policy remain
//! owned by the node event loop.

use std::collections::HashMap;
use std::time::{Duration, Instant};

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

#[derive(Debug)]
pub struct PendingBlockRequests {
    capacity: usize,
    requests: HashMap<u64, PendingRequest>,
}

impl PendingBlockRequests {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            requests: HashMap::new(),
        }
    }

    /// Record one request after its message has been accepted by the write queue.
    pub fn record_queued(&mut self, peer_id: u64, block_ids: &[[u8; 32]], now: Instant) -> bool {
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
        true
    }

    pub fn can_record(&self, peer_id: u64) -> bool {
        self.capacity > self.requests.len() && !self.requests.contains_key(&peer_id)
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

        expired
            .into_iter()
            .filter_map(|peer_id| {
                self.requests
                    .remove(&peer_id)
                    .map(|request| ExpiredBlockRequest {
                        peer_id,
                        block_ids: request.block_ids,
                    })
            })
            .collect()
    }

    pub fn remove_peer(&mut self, peer_id: u64) -> bool {
        self.requests.remove(&peer_id).is_some()
    }

    pub fn len(&self) -> usize {
        self.requests.len()
    }

    pub fn is_empty(&self) -> bool {
        self.requests.is_empty()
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
    fn disconnect_clears_peer_request() {
        let mut pending = PendingBlockRequests::new(1);
        assert!(pending.record_queued(3, &[[8; 32]], Instant::now()));
        assert!(pending.remove_peer(3));
        assert!(pending.is_empty());
    }
}
