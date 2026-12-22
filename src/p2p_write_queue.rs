//! Bounded outbound frame queue for nonblocking or asynchronous socket adapters.
//!
//! Socket writes may consume only part of a frame. This queue preserves frame
//! order and tracks the exact unsent suffix so adapters can resume safely.

use crate::node_resource_budget::{NodeResource, NodeResourceBudget, NodeResourceBudgetError};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerWriteQueueError {
    ZeroCapacity,
    EmptyFrame,
    CapacityExceeded,
    WriteExceedsPending,
    ResourceBudget(NodeResourceBudgetError),
}

pub struct PeerWriteQueue {
    max_queued_bytes: usize,
    queued_bytes: usize,
    frames: VecDeque<Vec<u8>>,
    front_offset: usize,
    resource_budget: Option<NodeResourceBudget>,
}

impl PeerWriteQueue {
    pub fn new(max_queued_bytes: usize) -> Result<Self, PeerWriteQueueError> {
        if max_queued_bytes == 0 {
            return Err(PeerWriteQueueError::ZeroCapacity);
        }
        Ok(Self {
            max_queued_bytes,
            queued_bytes: 0,
            frames: VecDeque::new(),
            front_offset: 0,
            resource_budget: None,
        })
    }

    /// Attach the process-wide ledger before the queue is started.
    /// Existing queued bytes cannot be retroactively reserved safely.
    pub fn attach_resource_budget(
        &mut self,
        budget: NodeResourceBudget,
    ) -> Result<(), PeerWriteQueueError> {
        if self.queued_bytes != 0 || self.resource_budget.is_some() {
            return Err(PeerWriteQueueError::CapacityExceeded);
        }
        self.resource_budget = Some(budget);
        Ok(())
    }

    /// Atomically enqueue a batch of complete frames in their given order.
    ///
    /// No frame is added if the entire batch would exceed the byte budget.
    pub fn enqueue_batch<I>(&mut self, frames: I) -> Result<(), PeerWriteQueueError>
    where
        I: IntoIterator<Item = Vec<u8>>,
    {
        let mut batch = Vec::new();
        let mut additional = 0usize;
        for frame in frames {
            if frame.is_empty() {
                return Err(PeerWriteQueueError::EmptyFrame);
            }
            additional = additional
                .checked_add(frame.len())
                .ok_or(PeerWriteQueueError::CapacityExceeded)?;
            let new_total = self
                .queued_bytes
                .checked_add(additional)
                .ok_or(PeerWriteQueueError::CapacityExceeded)?;
            if new_total > self.max_queued_bytes {
                return Err(PeerWriteQueueError::CapacityExceeded);
            }
            batch.push(frame);
        }
        let new_total = self.queued_bytes + additional;
        if let Some(budget) = self.resource_budget.as_mut() {
            budget
                .reserve(NodeResource::QueuedBytes, additional)
                .map_err(PeerWriteQueueError::ResourceBudget)?;
        }

        for frame in batch {
            self.frames.push_back(frame);
        }
        self.queued_bytes = new_total;
        Ok(())
    }

    /// Return the next contiguous unsent bytes, capped by max_bytes.
    /// The returned slice remains valid until the queue is mutated.
    pub fn pending_chunk(&self, max_bytes: usize) -> Option<&[u8]> {
        if max_bytes == 0 {
            return None;
        }
        let frame = self.frames.front()?;
        let remaining = &frame[self.front_offset..];
        Some(&remaining[..remaining.len().min(max_bytes)])
    }

    /// Record the number of bytes accepted by the socket write operation.
    /// A zero-byte write makes no progress; the adapter should wait for the
    /// socket to become writable rather than treating it as a completed frame.
    pub fn advance_written(&mut self, written: usize) -> Result<(), PeerWriteQueueError> {
        if written > self.queued_bytes {
            return Err(PeerWriteQueueError::WriteExceedsPending);
        }
        if written == 0 {
            return Ok(());
        }

        if let Some(budget) = self.resource_budget.as_mut() {
            budget
                .release(NodeResource::QueuedBytes, written)
                .map_err(PeerWriteQueueError::ResourceBudget)?;
        }
        let mut remaining = written;
        while remaining > 0 {
            let front = self
                .frames
                .front()
                .expect("queued byte count implies a pending frame");
            let frame_remaining = front.len() - self.front_offset;
            if remaining < frame_remaining {
                self.front_offset += remaining;
                remaining = 0;
            } else {
                remaining -= frame_remaining;
                self.frames.pop_front();
                self.front_offset = 0;
            }
        }
        self.queued_bytes -= written;
        Ok(())
    }

    pub fn queued_bytes(&self) -> usize {
        self.queued_bytes
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn remaining_capacity(&self) -> usize {
        self.max_queued_bytes - self.queued_bytes
    }

    /// Drop all queued output when a connection is being closed.
    pub fn clear(&mut self) {
        if self.queued_bytes > 0 {
            if let Some(budget) = self.resource_budget.as_mut() {
                budget
                    .release(NodeResource::QueuedBytes, self.queued_bytes)
                    .expect("queued-byte reservation must match queue contents");
            }
        }
        self.frames.clear();
        self.front_offset = 0;
        self.queued_bytes = 0;
    }
}

impl Drop for PeerWriteQueue {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shared_budget_tracks_enqueue_partial_write_clear_and_drop() {
        use crate::node_resource_budget::{NodeResourceLimits, NodeResourceUsage};
        let budget = NodeResourceBudget::new(NodeResourceLimits {
            peer_connections: usize::MAX,
            queued_bytes: 6,
            outstanding_requests: usize::MAX,
            validation_units: usize::MAX,
            block_storage_bytes: usize::MAX,
            mining_cpu_millis: usize::MAX,
        });
        let mut first = PeerWriteQueue::new(8).unwrap();
        first.attach_resource_budget(budget.clone()).unwrap();
        first.enqueue_batch(vec![b"abcd".to_vec()]).unwrap();
        assert_eq!(budget.usage().queued_bytes, 4);

        let mut second = PeerWriteQueue::new(8).unwrap();
        second.attach_resource_budget(budget.clone()).unwrap();
        assert_eq!(
            second.enqueue_batch(vec![b"xyz".to_vec()]),
            Err(PeerWriteQueueError::ResourceBudget(
                NodeResourceBudgetError::LimitExceeded {
                    resource: NodeResource::QueuedBytes,
                    requested: 3,
                    used: 4,
                    limit: 6,
                }
            ))
        );
        assert_eq!(second.queued_bytes(), 0);

        first.advance_written(2).unwrap();
        assert_eq!(budget.usage().queued_bytes, 2);
        second.enqueue_batch(vec![b"wxyz".to_vec()]).unwrap();
        assert_eq!(budget.usage().queued_bytes, 6);
        second.clear();
        assert_eq!(budget.usage().queued_bytes, 2);
        drop(first);
        assert_eq!(
            budget.usage(),
            NodeResourceUsage {
                peer_connections: 0,
                queued_bytes: 0,
                outstanding_requests: 0,
                validation_units: 0,
                block_storage_bytes: 0,
                mining_cpu_millis: 0,
            }
        );
    }

    use super::*;

    #[test]
    fn handles_partial_writes_without_reordering_bytes() {
        let mut queue = PeerWriteQueue::new(32).unwrap();
        queue
            .enqueue_batch(vec![b"first".to_vec(), b"second".to_vec()])
            .unwrap();

        assert_eq!(queue.pending_chunk(3), Some(&b"fir"[..]));
        queue.advance_written(2).unwrap();
        assert_eq!(queue.pending_chunk(32), Some(&b"rst"[..]));
        queue.advance_written(3).unwrap();
        assert_eq!(queue.pending_chunk(32), Some(&b"second"[..]));
        queue.advance_written(6).unwrap();

        assert!(queue.is_empty());
        assert_eq!(queue.queued_bytes(), 0);
    }

    #[test]
    fn batch_enqueue_is_atomic_when_capacity_is_exceeded() {
        let mut queue = PeerWriteQueue::new(5).unwrap();
        queue.enqueue_batch(vec![b"abc".to_vec()]).unwrap();

        assert_eq!(
            queue.enqueue_batch(vec![b"de".to_vec(), b"f".to_vec()]),
            Err(PeerWriteQueueError::CapacityExceeded)
        );
        assert_eq!(queue.queued_bytes(), 3);
        assert_eq!(queue.pending_chunk(8), Some(&b"abc"[..]));
    }

    #[test]
    fn validates_capacity_empty_frames_and_write_accounting() {
        assert_eq!(
            PeerWriteQueue::new(0).err(),
            Some(PeerWriteQueueError::ZeroCapacity)
        );

        let mut queue = PeerWriteQueue::new(8).unwrap();
        assert_eq!(
            queue.enqueue_batch(vec![Vec::new()]),
            Err(PeerWriteQueueError::EmptyFrame)
        );
        queue.enqueue_batch(vec![b"data".to_vec()]).unwrap();
        assert_eq!(
            queue.advance_written(5),
            Err(PeerWriteQueueError::WriteExceedsPending)
        );
        assert_eq!(queue.queued_bytes(), 4);
        queue.advance_written(0).unwrap();
        assert_eq!(queue.queued_bytes(), 4);
    }

    #[test]
    fn clear_discards_partial_and_queued_frames() {
        let mut queue = PeerWriteQueue::new(16).unwrap();
        queue
            .enqueue_batch(vec![b"one".to_vec(), b"two".to_vec()])
            .unwrap();
        queue.advance_written(1).unwrap();
        queue.clear();

        assert!(queue.is_empty());
        assert_eq!(queue.queued_bytes(), 0);
        assert_eq!(queue.remaining_capacity(), 16);
        assert_eq!(queue.pending_chunk(16), None);
    }
}
