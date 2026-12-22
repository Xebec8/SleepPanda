//! Bounded, socket-independent management of active peer connections.
//!
//! The manager owns logical peer connections and admission bookkeeping. A
//! socket/event loop remains responsible for driving reads, writes, and calling
//! `validate_peer_nonce` after handshake progress. Nonces only detect
//! self-connections/duplicates; they are not authenticated peer identities.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use crate::p2p_peer::{PeerConnection, PeerConnectionState};
use crate::node_resource_budget::{NodeResource, NodeResourceBudget, NodeResourceBudgetError, NodeResourceLimits};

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
    ResourceBudget(NodeResourceBudgetError),
}

struct ManagedPeer {
    connection: PeerConnection,
    direction: PeerDirection,
    address: SocketAddr,
    connected_at: Instant,
    last_activity: Instant,
}

pub struct PeerManager {
    local_nonce: u64,
    max_peers: usize,
    next_id: PeerId,
    peers: BTreeMap<PeerId, ManagedPeer>,
    resource_budget: NodeResourceBudget,
}

impl PeerManager {
    pub fn new(local_nonce: u64, max_peers: usize) -> Result<Self, PeerManagerError> {
        if max_peers == 0 {
            return Err(PeerManagerError::CapacityReached);
        }
        let limits = NodeResourceLimits {
            peer_connections: max_peers,
            queued_bytes: usize::MAX,
            outstanding_requests: usize::MAX,
            validation_units: usize::MAX,
            block_storage_bytes: usize::MAX,
            mining_cpu_millis: usize::MAX,
        };
        Self::new_with_resource_budget(local_nonce, max_peers, NodeResourceBudget::new(limits))
    }

    /// Construct a manager with an operator-selected process-wide resource
    /// budget. The peer-specific cap and aggregate peer reservation both apply.
    pub fn new_with_resource_budget(
        local_nonce: u64,
        max_peers: usize,
        resource_budget: NodeResourceBudget,
    ) -> Result<Self, PeerManagerError> {
        if max_peers == 0 {
            return Err(PeerManagerError::CapacityReached);
        }
        Ok(Self {
            local_nonce,
            max_peers,
            next_id: 1,
            peers: BTreeMap::new(),
            resource_budget,
        })
    }

    pub fn resource_usage(&self) -> crate::node_resource_budget::NodeResourceUsage {
        self.resource_budget.usage()
    }

    pub fn resource_budget(&self) -> NodeResourceBudget {
        self.resource_budget.clone()
    }

    /// Admit a newly constructed connection if capacity permits.
    pub fn add_peer(
        &mut self,
        connection: PeerConnection,
        direction: PeerDirection,
        address: SocketAddr,
    ) -> Result<PeerId, PeerManagerError> {
        self.add_peer_at(connection, direction, address, Instant::now())
    }

    /// Admit a peer with an explicit monotonic timestamp for deterministic tests.
    pub fn add_peer_at(
        &mut self,
        connection: PeerConnection,
        direction: PeerDirection,
        address: SocketAddr,
        now: Instant,
    ) -> Result<PeerId, PeerManagerError> {
        if self.peers.len() >= self.max_peers {
            return Err(PeerManagerError::CapacityReached);
        }
        if connection.peer_nonce() == Some(self.local_nonce) {
            return Err(PeerManagerError::SelfConnection);
        }
        if let Some(nonce) = connection.peer_nonce() {
            if self
                .peers
                .values()
                .any(|peer| peer.connection.peer_nonce() == Some(nonce))
            {
                return Err(PeerManagerError::DuplicateNonce);
            }
        }

        self.resource_budget
            .reserve(NodeResource::PeerConnections, 1)
            .map_err(PeerManagerError::ResourceBudget)?;
        let id = match self.next_id.checked_add(1) {
            Some(next_id) => {
                let id = self.next_id;
                self.next_id = next_id;
                id
            }
            None => {
                self.resource_budget
                    .release(NodeResource::PeerConnections, 1)
                    .expect("just-reserved peer slot must be releasable");
                return Err(PeerManagerError::IdentifierExhausted);
            }
        };
        self.peers.insert(
            id,
            ManagedPeer {
                connection,
                direction,
                address,
                connected_at: now,
                last_activity: now,
            },
        );
        Ok(id)
    }

    /// Record successful socket I/O or other meaningful peer activity.
    pub fn record_activity(&mut self, id: PeerId, now: Instant) -> Result<(), PeerManagerError> {
        let peer = self
            .peers
            .get_mut(&id)
            .ok_or(PeerManagerError::UnknownPeer)?;
        peer.last_activity = now;
        Ok(())
    }

    /// Disconnect peers whose handshake or idle deadline has elapsed.
    /// Returns removed peer IDs in ascending order.
    pub fn expire_peers(
        &mut self,
        now: Instant,
        handshake_timeout: Duration,
        idle_timeout: Duration,
    ) -> Vec<PeerId> {
        let expired: Vec<PeerId> = self
            .peers
            .iter()
            .filter_map(|(id, peer)| {
                let handshake_expired = peer.connection.state() == PeerConnectionState::Handshaking
                    && now
                        .checked_duration_since(peer.connected_at)
                        .map(|elapsed| elapsed >= handshake_timeout)
                        .unwrap_or(false);
                // Idle timeout applies only after the handshake completes.
                // Handshaking peers are governed exclusively by handshake_timeout;
                // otherwise a shorter idle timeout can mask the handshake deadline.
                let idle_expired = peer.connection.state() == PeerConnectionState::Established
                    && now
                        .checked_duration_since(peer.last_activity)
                        .map(|elapsed| elapsed >= idle_timeout)
                        .unwrap_or(false);
                if handshake_expired || idle_expired {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect();
        for id in &expired {
            self.disconnect(*id);
        }
        expired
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
        let nonce = self
            .peers
            .get(&id)
            .ok_or(PeerManagerError::UnknownPeer)?
            .connection
            .peer_nonce();

        let Some(nonce) = nonce else {
            return Ok(());
        };
        if nonce == self.local_nonce {
            self.disconnect(id);
            return Err(PeerManagerError::SelfConnection);
        }
        let duplicate = self
            .peers
            .iter()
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
            self.resource_budget
                .release(NodeResource::PeerConnections, 1)
                .expect("each managed peer owns exactly one reservation");
            true
        } else {
            false
        }
    }

    /// Remove connections that have failed or were explicitly closed.
    pub fn prune_closed(&mut self) -> usize {
        let closed: Vec<PeerId> = self
            .peers
            .iter()
            .filter_map(|(id, peer)| {
                (peer.connection.state() == PeerConnectionState::Closed).then_some(*id)
            })
            .collect();
        for id in &closed {
            self.disconnect(*id);
        }
        closed.len()
    }

    pub fn len(&self) -> usize {
        self.peers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    pub fn available_slots(&self) -> usize {
        (self.max_peers - self.peers.len())
            .min(self.resource_budget.available(NodeResource::PeerConnections))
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
        )
        .unwrap();
        PeerConnection::new(
            session,
            PeerHandshakeConfig {
                network_id: *b"SleepPandaNetID!",
                local_nonce,
            },
            1024,
        )
        .unwrap()
    }

    fn address(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    #[test]
    fn enforces_capacity_and_tracks_peer_metadata() {
        let mut manager = PeerManager::new(7, 1).unwrap();
        let id = manager
            .add_peer(connection(11), PeerDirection::Outbound, address(1001))
            .unwrap();
        assert_eq!(manager.direction(id), Some(PeerDirection::Outbound));
        assert_eq!(manager.address(id), Some(address(1001)));
        assert_eq!(manager.available_slots(), 0);
        assert_eq!(
            manager.add_peer(connection(12), PeerDirection::Inbound, address(1002)),
            Err(PeerManagerError::CapacityReached)
        );
    }

    #[test]
    fn aggregate_peer_budget_rejects_admission_and_releases_on_every_removal() {
        let limits = NodeResourceLimits {
            peer_connections: 1,
            queued_bytes: usize::MAX,
            outstanding_requests: usize::MAX,
            validation_units: usize::MAX,
            block_storage_bytes: usize::MAX,
            mining_cpu_millis: usize::MAX,
        };
        let budget = NodeResourceBudget::new(limits);
        let mut manager = PeerManager::new_with_resource_budget(7, 3, budget).unwrap();
        let first = manager
            .add_peer(connection(11), PeerDirection::Inbound, address(1))
            .unwrap();
        assert_eq!(manager.resource_usage().peer_connections, 1);
        assert_eq!(
            manager.add_peer(connection(12), PeerDirection::Outbound, address(2)),
            Err(PeerManagerError::ResourceBudget(
                NodeResourceBudgetError::LimitExceeded {
                    resource: NodeResource::PeerConnections,
                    requested: 1,
                    used: 1,
                    limit: 1,
                }
            ))
        );
        assert_eq!(manager.resource_usage().peer_connections, 1);
        assert!(manager.disconnect(first));
        assert_eq!(manager.resource_usage().peer_connections, 0);
        manager
            .add_peer(connection(13), PeerDirection::Outbound, address(3))
            .unwrap();
        assert_eq!(manager.resource_usage().peer_connections, 1);
    }

    #[test]
    fn rejects_zero_capacity() {
        assert_eq!(
            PeerManager::new(1, 0).err(),
            Some(PeerManagerError::CapacityReached)
        );
    }

    #[test]
    fn disconnect_and_prune_release_peer_slots() {
        let mut manager = PeerManager::new(7, 2).unwrap();
        let first = manager
            .add_peer(connection(11), PeerDirection::Inbound, address(1))
            .unwrap();
        let second = manager
            .add_peer(connection(12), PeerDirection::Outbound, address(2))
            .unwrap();
        assert!(manager.disconnect(first));
        assert!(!manager.disconnect(first));
        manager.get_mut(second).unwrap().close();
        assert_eq!(manager.prune_closed(), 1);
        assert!(manager.is_empty());
        assert_eq!(manager.available_slots(), 2);
    }

    fn deliver_remote_version(manager: &mut PeerManager, id: PeerId, remote_nonce: u64) {
        let peer = manager.get_mut(id).unwrap();
        peer.start().unwrap();
        let local_version = peer.pending_write(128).unwrap().to_vec();
        peer.record_written(local_version.len()).unwrap();

        let mut remote = connection(remote_nonce);
        remote.start().unwrap();
        let remote_version = remote.pending_write(128).unwrap().to_vec();
        remote.record_written(remote_version.len()).unwrap();
        remote.receive(&local_version).unwrap();
        peer.receive(&remote_version).unwrap();

        let local_verack = peer.pending_write(128).unwrap().to_vec();
        peer.record_written(local_verack.len()).unwrap();
        let remote_verack = remote.pending_write(128).unwrap().to_vec();
        remote.record_written(remote_verack.len()).unwrap();
        peer.receive(&remote_verack).unwrap();
        remote.receive(&local_verack).unwrap();
    }

    #[test]
    fn nonce_validation_rejects_self_and_duplicate_connections() {
        let mut manager = PeerManager::new(7, 3).unwrap();
        let first = manager
            .add_peer(connection(11), PeerDirection::Inbound, address(1))
            .unwrap();
        let second = manager
            .add_peer(connection(12), PeerDirection::Outbound, address(2))
            .unwrap();
        deliver_remote_version(&mut manager, first, 7);
        assert_eq!(
            manager.validate_peer_nonce(first),
            Err(PeerManagerError::SelfConnection)
        );
        assert!(manager.get(first).is_none());

        deliver_remote_version(&mut manager, second, 44);
        assert_eq!(manager.validate_peer_nonce(second), Ok(()));
        let third = manager
            .add_peer(connection(13), PeerDirection::Inbound, address(3))
            .unwrap();
        deliver_remote_version(&mut manager, third, 44);
        assert_eq!(
            manager.validate_peer_nonce(third),
            Err(PeerManagerError::DuplicateNonce)
        );
        assert!(manager.get(third).is_none());
        assert!(manager.get(second).is_some());
    }

    #[test]
    fn assigns_stable_monotonic_ids_after_removal() {
        let mut manager = PeerManager::new(7, 2).unwrap();
        let first = manager
            .add_peer(connection(11), PeerDirection::Inbound, address(1))
            .unwrap();
        manager.disconnect(first);
        let second = manager
            .add_peer(connection(12), PeerDirection::Inbound, address(2))
            .unwrap();
        assert!(second > first);
    }
    #[test]
    fn handshake_and_idle_deadlines_expire_peers_and_activity_resets_idle_clock() {
        let start = Instant::now();
        let mut manager = PeerManager::new(7, 3).unwrap();
        let handshaking = manager
            .add_peer_at(connection(11), PeerDirection::Inbound, address(1), start)
            .unwrap();
        let idle = manager
            .add_peer_at(connection(12), PeerDirection::Outbound, address(2), start)
            .unwrap();
        deliver_remote_version(&mut manager, idle, 44);

        let after_four = start + Duration::from_secs(4);
        manager.record_activity(idle, after_four).unwrap();
        assert_eq!(
            manager.expire_peers(after_four, Duration::from_secs(10), Duration::from_secs(5)),
            Vec::<PeerId>::new()
        );

        let after_six = start + Duration::from_secs(6);
        assert_eq!(
            manager.expire_peers(after_six, Duration::from_secs(5), Duration::from_secs(5)),
            vec![handshaking]
        );
        assert!(manager.get(handshaking).is_none());
        assert!(manager.get(idle).is_some());

        let after_ten = start + Duration::from_secs(10);
        assert_eq!(
            manager.expire_peers(after_ten, Duration::from_secs(5), Duration::from_secs(5)),
            vec![idle]
        );
        assert!(manager.is_empty());
    }

    #[test]
    fn activity_for_unknown_peer_is_rejected() {
        let mut manager = PeerManager::new(7, 1).unwrap();
        assert_eq!(
            manager.record_activity(99, Instant::now()),
            Err(PeerManagerError::UnknownPeer)
        );
    }
}
