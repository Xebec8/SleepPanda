//! Socket-adapter-facing peer connection lifecycle.
//!
//! Combines a protocol session with bounded ordered output. The networking
//! runtime remains responsible for accepting sockets, reads, writes, and
//! readiness notifications; this type owns protocol and queue state.

use crate::p2p_handshake::{HandshakeState, PeerHandshakeConfig};
use crate::p2p_message::PeerMessage;
use crate::p2p_session::{PeerSession, PeerSessionConfig, PeerSessionError};
use crate::p2p_write_queue::{PeerWriteQueue, PeerWriteQueueError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerConnectionState {
    Handshaking,
    Established,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerConnectionError {
    Session(PeerSessionError),
    WriteQueue(PeerWriteQueueError),
    NotStarted,
    AlreadyStarted,
    NotEstablished,
    Closed,
}

pub struct PeerConnection {
    session: PeerSession,
    writes: PeerWriteQueue,
    started: bool,
    closed: bool,
}

impl PeerConnection {
    pub fn new(
        session_config: PeerSessionConfig,
        handshake_config: PeerHandshakeConfig,
        max_queued_bytes: usize,
    ) -> Result<Self, PeerConnectionError> {
        let session = PeerSession::new(session_config, handshake_config)
            .map_err(PeerConnectionError::Session)?;
        let writes =
            PeerWriteQueue::new(max_queued_bytes).map_err(PeerConnectionError::WriteQueue)?;
        Ok(Self {
            session,
            writes,
            started: false,
            closed: false,
        })
    }

    /// Attach a shared process budget before protocol startup so every
    /// handshake and application frame is reserved before queue allocation.
    pub fn attach_resource_budget(
        &mut self,
        budget: crate::node_resource_budget::NodeResourceBudget,
    ) -> Result<(), PeerConnectionError> {
        self.writes.attach_resource_budget(budget)
            .map_err(PeerConnectionError::WriteQueue)
    }

    pub fn state(&self) -> PeerConnectionState {
        if self.closed || self.session.state() == HandshakeState::Failed {
            PeerConnectionState::Closed
        } else if self.session.state() == HandshakeState::Established {
            PeerConnectionState::Established
        } else {
            PeerConnectionState::Handshaking
        }
    }

    pub fn peer_nonce(&self) -> Option<u64> {
        self.session.peer_nonce()
    }

    /// Start the protocol and queue the initial Version frame.
    pub fn start(&mut self) -> Result<(), PeerConnectionError> {
        self.ensure_open()?;
        if self.started {
            return Err(PeerConnectionError::AlreadyStarted);
        }
        let frame = match self.session.start() {
            Ok(frame) => frame,
            Err(error) => return self.fail(PeerConnectionError::Session(error)),
        };
        if let Err(error) = self.writes.enqueue_batch(vec![frame]) {
            return self.fail(PeerConnectionError::WriteQueue(error));
        }
        self.started = true;
        Ok(())
    }

    /// Process received stream bytes and queue any handshake responses.
    /// Application messages are returned to the caller for dispatch.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Vec<PeerMessage>, PeerConnectionError> {
        self.ensure_started()?;
        let output = match self.session.feed(bytes) {
            Ok(output) => output,
            Err(error) => return self.fail(PeerConnectionError::Session(error)),
        };
        if let Err(error) = self.writes.enqueue_batch(output.outbound_frames) {
            return self.fail(PeerConnectionError::WriteQueue(error));
        }
        Ok(output.application_messages)
    }

    /// Queue one application message for transmission.
    ///
    /// Capacity exhaustion is backpressure, not a protocol failure: the caller
    /// may drain pending writes and retry this message.
    pub fn send(&mut self, message: &PeerMessage) -> Result<(), PeerConnectionError> {
        self.ensure_started()?;
        if self.state() != PeerConnectionState::Established {
            return Err(PeerConnectionError::NotEstablished);
        }
        let frame = match self.session.send(message) {
            Ok(frame) => frame,
            Err(error) => return self.fail(PeerConnectionError::Session(error)),
        };
        self.writes
            .enqueue_batch(vec![frame])
            .map_err(PeerConnectionError::WriteQueue)
    }

    /// Borrow the next contiguous bytes to pass to a nonblocking socket write.
    pub fn pending_write(&self, max_bytes: usize) -> Option<&[u8]> {
        if self.closed {
            None
        } else {
            self.writes.pending_chunk(max_bytes)
        }
    }

    /// Account for bytes successfully accepted by the socket.
    pub fn record_written(&mut self, written: usize) -> Result<(), PeerConnectionError> {
        self.ensure_open()?;
        if let Err(error) = self.writes.advance_written(written) {
            return self.fail(PeerConnectionError::WriteQueue(error));
        }
        Ok(())
    }

    /// Close the logical connection and discard unsent output.
    pub fn close(&mut self) {
        self.closed = true;
        self.writes.clear();
    }

    pub fn queued_bytes(&self) -> usize {
        self.writes.queued_bytes()
    }

    pub fn remaining_write_capacity(&self) -> usize {
        self.writes.remaining_capacity()
    }

    fn ensure_open(&self) -> Result<(), PeerConnectionError> {
        if self.closed || self.session.state() == HandshakeState::Failed {
            Err(PeerConnectionError::Closed)
        } else {
            Ok(())
        }
    }

    fn ensure_started(&self) -> Result<(), PeerConnectionError> {
        self.ensure_open()?;
        if !self.started {
            Err(PeerConnectionError::NotStarted)
        } else {
            Ok(())
        }
    }

    fn fail<T>(&mut self, error: PeerConnectionError) -> Result<T, PeerConnectionError> {
        self.closed = true;
        self.writes.clear();
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p_handshake::PeerHandshakeConfig;
    use crate::p2p_message::{PeerMessageKind, PeerMessageLimits};
    use crate::p2p_session::PeerSessionConfig;
    use crate::p2p_transport::FrameLimits;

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

    fn establish_pair() -> (PeerConnection, PeerConnection) {
        let mut left = PeerConnection::new(config(), handshake(11), 1024).unwrap();
        let mut right = PeerConnection::new(config(), handshake(22), 1024).unwrap();
        left.start().unwrap();
        right.start().unwrap();

        let left_version = left.pending_write(1024).unwrap().to_vec();
        let right_version = right.pending_write(1024).unwrap().to_vec();
        left.record_written(left_version.len()).unwrap();
        right.record_written(right_version.len()).unwrap();

        left.receive(&right_version).unwrap();
        right.receive(&left_version).unwrap();

        let left_verack = left.pending_write(1024).unwrap().to_vec();
        let right_verack = right.pending_write(1024).unwrap().to_vec();
        left.record_written(left_verack.len()).unwrap();
        right.record_written(right_verack.len()).unwrap();
        left.receive(&right_verack).unwrap();
        right.receive(&left_verack).unwrap();
        (left, right)
    }

    #[test]
    fn connection_queues_handshake_and_dispatches_application_messages() {
        let (mut left, mut right) = establish_pair();
        assert_eq!(left.state(), PeerConnectionState::Established);
        assert_eq!(right.state(), PeerConnectionState::Established);

        left.send(&PeerMessage {
            kind: PeerMessageKind::Ping,
            payload: b"hi".to_vec(),
        })
        .unwrap();
        let frame = left.pending_write(1024).unwrap().to_vec();
        left.record_written(frame.len()).unwrap();
        let received = right.receive(&frame).unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].kind, PeerMessageKind::Ping);
        assert_eq!(received[0].payload, b"hi");
    }

    #[test]
    fn partial_writes_preserve_frame_order() {
        let (mut left, _) = establish_pair();
        left.send(&PeerMessage {
            kind: PeerMessageKind::Ping,
            payload: vec![1],
        })
        .unwrap();
        left.send(&PeerMessage {
            kind: PeerMessageKind::Pong,
            payload: vec![2],
        })
        .unwrap();

        let first_chunk = left.pending_write(2).unwrap().to_vec();
        left.record_written(first_chunk.len()).unwrap();
        assert!(!left.pending_write(1024).unwrap().is_empty());
    }

    #[test]
    fn outbound_backpressure_is_retryable_without_closing_peer() {
        let mut peer = PeerConnection::new(config(), handshake(31), 31).unwrap();
        peer.start().unwrap();
        let version = peer.pending_write(128).unwrap().to_vec();
        peer.record_written(version.len()).unwrap();

        let mut remote = PeerConnection::new(config(), handshake(32), 128).unwrap();
        remote.start().unwrap();
        let remote_version = remote.pending_write(128).unwrap().to_vec();
        remote.record_written(remote_version.len()).unwrap();
        peer.receive(&remote_version).unwrap();
        let verack = peer.pending_write(128).unwrap().to_vec();
        peer.record_written(verack.len()).unwrap();
        remote.receive(&version).unwrap();
        let remote_verack = remote.pending_write(128).unwrap().to_vec();
        remote.record_written(remote_verack.len()).unwrap();
        peer.receive(&remote_verack).unwrap();
        remote.receive(&verack).unwrap();

        let ping = PeerMessage {
            kind: PeerMessageKind::Ping,
            payload: vec![1; 10],
        };
        peer.send(&ping).unwrap();
        assert_eq!(
            peer.send(&ping),
            Err(PeerConnectionError::WriteQueue(
                PeerWriteQueueError::CapacityExceeded
            ))
        );
        assert_eq!(peer.state(), PeerConnectionState::Established);
        let queued = peer.pending_write(128).unwrap().len();
        peer.record_written(queued).unwrap();
        peer.send(&ping).unwrap();
    }

    #[test]
    fn bounded_handshake_queue_failure_closes_connection() {
        let mut peer = PeerConnection::new(config(), handshake(1), 1).unwrap();
        assert_eq!(
            peer.start(),
            Err(PeerConnectionError::WriteQueue(
                PeerWriteQueueError::CapacityExceeded
            ))
        );
        assert_eq!(peer.state(), PeerConnectionState::Closed);
        assert_eq!(peer.pending_write(8), None);
    }

    #[test]
    fn rejects_receive_before_start_and_clears_on_close() {
        let mut peer = PeerConnection::new(config(), handshake(1), 1024).unwrap();
        assert_eq!(peer.receive(&[]), Err(PeerConnectionError::NotStarted));
        peer.start().unwrap();
        peer.close();
        assert_eq!(peer.state(), PeerConnectionState::Closed);
        assert_eq!(peer.pending_write(16), None);
        assert_eq!(peer.record_written(1), Err(PeerConnectionError::Closed));
    }
}


/// Profile-bound constructor for peer protocol state. The network identity is
/// admitted once from the complete approved profile and cannot be selected by
/// individual inbound/outbound connection call sites.
pub struct ProfilePeerConnectionFactory {
    network_id: [u8; crate::signing::NETWORK_ID_LENGTH],
    session_config: PeerSessionConfig,
    max_queued_bytes: usize,
    resource_limits: crate::network_profile_limits::ProfileResourceLimits,
    difficulty: crate::network_profile_limits::ProfileDifficultyParams,
    timestamps: crate::network_profile_limits::ProfileTimestampParams,
}

#[derive(Debug)]
pub enum ProfilePeerConnectionFactoryError {
    Profile(crate::network_profile_limits::ApprovedProfileResourceLimitError),
    Connection(PeerConnectionError),
}

impl ProfilePeerConnectionFactory {
    /// Admit the profile before constructing any peer connections. Draft or
    /// fingerprint-invalid profiles are rejected by the shared admission path.
    pub fn from_approved_profile_json(
        profile_json: &[u8],
        session_config: PeerSessionConfig,
        max_queued_bytes: usize,
    ) -> Result<Self, ProfilePeerConnectionFactoryError> {
        let profile =
            crate::network_profile_limits::approved_profile_runtime_config_from_json(profile_json)
                .map_err(ProfilePeerConnectionFactoryError::Profile)?;
        let mut session_config = session_config;
        session_config.apply_approved_profile_resource_limits(profile.resource_limits);
        Ok(Self {
            network_id: profile.network_id,
            resource_limits: profile.resource_limits,
            difficulty: profile.difficulty,
            timestamps: profile.timestamps,
            session_config,
            max_queued_bytes,
        })
    }

    /// Create an inbound or outbound peer with the same admitted network ID.
    /// Direction is a transport concern; both sides must use identical
    /// handshake identity and framing policy.
    pub fn create(
        &self,
        local_nonce: u64,
    ) -> Result<PeerConnection, ProfilePeerConnectionFactoryError> {
        PeerConnection::new(
            self.session_config,
            PeerHandshakeConfig {
                network_id: self.network_id,
                local_nonce,
            },
            self.max_queued_bytes,
        )
        .map_err(ProfilePeerConnectionFactoryError::Connection)
    }

    pub fn network_id(&self) -> [u8; crate::signing::NETWORK_ID_LENGTH] {
        self.network_id
    }

    /// Resource ceilings admitted from the same approved profile as the peer identity.
    pub fn resource_limits(&self) -> crate::network_profile_limits::ProfileResourceLimits {
        self.resource_limits
    }

    /// Difficulty schedule admitted from the same approved profile as the peer identity.
    pub fn difficulty_params(&self) -> &crate::network_profile_limits::ProfileDifficultyParams {
        &self.difficulty
    }

    /// Timestamp policy admitted from the same approved profile as the peer identity.
    pub fn timestamp_params(&self) -> crate::network_profile_limits::ProfileTimestampParams {
        self.timestamps
    }
}
