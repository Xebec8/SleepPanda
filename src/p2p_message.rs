//! Versioned peer-to-peer message envelopes.
//!
//! This layer identifies messages and bounds their opaque payloads. Individual
//! payload codecs and all consensus validation belong to higher layers.

/// Current wire protocol version.
pub const PEER_PROTOCOL_VERSION: u16 = 1;
/// Fixed envelope header: little-endian version followed by one message ID.
pub const MESSAGE_HEADER_BYTES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PeerMessageKind {
    Version = 1,
    Verack = 2,
    GetHeaders = 3,
    Headers = 4,
    GetBlocks = 5,
    Blocks = 6,
    Ping = 7,
    Pong = 8,
}

impl TryFrom<u8> for PeerMessageKind {
    type Error = PeerMessageError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Version),
            2 => Ok(Self::Verack),
            3 => Ok(Self::GetHeaders),
            4 => Ok(Self::Headers),
            5 => Ok(Self::GetBlocks),
            6 => Ok(Self::Blocks),
            7 => Ok(Self::Ping),
            8 => Ok(Self::Pong),
            _ => Err(PeerMessageError::UnknownMessageKind),
        }
    }
}

/// An envelope with an opaque, message-specific payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerMessage {
    pub kind: PeerMessageKind,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerMessageError {
    InvalidHeader,
    UnsupportedVersion,
    UnknownMessageKind,
    PayloadTooLarge,
    ZeroPayloadLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerMessageLimits {
    pub protocol_version: u16,
    pub max_payload_bytes: usize,
}

impl Default for PeerMessageLimits {
    fn default() -> Self {
        Self {
            protocol_version: PEER_PROTOCOL_VERSION,
            max_payload_bytes: crate::p2p_transport::DEFAULT_MAX_FRAME_BYTES
                - MESSAGE_HEADER_BYTES,
        }
    }
}

impl PeerMessageLimits {
    pub fn new(
        protocol_version: u16,
        max_payload_bytes: usize,
    ) -> Result<Self, PeerMessageError> {
        if max_payload_bytes == 0 {
            return Err(PeerMessageError::ZeroPayloadLimit);
        }
        Ok(Self { protocol_version, max_payload_bytes })
    }

    /// Encode a message envelope. Framing is added by p2p_transport.
    pub fn encode(&self, message: &PeerMessage) -> Result<Vec<u8>, PeerMessageError> {
        if self.max_payload_bytes == 0 {
            return Err(PeerMessageError::ZeroPayloadLimit);
        }
        if message.payload.len() > self.max_payload_bytes {
            return Err(PeerMessageError::PayloadTooLarge);
        }

        let mut bytes = Vec::with_capacity(MESSAGE_HEADER_BYTES + message.payload.len());
        bytes.extend_from_slice(&self.protocol_version.to_le_bytes());
        bytes.push(message.kind as u8);
        bytes.extend_from_slice(&message.payload);
        Ok(bytes)
    }

    /// Decode exactly one envelope payload (the outer frame is already removed).
    pub fn decode(&self, bytes: &[u8]) -> Result<PeerMessage, PeerMessageError> {
        if self.max_payload_bytes == 0 {
            return Err(PeerMessageError::ZeroPayloadLimit);
        }
        if bytes.len() < MESSAGE_HEADER_BYTES {
            return Err(PeerMessageError::InvalidHeader);
        }

        let version = u16::from_le_bytes([bytes[0], bytes[1]]);
        if version != self.protocol_version {
            return Err(PeerMessageError::UnsupportedVersion);
        }

        let payload = &bytes[MESSAGE_HEADER_BYTES..];
        if payload.len() > self.max_payload_bytes {
            return Err(PeerMessageError::PayloadTooLarge);
        }

        Ok(PeerMessage {
            kind: PeerMessageKind::try_from(bytes[2])?,
            payload: payload.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_envelope_round_trips_each_field() {
        let limits = PeerMessageLimits::new(1, 32).unwrap();
        let message = PeerMessage {
            kind: PeerMessageKind::GetHeaders,
            payload: vec![1, 2, 3, 4],
        };
        let encoded = limits.encode(&message).unwrap();
        assert_eq!(&encoded[..3], &[1, 0, PeerMessageKind::GetHeaders as u8]);
        assert_eq!(limits.decode(&encoded), Ok(message));
    }

    #[test]
    fn rejects_short_headers_and_unknown_message_ids() {
        let limits = PeerMessageLimits::default();
        assert_eq!(limits.decode(&[1, 0]), Err(PeerMessageError::InvalidHeader));
        assert_eq!(
            limits.decode(&[1, 0, 255]),
            Err(PeerMessageError::UnknownMessageKind)
        );
    }

    #[test]
    fn rejects_unsupported_versions_and_oversized_payloads() {
        let limits = PeerMessageLimits::new(1, 2).unwrap();
        assert_eq!(
            limits.decode(&[2, 0, PeerMessageKind::Ping as u8]),
            Err(PeerMessageError::UnsupportedVersion)
        );
        let message = PeerMessage {
            kind: PeerMessageKind::Ping,
            payload: vec![1, 2, 3],
        };
        assert_eq!(limits.encode(&message), Err(PeerMessageError::PayloadTooLarge));
        assert_eq!(
            limits.decode(&[1, 0, PeerMessageKind::Ping as u8, 1, 2, 3]),
            Err(PeerMessageError::PayloadTooLarge)
        );
    }

    #[test]
    fn rejects_zero_payload_limit() {
        assert_eq!(
            PeerMessageLimits::new(1, 0),
            Err(PeerMessageError::ZeroPayloadLimit)
        );
    }
}
