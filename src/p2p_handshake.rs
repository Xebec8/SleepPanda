//! Peer handshake state machine.
//!
//! The handshake is transport-independent. Call start() once after connecting,
//! send its Version message, then feed decoded peer messages to receive().
//! Application traffic is rejected until both sides have exchanged Version
//! and Verack messages. The network identifier and nonce are handshake data;
//! they are not substitutes for consensus validation or peer authentication.

use crate::p2p_message::{PeerMessage, PeerMessageKind};

/// Version payload is a 16-byte network identifier followed by an eight-byte nonce.
/// This is the profile-bound handshake format; legacy four-byte IDs are rejected.
pub const VERSION_PAYLOAD_BYTES: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerHandshakeConfig {
    pub network_id: [u8; 16],
    pub local_nonce: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandshakeState {
    AwaitingStart,
    AwaitingPeerVersion,
    AwaitingPeerVerack,
    Established,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandshakeError {
    AlreadyStarted,
    NotStarted,
    UnexpectedMessage,
    InvalidVersionPayload,
    WrongNetwork,
    SelfConnection,
    DuplicateVersion,
    DuplicateVerack,
    VerackBeforeVersion,
    TrafficBeforeEstablished,
    HandshakeAlreadyFailed,
}

pub struct PeerHandshake {
    config: PeerHandshakeConfig,
    state: HandshakeState,
    peer_nonce: Option<u64>,
    sent_verack: bool,
    received_verack: bool,
}

impl PeerHandshake {
    pub fn new(config: PeerHandshakeConfig) -> Self {
        Self {
            config,
            state: HandshakeState::AwaitingStart,
            peer_nonce: None,
            sent_verack: false,
            received_verack: false,
        }
    }

    pub fn state(&self) -> HandshakeState {
        self.state
    }

    pub fn peer_nonce(&self) -> Option<u64> {
        self.peer_nonce
    }

    /// Begin the handshake and return the Version message to transmit.
    pub fn start(&mut self) -> Result<PeerMessage, HandshakeError> {
        if self.state != HandshakeState::AwaitingStart {
            return Err(HandshakeError::AlreadyStarted);
        }
        self.state = HandshakeState::AwaitingPeerVersion;
        Ok(PeerMessage {
            kind: PeerMessageKind::Version,
            payload: encode_version_payload(self.config.network_id, self.config.local_nonce),
        })
    }

    /// Process one decoded peer message and return any messages to transmit.
    ///
    /// A successful Verack response is returned only after validating the
    /// peer's network identifier and nonce. The caller must actually send all
    /// returned messages; state tracks that the Verack was emitted, not that
    /// the underlying socket completed a write.
    pub fn receive(&mut self, message: &PeerMessage) -> Result<Vec<PeerMessage>, HandshakeError> {
        match self.state {
            HandshakeState::AwaitingStart => return Err(HandshakeError::NotStarted),
            HandshakeState::Failed => return Err(HandshakeError::HandshakeAlreadyFailed),
            _ => {}
        }

        match message.kind {
            PeerMessageKind::Version => {
                if self.peer_nonce.is_some() {
                    return Err(HandshakeError::DuplicateVersion);
                }
                if message.payload.len() != VERSION_PAYLOAD_BYTES {
                    self.state = HandshakeState::Failed;
                    return Err(HandshakeError::InvalidVersionPayload);
                }
                let network_id: [u8; 16] = message.payload[0..16]
                    .try_into()
                    .expect("validated version payload length");
                let nonce = u64::from_le_bytes(
                    message.payload[16..24]
                        .try_into()
                        .expect("validated version payload length"),
                );
                if network_id != self.config.network_id {
                    self.state = HandshakeState::Failed;
                    return Err(HandshakeError::WrongNetwork);
                }
                if nonce == self.config.local_nonce {
                    self.state = HandshakeState::Failed;
                    return Err(HandshakeError::SelfConnection);
                }
                self.peer_nonce = Some(nonce);
                self.sent_verack = true;
                self.update_state();
                Ok(vec![PeerMessage {
                    kind: PeerMessageKind::Verack,
                    payload: Vec::new(),
                }])
            }
            PeerMessageKind::Verack => {
                if !message.payload.is_empty() {
                    self.state = HandshakeState::Failed;
                    return Err(HandshakeError::UnexpectedMessage);
                }
                if self.peer_nonce.is_none() {
                    self.state = HandshakeState::Failed;
                    return Err(HandshakeError::VerackBeforeVersion);
                }
                if self.received_verack {
                    return Err(HandshakeError::DuplicateVerack);
                }
                self.received_verack = true;
                self.update_state();
                Ok(Vec::new())
            }
            _ => {
                if self.state != HandshakeState::Established {
                    return Err(HandshakeError::TrafficBeforeEstablished);
                }
                if matches!(
                    message.kind,
                    PeerMessageKind::Version | PeerMessageKind::Verack
                ) {
                    return Err(HandshakeError::UnexpectedMessage);
                }
                Ok(Vec::new())
            }
        }
    }

    fn update_state(&mut self) {
        self.state = if self.peer_nonce.is_some() && self.sent_verack && self.received_verack {
            HandshakeState::Established
        } else if self.peer_nonce.is_some() {
            HandshakeState::AwaitingPeerVerack
        } else {
            HandshakeState::AwaitingPeerVersion
        };
    }
}

pub fn encode_version_payload(network_id: [u8; 16], nonce: u64) -> Vec<u8> {
    let mut payload = Vec::with_capacity(VERSION_PAYLOAD_BYTES);
    payload.extend_from_slice(&network_id);
    payload.extend_from_slice(&nonce.to_le_bytes());
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(nonce: u64) -> PeerHandshakeConfig {
        PeerHandshakeConfig {
            network_id: *b"SleepPandaNetID!",
            local_nonce: nonce,
        }
    }

    fn version(nonce: u64) -> PeerMessage {
        PeerMessage {
            kind: PeerMessageKind::Version,
            payload: encode_version_payload(*b"SleepPandaNetID!", nonce),
        }
    }

    #[test]
    fn handshake_requires_version_and_verack_before_application_traffic() {
        let mut peer = PeerHandshake::new(config(10));
        assert_eq!(peer.state(), HandshakeState::AwaitingStart);
        assert_eq!(
            peer.receive(&PeerMessage {
                kind: PeerMessageKind::Ping,
                payload: vec![]
            }),
            Err(HandshakeError::NotStarted)
        );

        let outbound = peer.start().unwrap();
        assert_eq!(outbound.kind, PeerMessageKind::Version);
        assert_eq!(peer.state(), HandshakeState::AwaitingPeerVersion);

        let reply = peer.receive(&version(20)).unwrap();
        assert_eq!(reply.len(), 1);
        assert_eq!(reply[0].kind, PeerMessageKind::Verack);
        assert_eq!(peer.peer_nonce(), Some(20));
        assert_eq!(peer.state(), HandshakeState::AwaitingPeerVerack);

        assert_eq!(
            peer.receive(&PeerMessage {
                kind: PeerMessageKind::Ping,
                payload: vec![]
            }),
            Err(HandshakeError::TrafficBeforeEstablished)
        );
        peer.receive(&PeerMessage {
            kind: PeerMessageKind::Verack,
            payload: vec![],
        })
        .unwrap();
        assert_eq!(peer.state(), HandshakeState::Established);
        assert_eq!(
            peer.receive(&PeerMessage {
                kind: PeerMessageKind::Ping,
                payload: vec![]
            }),
            Ok(Vec::new())
        );
    }

    #[test]
    fn rejects_wrong_network_self_connection_and_malformed_version() {
        let mut wrong_network = PeerHandshake::new(config(1));
        wrong_network.start().unwrap();
        let mut bad = version(2);
        bad.payload[0] ^= 0xff;
        assert_eq!(
            wrong_network.receive(&bad),
            Err(HandshakeError::WrongNetwork)
        );
        assert_eq!(wrong_network.state(), HandshakeState::Failed);

        let mut self_peer = PeerHandshake::new(config(7));
        self_peer.start().unwrap();
        assert_eq!(
            self_peer.receive(&version(7)),
            Err(HandshakeError::SelfConnection)
        );

        let mut malformed = PeerHandshake::new(config(8));
        malformed.start().unwrap();
        assert_eq!(
            malformed.receive(&PeerMessage {
                kind: PeerMessageKind::Version,
                payload: vec![1]
            }),
            Err(HandshakeError::InvalidVersionPayload)
        );
    }

    #[test]
    fn rejects_verack_before_version_and_duplicate_handshake_messages() {
        let mut early = PeerHandshake::new(config(1));
        early.start().unwrap();
        assert_eq!(
            early.receive(&PeerMessage {
                kind: PeerMessageKind::Verack,
                payload: vec![]
            }),
            Err(HandshakeError::VerackBeforeVersion)
        );

        let mut duplicate = PeerHandshake::new(config(2));
        duplicate.start().unwrap();
        duplicate.receive(&version(3)).unwrap();
        assert_eq!(
            duplicate.receive(&version(4)),
            Err(HandshakeError::DuplicateVersion)
        );
        duplicate
            .receive(&PeerMessage {
                kind: PeerMessageKind::Verack,
                payload: vec![],
            })
            .unwrap();
        assert_eq!(
            duplicate.receive(&PeerMessage {
                kind: PeerMessageKind::Verack,
                payload: vec![]
            }),
            Err(HandshakeError::DuplicateVerack)
        );
    }

    #[test]
    fn rejects_nonempty_verack_payload() {
        let mut peer = PeerHandshake::new(config(1));
        peer.start().unwrap();
        peer.receive(&version(2)).unwrap();
        assert_eq!(
            peer.receive(&PeerMessage {
                kind: PeerMessageKind::Verack,
                payload: vec![1]
            }),
            Err(HandshakeError::UnexpectedMessage)
        );
    }
}
