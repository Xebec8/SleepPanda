//! Bounded outbound frame queue for nonblocking or asynchronous socket adapters.
//!
//! Socket writes may consume only part of a frame. This queue preserves frame
//! order and tracks the exact unsent suffix so adapters can resume safely.

use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerWriteQueueError {
    ZeroCapacity,
    EmptyFrame,
    CapacityExceeded,
    WriteExceedsPending,
}

pub struct PeerWriteQueue {
    max_queued_bytes: usize,
    queued_bytes: usize,
    frames: VecDeque<Vec<u8>>,
    front_offset: usize,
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
        })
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
        self.frames.clear();
        self.front_offset = 0;
        self.queued_bytes = 0;
    }
}

#[cfg(test)]
mod tests {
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
