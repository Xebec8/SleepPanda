//! Socket-independent peer session orchestration.
//!
//! Combines bounded stream framing, versioned message envelopes, and the
//! handshake state machine. A socket adapter only needs to write returned
//! outbound frames and pass received bytes to feed().

use crate::p2p_handshake::{HandshakeError, HandshakeState, PeerHandshake, PeerHandshakeConfig};
use crate::p2p_message::{
    PeerMessage, PeerMessageError, PeerMessageKind, PeerMessageLimits, MESSAGE_HEADER_BYTES,
};
use crate::p2p_transport::{FrameError, FrameLimits, FrameStreamDecoder, FRAME_PREFIX_BYTES};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerInboundRateLimit {
    pub messages_per_second: u64,
    pub message_burst: u64,
    pub bytes_per_second: u64,
    pub byte_burst: u64,
}

impl PeerInboundRateLimit {
    pub fn validate(self) -> Result<Self, PeerSessionError> {
        if self.messages_per_second == 0 || self.message_burst == 0
            || self.bytes_per_second == 0 || self.byte_burst == 0 {
            return Err(PeerSessionError::InvalidInboundRateLimit);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerSessionConfig {
    pub frame_limits: FrameLimits,
    pub message_limits: PeerMessageLimits,
    /// Optional profile-bound ceiling for canonical Transaction message payloads.
    pub max_transaction_payload_bytes: Option<usize>,
    /// Explicit operator policy; absent means rate limiting is disabled.
    pub inbound_rate_limit: Option<PeerInboundRateLimit>,
}

impl PeerSessionConfig {
    /// Tighten the opaque message envelope to the admitted profile's
    /// maximum block size. The existing frame ceiling is left unchanged, so
    /// stricter operator transport limits remain in force.
    pub fn apply_approved_profile_resource_limits(
        &mut self,
        profile: crate::network_profile_limits::ProfileResourceLimits,
    ) {
        self.message_limits.max_payload_bytes = self
            .message_limits
            .max_payload_bytes
            .min(usize::try_from(profile.max_block_bytes).unwrap_or(usize::MAX));
        self.max_transaction_payload_bytes = Some(
            self.max_transaction_payload_bytes
                .unwrap_or(usize::MAX)
                .min(usize::try_from(profile.max_transaction_bytes).unwrap_or(usize::MAX)),
        );
    }

    pub fn new(
        frame_limits: FrameLimits,
        message_limits: PeerMessageLimits,
    ) -> Result<Self, PeerSessionError> {
        let envelope_limit = message_limits
            .max_payload_bytes
            .checked_add(MESSAGE_HEADER_BYTES)
            .ok_or(PeerSessionError::IncompatibleLimits)?;
        if frame_limits.max_frame_bytes < envelope_limit
            || frame_limits.max_frame_bytes == 0
            || message_limits.max_payload_bytes == 0
        {
            return Err(PeerSessionError::IncompatibleLimits);
        }
        Ok(Self {
            frame_limits,
            message_limits,
            max_transaction_payload_bytes: None,
            inbound_rate_limit: None,
        })
    }
}

impl Default for PeerSessionConfig {
    fn default() -> Self {
        Self {
            frame_limits: FrameLimits::default(),
            message_limits: PeerMessageLimits::default(),
            max_transaction_payload_bytes: None,
            inbound_rate_limit: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerSessionError {
    IncompatibleLimits,
    InvalidInboundRateLimit,
    InboundRateLimitExceeded,
    Frame(FrameError),
    Message(PeerMessageError),
    Handshake(HandshakeError),
    HandshakeNotComplete,
    SessionFailed,
    UnexpectedHandshakeMessage,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PeerSessionOutput {
    /// Application messages received after the handshake is established.
    pub application_messages: Vec<PeerMessage>,
    /// Complete framed messages that the socket adapter must transmit.
    pub outbound_frames: Vec<Vec<u8>>,
}

pub struct PeerSession {
    config: PeerSessionConfig,
    decoder: FrameStreamDecoder,
    handshake: PeerHandshake,
    failed: bool,
    inbound_rate_limiter: Option<PeerInboundRateLimiter>,
}

struct PeerInboundRateLimiter {
    policy: PeerInboundRateLimit,
    message_tokens: u128,
    byte_tokens: u128,
    last_refill: Instant,
}

impl PeerInboundRateLimiter {
    const SCALE: u128 = 1_000_000_000;

    fn new(policy: PeerInboundRateLimit) -> Self {
        Self {
            message_tokens: u128::from(policy.message_burst) * Self::SCALE,
            byte_tokens: u128::from(policy.byte_burst) * Self::SCALE,
            policy,
            last_refill: Instant::now(),
        }
    }

    fn admit(&mut self, now: Instant, frame_bytes: usize) -> bool {
        let elapsed = now.saturating_duration_since(self.last_refill).as_nanos();
        self.last_refill = now;
        let message_cap = u128::from(self.policy.message_burst) * Self::SCALE;
        let byte_cap = u128::from(self.policy.byte_burst) * Self::SCALE;
        self.message_tokens = self.message_tokens.saturating_add(
            u128::from(self.policy.messages_per_second).saturating_mul(elapsed)
        ).min(message_cap);
        self.byte_tokens = self.byte_tokens.saturating_add(
            u128::from(self.policy.bytes_per_second).saturating_mul(elapsed)
        ).min(byte_cap);

        let message_cost = Self::SCALE;
        let byte_cost = (frame_bytes as u128).saturating_mul(Self::SCALE);
        if self.message_tokens < message_cost || self.byte_tokens < byte_cost {
            return false;
        }
        self.message_tokens -= message_cost;
        self.byte_tokens -= byte_cost;
        true
    }
}

impl PeerSession {
    pub fn new(
        config: PeerSessionConfig,
        handshake_config: PeerHandshakeConfig,
    ) -> Result<Self, PeerSessionError> {
        let decoder =
            FrameStreamDecoder::new(config.frame_limits).map_err(PeerSessionError::Frame)?;
        let inbound_rate_limiter = config.inbound_rate_limit
            .map(|limit| limit.validate().map(PeerInboundRateLimiter::new))
            .transpose()?;
        Ok(Self {
            config,
            decoder,
            handshake: PeerHandshake::new(handshake_config),
            failed: false,
            inbound_rate_limiter,
        })
    }

    pub fn state(&self) -> HandshakeState {
        if self.failed {
            HandshakeState::Failed
        } else {
            self.handshake.state()
        }
    }

    pub fn peer_nonce(&self) -> Option<u64> {
        self.handshake.peer_nonce()
    }

    /// Start the handshake and return the framed Version message to write.
    pub fn start(&mut self) -> Result<Vec<u8>, PeerSessionError> {
        self.ensure_live()?;
        let message = match self.handshake.start() {
            Ok(message) => message,
            Err(error) => return self.fail(PeerSessionError::Handshake(error)),
        };
        self.encode_frame(&message)
    }

    /// Feed arbitrary bytes read from the peer stream.
    ///
    /// Complete handshake messages are consumed internally. Any handshake
    /// replies are returned as framed bytes; application messages are exposed
    /// separately and only after the handshake reaches Established. Any
    /// framing, envelope, or handshake error permanently fails this session.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<PeerSessionOutput, PeerSessionError> {
        self.ensure_live()?;
        let frames = match self.decoder.feed(bytes) {
            Ok(frames) => frames,
            Err(error) => return self.fail(PeerSessionError::Frame(error)),
        };

        let mut output = PeerSessionOutput::default();
        for frame in frames {
            if self.inbound_rate_limiter.as_mut().is_some_and(|limiter| {
                !limiter.admit(Instant::now(), frame.len().saturating_add(FRAME_PREFIX_BYTES))
            }) {
                return self.fail(PeerSessionError::InboundRateLimitExceeded);
            }
            let message = match self.config.message_limits.decode(&frame) {
                Ok(message) => message,
                Err(error) => return self.fail(PeerSessionError::Message(error)),
            };
            if message.kind == PeerMessageKind::Transaction
                && self.config.max_transaction_payload_bytes.is_some_and(|limit| message.payload.len() > limit)
            {
                return self.fail(PeerSessionError::Message(PeerMessageError::TransactionPayloadTooLarge));
            }

            match message.kind {
                PeerMessageKind::Version | PeerMessageKind::Verack => {
                    let responses = match self.handshake.receive(&message) {
                        Ok(responses) => responses,
                        Err(error) => return self.fail(PeerSessionError::Handshake(error)),
                    };
                    for response in responses {
                        match self.encode_frame(&response) {
                            Ok(frame) => output.outbound_frames.push(frame),
                            Err(error) => return self.fail(error),
                        }
                    }
                }
                _ => {
                    if self.handshake.state() != HandshakeState::Established {
                        return self.fail(PeerSessionError::Handshake(
                            HandshakeError::TrafficBeforeEstablished,
                        ));
                    }
                    if let Err(error) = self.handshake.receive(&message) {
                        return self.fail(PeerSessionError::Handshake(error));
                    }
                    output.application_messages.push(message);
                }
            }
        }
        Ok(output)
    }

    /// Encode an application message for transmission after handshake.
    /// Version and Verack are managed exclusively by this session.
    pub fn send(&mut self, message: &PeerMessage) -> Result<Vec<u8>, PeerSessionError> {
        self.ensure_live()?;
        if self.handshake.state() != HandshakeState::Established {
            return Err(PeerSessionError::HandshakeNotComplete);
        }
        if matches!(
            message.kind,
            PeerMessageKind::Version | PeerMessageKind::Verack
        ) {
            return Err(PeerSessionError::UnexpectedHandshakeMessage);
        }
        self.encode_frame(message)
    }

    fn encode_frame(&self, message: &PeerMessage) -> Result<Vec<u8>, PeerSessionError> {
        if message.kind == PeerMessageKind::Transaction
            && self.config.max_transaction_payload_bytes.is_some_and(|limit| message.payload.len() > limit)
        {
            return Err(PeerSessionError::Message(PeerMessageError::TransactionPayloadTooLarge));
        }
        let envelope = self
            .config
            .message_limits
            .encode(message)
            .map_err(PeerSessionError::Message)?;
        self.config
            .frame_limits
            .encode(&envelope)
            .map_err(PeerSessionError::Frame)
    }

    fn ensure_live(&self) -> Result<(), PeerSessionError> {
        if self.failed {
            Err(PeerSessionError::SessionFailed)
        } else {
            Ok(())
        }
    }

    fn fail<T>(&mut self, error: PeerSessionError) -> Result<T, PeerSessionError> {
        self.failed = true;
        self.decoder.reset();
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p_handshake::HandshakeState;

    fn config() -> PeerSessionConfig {
        PeerSessionConfig::new(
            FrameLimits::new(128).unwrap(),
            PeerMessageLimits::new(1, 125).unwrap(),
        )
        .unwrap()
    }

    fn handshake(nonce: u64) -> PeerHandshakeConfig {
        PeerHandshakeConfig {
            network_id: *b"SleepPandaNetID!",
            local_nonce: nonce,
        }
    }

    fn message(kind: PeerMessageKind, payload: &[u8]) -> PeerMessage {
        PeerMessage {
            kind,
            payload: payload.to_vec(),
        }
    }

    #[test]
    fn sessions_exchange_handshake_and_then_application_messages() {
        let mut left = PeerSession::new(config(), handshake(10)).unwrap();
        let mut right = PeerSession::new(config(), handshake(20)).unwrap();

        let left_version = left.start().unwrap();
        let right_version = right.start().unwrap();
        let right_reply = right.feed(&left_version).unwrap();
        let left_reply = left.feed(&right_version).unwrap();
        assert_eq!(right_reply.outbound_frames.len(), 1);
        assert_eq!(left_reply.outbound_frames.len(), 1);

        let left_done = left.feed(&right_reply.outbound_frames[0]).unwrap();
        let right_done = right.feed(&left_reply.outbound_frames[0]).unwrap();
        assert!(left_done.application_messages.is_empty());
        assert!(right_done.application_messages.is_empty());
        assert_eq!(left.state(), HandshakeState::Established);
        assert_eq!(right.state(), HandshakeState::Established);

        let ping = left
            .send(&message(PeerMessageKind::Ping, b"hello"))
            .unwrap();
        let received = right.feed(&ping).unwrap();
        assert_eq!(
            received.application_messages,
            vec![message(PeerMessageKind::Ping, b"hello")]
        );
    }

    #[test]
    fn fragmented_and_concatenated_stream_reads_are_supported() {
        let mut sender = PeerSession::new(config(), handshake(1)).unwrap();
        let mut receiver = PeerSession::new(config(), handshake(2)).unwrap();
        let sender_version = sender.start().unwrap();
        let receiver_version = receiver.start().unwrap();
        let sender_reply = sender.feed(&receiver_version).unwrap();
        let receiver_reply = receiver.feed(&sender_version).unwrap();
        sender.feed(&receiver_reply.outbound_frames[0]).unwrap();
        receiver.feed(&sender_reply.outbound_frames[0]).unwrap();

        let first = sender.send(&message(PeerMessageKind::Ping, b"a")).unwrap();
        let second = sender.send(&message(PeerMessageKind::Pong, b"b")).unwrap();
        let mut combined = first;
        combined.extend_from_slice(&second);

        let partial = receiver.feed(&combined[..5]).unwrap();
        assert!(partial.application_messages.is_empty());
        let complete = receiver.feed(&combined[5..]).unwrap();
        assert_eq!(complete.application_messages.len(), 2);
        assert_eq!(complete.application_messages[0].kind, PeerMessageKind::Ping);
        assert_eq!(complete.application_messages[1].kind, PeerMessageKind::Pong);
    }

    #[test]
    fn application_send_is_blocked_before_handshake() {
        let mut peer = PeerSession::new(config(), handshake(1)).unwrap();
        assert_eq!(
            peer.send(&message(PeerMessageKind::Ping, b"")),
            Err(PeerSessionError::HandshakeNotComplete)
        );
    }

    #[test]
    fn protocol_error_fails_session_closed() {
        let mut peer = PeerSession::new(config(), handshake(1)).unwrap();
        peer.start().unwrap();
        let mut sender = PeerSession::new(config(), handshake(2)).unwrap();
        let _ = sender.start().unwrap();
        let invalid = sender
            .send(&message(PeerMessageKind::Ping, b""))
            .unwrap_err();
        assert_eq!(invalid, PeerSessionError::HandshakeNotComplete);

        // A syntactically valid application envelope before Version/Verack is
        // a protocol violation and permanently closes the session.
        let envelope = config()
            .message_limits
            .encode(&message(PeerMessageKind::Ping, b""))
            .unwrap();
        let frame = config().frame_limits.encode(&envelope).unwrap();
        assert_eq!(
            peer.feed(&frame),
            Err(PeerSessionError::Handshake(
                HandshakeError::TrafficBeforeEstablished
            ))
        );
        assert_eq!(peer.state(), HandshakeState::Failed);
        assert_eq!(peer.feed(&[]), Err(PeerSessionError::SessionFailed));
    }

    #[test]
    fn approved_profile_tightens_message_payload_without_raising_frame_cap() {
        let mut session = PeerSessionConfig::new(
            FrameLimits::new(2048).unwrap(),
            PeerMessageLimits::new(1, 1800).unwrap(),
        ).unwrap();
        let profile = crate::network_profile_limits::ProfileResourceLimits {
            max_block_bytes: 1024,
            max_transaction_bytes: 512,
            max_transactions_per_block: 8,
            max_inputs_per_transaction: 4,
            max_outputs_per_transaction: 4,
            max_coinbase_transaction_bytes: 256,
            max_locking_script_bytes: 128,
            max_unlocking_data_bytes: 128,
        };
        session.apply_approved_profile_resource_limits(profile);
        assert_eq!(session.message_limits.max_payload_bytes, 1024);
        assert_eq!(session.max_transaction_payload_bytes, Some(512));
        assert_eq!(session.frame_limits.max_frame_bytes, 2048);
    }

    #[test]
    fn inbound_rate_limiter_enforces_message_and_encoded_byte_bursts() {
        use std::time::Duration;

        let start = Instant::now();
        let policy = PeerInboundRateLimit {
            messages_per_second: 2,
            message_burst: 2,
            bytes_per_second: 20,
            byte_burst: 12,
        };
        let mut limiter = PeerInboundRateLimiter::new(policy);
        assert!(limiter.admit(start, 6));
        assert!(limiter.admit(start, 6));
        assert!(!limiter.admit(start, 1));

        // Refill is monotonic and independently constrained by both buckets.
        let later = start + Duration::from_secs(1);
        assert!(limiter.admit(later, 10));
        assert!(!limiter.admit(later, 3));
    }

    #[test]
    fn session_fails_closed_when_peer_exceeds_configured_message_burst() {
        let mut limited_config = config();
        limited_config.inbound_rate_limit = Some(PeerInboundRateLimit {
            messages_per_second: 1,
            message_burst: 3,
            bytes_per_second: 4096,
            byte_burst: 4096,
        });
        let mut receiver = PeerSession::new(limited_config, handshake(2)).unwrap();
        let mut sender = PeerSession::new(config(), handshake(1)).unwrap();
        let receiver_version = receiver.start().unwrap();
        let sender_version = sender.start().unwrap();
        let receiver_reply = receiver.feed(&sender_version).unwrap();
        let sender_reply = sender.feed(&receiver_version).unwrap();
        receiver.feed(&sender_reply.outbound_frames[0]).unwrap();
        sender.feed(&receiver_reply.outbound_frames[0]).unwrap();

        let ping = sender.send(&message(PeerMessageKind::Ping, b"")).unwrap();
        assert_eq!(receiver.feed(&ping).unwrap().application_messages.len(), 1);
        assert_eq!(
            receiver.feed(&ping),
            Err(PeerSessionError::InboundRateLimitExceeded)
        );
        assert_eq!(receiver.state(), HandshakeState::Failed);
    }

    #[test]
    fn zero_inbound_rate_limits_are_rejected() {
        assert_eq!(
            PeerInboundRateLimit {
                messages_per_second: 0,
                message_burst: 1,
                bytes_per_second: 1,
                byte_burst: 1,
            }.validate(),
            Err(PeerSessionError::InvalidInboundRateLimit)
        );
    }

    #[test]
    fn incompatible_frame_and_message_limits_are_rejected() {
        assert_eq!(
            PeerSessionConfig::new(
                FrameLimits::new(8).unwrap(),
                PeerMessageLimits::new(1, 8).unwrap(),
            ),
            Err(PeerSessionError::IncompatibleLimits)
        );
    }
}
