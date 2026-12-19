//! Bounded length-prefixed framing for the peer-to-peer transport layer.
//!
//! This module is deliberately independent of sockets and async runtimes. A
//! transport reads bytes from a stream and uses `decode_prefix` to extract
//! complete frames while retaining any incomplete suffix for the next read.
//! The four-byte big-endian length prefix is transport framing, not a consensus
//! serialization format.

/// Default maximum payload accepted in one peer frame (4 MiB).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// Number of bytes in the fixed frame-length prefix.
pub const FRAME_PREFIX_BYTES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameLimits {
    pub max_frame_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    ZeroFrameLimit,
    EmptyFrame,
    FrameTooLarge,
    LengthNotRepresentable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameDecode<'a> {
    /// More bytes are needed; the caller should retain the input unchanged.
    Incomplete,
    /// One complete payload and the number of input bytes it consumed.
    Complete { payload: &'a [u8], consumed: usize },
}

impl Default for FrameLimits {
    fn default() -> Self {
        Self {
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        }
    }
}

impl FrameLimits {
    pub fn new(max_frame_bytes: usize) -> Result<Self, FrameError> {
        if max_frame_bytes == 0 {
            return Err(FrameError::ZeroFrameLimit);
        }
        Ok(Self { max_frame_bytes })
    }

    /// Encode one non-empty payload with a four-byte big-endian length prefix.
    pub fn encode(&self, payload: &[u8]) -> Result<Vec<u8>, FrameError> {
        if self.max_frame_bytes == 0 {
            return Err(FrameError::ZeroFrameLimit);
        }
        if payload.is_empty() {
            return Err(FrameError::EmptyFrame);
        }
        if payload.len() > self.max_frame_bytes {
            return Err(FrameError::FrameTooLarge);
        }
        let length =
            u32::try_from(payload.len()).map_err(|_| FrameError::LengthNotRepresentable)?;
        let mut frame = Vec::with_capacity(FRAME_PREFIX_BYTES + payload.len());
        frame.extend_from_slice(&length.to_be_bytes());
        frame.extend_from_slice(payload);
        Ok(frame)
    }

    /// Decode at most one frame from the start of a byte stream.
    ///
    /// Returns Incomplete for a partial prefix or payload. A declared length
    /// is checked against the configured bound before waiting for or slicing
    /// the payload, preventing oversized peer declarations from driving
    /// unbounded buffering.
    pub fn decode_prefix<'a>(&self, input: &'a [u8]) -> Result<FrameDecode<'a>, FrameError> {
        if self.max_frame_bytes == 0 {
            return Err(FrameError::ZeroFrameLimit);
        }
        if input.len() < FRAME_PREFIX_BYTES {
            return Ok(FrameDecode::Incomplete);
        }

        let length = u32::from_be_bytes([input[0], input[1], input[2], input[3]]) as usize;
        if length == 0 {
            return Err(FrameError::EmptyFrame);
        }
        if length > self.max_frame_bytes {
            return Err(FrameError::FrameTooLarge);
        }

        let frame_end = FRAME_PREFIX_BYTES + length;
        if input.len() < frame_end {
            return Ok(FrameDecode::Incomplete);
        }
        Ok(FrameDecode::Complete {
            payload: &input[FRAME_PREFIX_BYTES..frame_end],
            consumed: frame_end,
        })
    }
}

/// Incremental decoder for arbitrary stream read boundaries.
///
/// The decoder retains at most one incomplete frame. A single call may
/// consume any number of concatenated frames without buffering the entire
/// input chunk, so callers can pass ordinary socket read buffers directly.
pub struct FrameStreamDecoder {
    limits: FrameLimits,
    buffer: Vec<u8>,
}

impl FrameStreamDecoder {
    pub fn new(limits: FrameLimits) -> Result<Self, FrameError> {
        if limits.max_frame_bytes == 0 {
            return Err(FrameError::ZeroFrameLimit);
        }
        Ok(Self {
            limits,
            buffer: Vec::new(),
        })
    }

    /// Feed bytes from the stream and return every complete payload in order.
    /// On a framing error the caller should close the peer connection.
    pub fn feed(&mut self, input: &[u8]) -> Result<Vec<Vec<u8>>, FrameError> {
        if self.limits.max_frame_bytes == 0 {
            return Err(FrameError::ZeroFrameLimit);
        }

        let mut frames = Vec::new();
        let mut offset = 0;

        while offset < input.len() {
            let target_len = if self.buffer.len() < FRAME_PREFIX_BYTES {
                FRAME_PREFIX_BYTES
            } else {
                let declared = u32::from_be_bytes([
                    self.buffer[0],
                    self.buffer[1],
                    self.buffer[2],
                    self.buffer[3],
                ]) as usize;
                if declared == 0 {
                    return Err(FrameError::EmptyFrame);
                }
                if declared > self.limits.max_frame_bytes {
                    return Err(FrameError::FrameTooLarge);
                }
                FRAME_PREFIX_BYTES + declared
            };

            let needed = target_len - self.buffer.len();
            let take = needed.min(input.len() - offset);
            self.buffer.extend_from_slice(&input[offset..offset + take]);
            offset += take;

            if self.buffer.len() < target_len {
                break;
            }

            if target_len == FRAME_PREFIX_BYTES {
                continue;
            }

            frames.push(self.buffer[FRAME_PREFIX_BYTES..target_len].to_vec());
            self.buffer.clear();
        }

        // A full prefix can arrive at the very end of a feed call. Validate
        // its declared size immediately rather than waiting for payload bytes.
        if self.buffer.len() == FRAME_PREFIX_BYTES {
            let declared = u32::from_be_bytes([
                self.buffer[0],
                self.buffer[1],
                self.buffer[2],
                self.buffer[3],
            ]) as usize;
            if declared == 0 {
                return Err(FrameError::EmptyFrame);
            }
            if declared > self.limits.max_frame_bytes {
                return Err(FrameError::FrameTooLarge);
            }
        }

        Ok(frames)
    }

    /// Number of bytes retained from an incomplete frame.
    pub fn buffered_len(&self) -> usize {
        self.buffer.len()
    }

    /// Discard a partial frame, for example when resetting a connection.
    pub fn reset(&mut self) {
        self.buffer.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_payload_and_leaves_following_frame_unconsumed() {
        let limits = FrameLimits::new(16).unwrap();
        let first = limits.encode(b"hello").unwrap();
        let second = limits.encode(b"world").unwrap();
        let mut stream = first.clone();
        stream.extend_from_slice(&second);

        assert_eq!(
            limits.decode_prefix(&stream),
            Ok(FrameDecode::Complete {
                payload: b"hello",
                consumed: first.len()
            })
        );
        assert_eq!(
            limits.decode_prefix(&stream[first.len()..]),
            Ok(FrameDecode::Complete {
                payload: b"world",
                consumed: second.len()
            })
        );
    }

    #[test]
    fn partial_prefix_and_payload_are_incomplete() {
        let limits = FrameLimits::new(16).unwrap();
        let frame = limits.encode(b"payload").unwrap();
        assert_eq!(
            limits.decode_prefix(&frame[..2]),
            Ok(FrameDecode::Incomplete)
        );
        assert_eq!(
            limits.decode_prefix(&frame[..6]),
            Ok(FrameDecode::Incomplete)
        );
        assert_eq!(
            limits.decode_prefix(&frame),
            Ok(FrameDecode::Complete {
                payload: b"payload",
                consumed: frame.len()
            })
        );
    }

    #[test]
    fn rejects_empty_oversized_and_zero_limit_frames() {
        assert_eq!(FrameLimits::new(0), Err(FrameError::ZeroFrameLimit));
        let limits = FrameLimits::new(3).unwrap();
        assert_eq!(limits.encode(b""), Err(FrameError::EmptyFrame));
        assert_eq!(limits.encode(b"four"), Err(FrameError::FrameTooLarge));
        assert_eq!(
            limits.decode_prefix(&[0, 0, 0, 0]),
            Err(FrameError::EmptyFrame)
        );
        assert_eq!(
            limits.decode_prefix(&[0, 0, 0, 4]),
            Err(FrameError::FrameTooLarge)
        );
    }
    #[test]
    fn stream_decoder_handles_fragmented_prefix_and_payload() {
        let limits = FrameLimits::new(16).unwrap();
        let frame = limits.encode(b"stream-data").unwrap();
        let mut decoder = FrameStreamDecoder::new(limits).unwrap();

        assert_eq!(decoder.feed(&frame[..2]).unwrap(), Vec::<Vec<u8>>::new());
        assert_eq!(decoder.buffered_len(), 2);
        assert_eq!(decoder.feed(&frame[2..7]).unwrap(), Vec::<Vec<u8>>::new());
        assert_eq!(decoder.buffered_len(), 7);
        assert_eq!(
            decoder.feed(&frame[7..]).unwrap(),
            vec![b"stream-data".to_vec()]
        );
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn stream_decoder_extracts_many_frames_from_one_chunk() {
        let limits = FrameLimits::new(16).unwrap();
        let mut stream = limits.encode(b"one").unwrap();
        stream.extend_from_slice(&limits.encode(b"two").unwrap());
        stream.extend_from_slice(&limits.encode(b"three").unwrap());
        let mut decoder = FrameStreamDecoder::new(limits).unwrap();

        assert_eq!(
            decoder.feed(&stream).unwrap(),
            vec![b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]
        );
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn stream_decoder_rejects_oversized_length_as_soon_as_prefix_arrives() {
        let limits = FrameLimits::new(8).unwrap();
        let mut decoder = FrameStreamDecoder::new(limits).unwrap();
        assert_eq!(decoder.feed(&[0, 0, 0, 9]), Err(FrameError::FrameTooLarge));
    }

    #[test]
    fn stream_decoder_retains_only_incomplete_suffix_after_complete_frames() {
        let limits = FrameLimits::new(16).unwrap();
        let first = limits.encode(b"done").unwrap();
        let second = limits.encode(b"pending").unwrap();
        let mut decoder = FrameStreamDecoder::new(limits).unwrap();
        let mut chunk = first;
        chunk.extend_from_slice(&second[..6]);

        assert_eq!(decoder.feed(&chunk).unwrap(), vec![b"done".to_vec()]);
        assert_eq!(decoder.buffered_len(), 6);
        assert_eq!(
            decoder.feed(&second[6..]).unwrap(),
            vec![b"pending".to_vec()]
        );
        assert_eq!(decoder.buffered_len(), 0);
    }
}
