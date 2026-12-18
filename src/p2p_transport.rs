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
        Self { max_frame_bytes: DEFAULT_MAX_FRAME_BYTES }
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
        let length = u32::try_from(payload.len()).map_err(|_| FrameError::LengthNotRepresentable)?;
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

        let length = u32::from_be_bytes([
            input[0], input[1], input[2], input[3],
        ]) as usize;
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
            Ok(FrameDecode::Complete { payload: b"hello", consumed: first.len() })
        );
        assert_eq!(
            limits.decode_prefix(&stream[first.len()..]),
            Ok(FrameDecode::Complete { payload: b"world", consumed: second.len() })
        );
    }

    #[test]
    fn partial_prefix_and_payload_are_incomplete() {
        let limits = FrameLimits::new(16).unwrap();
        let frame = limits.encode(b"payload").unwrap();
        assert_eq!(limits.decode_prefix(&frame[..2]), Ok(FrameDecode::Incomplete));
        assert_eq!(limits.decode_prefix(&frame[..6]), Ok(FrameDecode::Incomplete));
        assert_eq!(
            limits.decode_prefix(&frame),
            Ok(FrameDecode::Complete { payload: b"payload", consumed: frame.len() })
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
}
