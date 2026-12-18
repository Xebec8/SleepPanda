//! Bounded, socket-independent management of active peer connections.
//!
//! The manager owns logical peer connections and admission bookkeeping. A
//! socket/event loop remains responsible for driving reads, writes, and calling
//! `validate_peer_nonce` after handshake progress. Nonces only detect
//! self-connections/duplicates; they are not authenticated peer identities.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use crate::p2p_peer::{PeerConnection, PeerConnectionState};

pub type PeerId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerDirection {
    Inbound,
    Outbound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerManagerError {
    CapacityReached,
    IdentifierExhausted,
    UnknownPeer,
    DuplicateNonce,
    SelfConnection,
}

struct ManagedPeer {
    connection: PeerConnection,
    direction: PeerDirection,
    address: SocketAddr,
}

pub struct PeerManager {
    local_nonce: u64,
    max_peers: usize,
    next_id: PeerId,
    peers: BTreeMap<PeerId, ManagedPeer>,
}

impl PeerManager {
    pub fn new(local_nonce: u64, max_peers: usize) -> Result<Self, PeerManagerError> {
        if max_peers == 0 {
            return Err(PeerManagerError::CapacityReached);
        }
        Ok(Self {
            local_nonce,
            max_peers,
            next_id: 1,
            peers: BTreeMap::new(),
        })
    }

    /// Admit a newly constructed connection if capacity permits.
    pub fn add_peer(
        &mut self,
        connection: PeerConnection,
        direction: PeerDirection,
        address: SocketAddr,
    ) -> Result<PeerId, PeerManagerError> {
        if self.peers.len() >= self.max_peers {
            return Err(PeerManagerError::CapacityReached);
        }
        if connection.peer_nonce() == Some(self.local_nonce) {
            return Err(PeerManagerError::SelfConnection);
        }
        if let Some(nonce) = connection.peer_nonce() {
            if self.peers.values().any(|peer| peer.connection.peer_nonce() == Some(nonce)) {
                return Err(PeerManagerError::DuplicateNonce);
            }
        }

        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(PeerManagerError::IdentifierExhausted)?;
        self.peers.insert(id, ManagedPeer { connection, direction, address });
        Ok(id)
    }

    pub fn get(&self, id: PeerId) -> Option<&PeerConnection> {
        self.peers.get(&id).map(|peer| &peer.connection)
    }

    pub fn get_mut(&mut self, id: PeerId) -> Option<&mut PeerConnection> {
        self.peers.get_mut(&id).map(|peer| &mut peer.connection)
    }

    pub fn direction(&self, id: PeerId) -> Option<PeerDirection> {
        self.peers.get(&id).map(|peer| peer.direction)
    }

    pub fn address(&self, id: PeerId) -> Option<SocketAddr> {
        self.peers.get(&id).map(|peer| peer.address)
    }

    /// Check a peer's newly learned handshake nonce against this node and all
    /// other managed peers. Call after receiving handshake data.
    ///
    /// A duplicate is disconnected and removed before the error is returned.
    pub fn validate_peer_nonce(&mut self, id: PeerId) -> Result<(), PeerManagerError> {
        let nonce = self.peers.get(&id)
            .ok_or(PeerManagerError::UnknownPeer)?
            .connection.peer_nonce();

        let Some(nonce) = nonce else {
            return Ok(());
        };
        if nonce == self.local_nonce {
            self.disconnect(id);
            return Err(PeerManagerError::SelfConnection);
        }
        let duplicate = self.peers.iter()
            .any(|(other_id, peer)| *other_id != id && peer.connection.peer_nonce() == Some(nonce));
        if duplicate {
            self.disconnect(id);
            return Err(PeerManagerError::DuplicateNonce);
        }
        Ok(())
    }

    pub fn disconnect(&mut self, id: PeerId) -> bool {
        if let Some(mut peer) = self.peers.remove(&id) {
            peer.connection.close();
            true
        } else {
            false
        }
    }

    /// Remove connections that have failed or were explicitly closed.
    pub fn prune_closed(&mut self) -> usize {
        let before = self.peers.len();
        self.peers.retain(|_, peer| peer.connection.state() != PeerConnectionState::Closed);
        before - self.peers.len()
    }

    pub fn len(&self) -> usize {
        self.peers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    pub fn available_slots(&self) -> usize {
        self.max_peers - self.peers.len()
    }

    pub fn peer_ids(&self) -> impl Iterator<Item = PeerId> + '_ {
        self.peers.keys().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p_handshake::PeerHandshakeConfig;
    use crate::p2p_message::PeerMessageLimits;
    use crate::p2p_session::PeerSessionConfig;
    use crate::p2p_transport::FrameLimits;

    fn connection(local_nonce: u64) -> PeerConnection {
        let session = PeerSessionConfig::new(
            FrameLimits::new(128).unwrap(),
            PeerMessageLimits::new(1, 125).unwrap(),
        ).unwrap();
        PeerConnection::new(
            session,
            PeerHandshakeConfig { network_id: *b"SPND", local_nonce },
            1024,
        ).unwrap()
    }

    fn address(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    #[test]
    fn enforces_capacity_and_tracks_peer_metadata() {
        let mut manager = PeerManager::new(7, 1).unwrap();
        let id = manager.add_peer(connection(11), PeerDirection::Outbound, address(1001)).unwrap();
        assert_eq!(manager.direction(id), Some(PeerDirection::Outbound));
        assert_eq!(manager.address(id), Some(address(1001)));
        assert_eq!(manager.available_slots(), 0);
        assert_eq!(
            manager.add_peer(connection(12), PeerDirection::Inbound, address(1002)),
            Err(PeerManagerError::CapacityReached)
        );
    }

    #[test]
    fn rejects_zero_capacity() {
        assert_eq!(PeerManager::new(1, 0).err(), Some(PeerManagerError::CapacityReached));
    }

    #[test]
    fn disconnect_and_prune_release_peer_slots() {
        let mut manager = PeerManager::new(7, 2).unwrap();
        let first = manager.add_peer(connection(11), PeerDirection::Inbound, address(1)).unwrap();
        let second = manager.add_peer(connection(12), PeerDirection::Outbound, address(2)).unwrap();
        assert!(manager.disconnect(first));
        assert!(!manager.disconnect(first));
        manager.get_mut(second).unwrap().close();
        assert_eq!(manager.prune_closed(), 1);
        assert!(manager.is_empty());
        assert_eq!(manager.available_slots(), 2);
    }

    fn deliver_remote_version(manager: &mut PeerManager, id: PeerId, remote_nonce: u64) {
        manager.get_mut(id).unwrap().start().unwrap();
        let mut remote = connection(remote_nonce);
        remote.start().unwrap();
        let version = remote.pending_write(128).unwrap().to_vec();
        manager.get_mut(id).unwrap().receive(&version).unwrap();
    }

    #[test]
    fn nonce_validation_rejects_self_and_duplicate_connections() {
        let mut manager = PeerManager::new(7, 3).unwrap();
        let first = manager.add_peer(connection(11), PeerDirection::Inbound, address(1)).unwrap();
        let second = manager.add_peer(connection(12), PeerDirection::Outbound, address(2)).unwrap();
        deliver_remote_version(&mut manager, first, 7);
        assert_eq!(manager.validate_peer_nonce(first), Err(PeerManagerError::SelfConnection));
        assert!(manager.get(first).is_none());

        deliver_remote_version(&mut manager, second, 44);
        assert_eq!(manager.validate_peer_nonce(second), Ok(()));
        let third = manager.add_peer(connection(13), PeerDirection::Inbound, address(3)).unwrap();
        deliver_remote_version(&mut manager, third, 44);
        assert_eq!(manager.validate_peer_nonce(third), Err(PeerManagerError::DuplicateNonce));
        assert!(manager.get(third).is_none());
        assert!(manager.get(second).is_some());
    }

    #[test]
    fn assigns_stable_monotonic_ids_after_removal() {
        let mut manager = PeerManager::new(7, 2).unwrap();
        let first = manager.add_peer(connection(11), PeerDirection::Inbound, address(1)).unwrap();
        manager.disconnect(first);
        let second = manager.add_peer(connection(12), PeerDirection::Inbound, address(2)).unwrap();
        assert!(second > first);
    }
}
