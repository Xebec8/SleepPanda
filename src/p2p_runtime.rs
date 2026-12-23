//! Synchronous TCP peer runtime glue.
//!
//! Owns TCP streams alongside the logical peer manager and provides bounded
//! read/write driving primitives. Applications still choose their event-loop
//! cadence and dispatch returned protocol messages to higher layers.

use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use crate::p2p_manager::{PeerDirection, PeerId, PeerManager, PeerManagerError};
use crate::p2p_message::PeerMessage;
use crate::p2p_peer::{PeerConnection, PeerConnectionError};
use crate::p2p_tcp::{PeerTcpError, PeerTcpListener, PeerTcpStream};
use crate::node_resource_budget::{NodeResourceBudget, NodeResourceLimits, NodeResourceUsage};

#[derive(Debug)]
pub enum PeerRuntimeError {
    Manager(PeerManagerError),
    Tcp(PeerTcpError),
    Connection(PeerConnectionError),
    MissingStream,
    Message(crate::p2p_message::PeerMessageError),
    BlockService(crate::p2p_block_service::GetBlocksServeError),
    BlockEncoding(crate::block::BlockEncodingError),
    BlockBatch(crate::block_sync::BlockBatchError),
    TransactionDecode(crate::transaction::TransactionError),
}

impl From<PeerManagerError> for PeerRuntimeError {
    fn from(error: PeerManagerError) -> Self {
        Self::Manager(error)
    }
}
impl From<PeerTcpError> for PeerRuntimeError {
    fn from(error: PeerTcpError) -> Self {
        Self::Tcp(error)
    }
}
impl From<PeerConnectionError> for PeerRuntimeError {
    fn from(error: PeerConnectionError) -> Self {
        Self::Connection(error)
    }
}

/// Result of one bounded outbound dial batch.
#[derive(Debug, Default)]
pub struct OutboundConnectReport {
    /// Number of TCP connection attempts actually made.
    pub attempted: usize,
    /// Successfully registered outbound peers, paired with their addresses.
    pub connected: Vec<(SocketAddr, PeerId)>,
    /// Failed dials or peer registrations, paired with their addresses.
    pub failed: Vec<(SocketAddr, PeerRuntimeError)>,
    /// Addresses already represented by an active peer and therefore not dialed.
    pub skipped_duplicates: Vec<SocketAddr>,
}

/// Result of one bounded inbound accept pass.
#[derive(Debug, Default)]
pub struct InboundAcceptReport {
    /// Successfully registered inbound peer IDs.
    pub accepted: Vec<PeerId>,
    /// Accepted sockets that could not be registered.
    pub failed: Vec<PeerRuntimeError>,
}

/// Outcome of one bounded peer I/O polling pass.
#[derive(Debug, Default)]
pub struct PeerIoPollReport {
    /// Application messages received, grouped by peer.
    pub received: Vec<(PeerId, Vec<PeerMessage>)>,
    /// Peers whose nonblocking read had no data available.
    pub read_would_block: Vec<PeerId>,
    /// Bytes accepted by socket writes, grouped by peer.
    pub written: Vec<(PeerId, usize)>,
    /// Non-retryable read failures, grouped by peer.
    pub read_failed: Vec<(PeerId, PeerRuntimeError)>,
    /// Non-retryable write failures, grouped by peer.
    pub write_failed: Vec<(PeerId, PeerRuntimeError)>,
}

/// Coordinates socket ownership, peer admission, protocol progress, and
/// lifecycle expiry. It does not spawn threads or perform consensus work.
pub struct PeerTcpRuntime {
    peers: PeerManager,
    streams: BTreeMap<PeerId, PeerTcpStream>,
    read_buffer: Vec<u8>,
    write_chunk_bytes: usize,
    poll_start: usize,
}

impl PeerTcpRuntime {
    /// Construct the peer runtime directly from validated process settings.
    ///
    /// This is the canonical bridge from CLI/config-file resource ceilings to
    /// the shared process-wide ledger used by peer admission, write queues,
    /// pending requests, and validation reservations.
    pub fn new_with_node_config(
        local_nonce: u64,
        read_buffer_bytes: usize,
        write_chunk_bytes: usize,
        config: &crate::node_config::NodeConfig,
    ) -> Result<Self, PeerRuntimeError> {
        Self::new_with_resource_budget(
            local_nonce,
            config.max_peers,
            read_buffer_bytes,
            write_chunk_bytes,
            config.resource_budget(),
        )
    }

    pub fn new(
        local_nonce: u64,
        max_peers: usize,
        read_buffer_bytes: usize,
        write_chunk_bytes: usize,
    ) -> Result<Self, PeerRuntimeError> {
        if read_buffer_bytes == 0 || write_chunk_bytes == 0 {
            return Err(PeerRuntimeError::Tcp(PeerTcpError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "peer I/O limits must be nonzero",
            ))));
        }
        let limits = NodeResourceLimits {
            peer_connections: max_peers,
            queued_bytes: usize::MAX,
            outstanding_requests: usize::MAX,
            validation_units: usize::MAX,
            block_storage_bytes: usize::MAX,
            mining_cpu_millis: usize::MAX,
        };
        Self::new_with_resource_budget(
            local_nonce,
            max_peers,
            read_buffer_bytes,
            write_chunk_bytes,
            NodeResourceBudget::new(limits),
        )
    }

    /// Construct the TCP runtime with explicit process-wide resource limits.
    /// The aggregate peer-connection ceiling is enforced during admission.
    pub fn new_with_resource_budget(
        local_nonce: u64,
        max_peers: usize,
        read_buffer_bytes: usize,
        write_chunk_bytes: usize,
        resource_budget: NodeResourceBudget,
    ) -> Result<Self, PeerRuntimeError> {
        if read_buffer_bytes == 0 || write_chunk_bytes == 0 {
            return Err(PeerRuntimeError::Tcp(PeerTcpError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "peer I/O limits must be nonzero",
            ))));
        }
        Ok(Self {
            peers: PeerManager::new_with_resource_budget(local_nonce, max_peers, resource_budget)?,
            streams: BTreeMap::new(),
            read_buffer: vec![0u8; read_buffer_bytes],
            write_chunk_bytes,
            poll_start: 0,
        })
    }

    /// Register an already-connected stream and its configured protocol state.
    /// The initial Version message is queued before the peer is admitted.
    pub fn add_stream(
        &mut self,
        mut stream: PeerTcpStream,
        mut connection: PeerConnection,
        direction: PeerDirection,
        address: SocketAddr,
    ) -> Result<PeerId, PeerRuntimeError> {
        connection.attach_resource_budget(self.peers.resource_budget())?;
        let id = self.peers.add_peer(connection, direction, address)?;
        let start_result = self.peers.get_mut(id)
            .ok_or(PeerRuntimeError::Manager(PeerManagerError::UnknownPeer))?
            .start();
        if let Err(error) = start_result {
            self.peers.disconnect(id);
            return Err(PeerRuntimeError::Connection(error));
        }
        if self.streams.insert(id, stream).is_some() {
            self.peers.disconnect(id);
            return Err(PeerRuntimeError::MissingStream);
        }
        Ok(id)
    }

    /// Accept at most one inbound socket. Returns None when a nonblocking
    /// listener has no pending connection; accepted sockets are made
    /// nonblocking before admission.
    pub fn accept_one(
        &mut self,
        listener: &PeerTcpListener,
        connection: PeerConnection,
    ) -> Result<Option<PeerId>, PeerRuntimeError> {
        let (stream, address) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(PeerTcpError::WouldBlock) => return Ok(None),
            Err(error) => return Err(PeerRuntimeError::Tcp(error)),
        };
        stream.set_nonblocking(true)?;
        self.add_stream(stream, connection, PeerDirection::Inbound, address)
            .map(Some)
    }

    /// Accept pending inbound peers up to current manager capacity and the
    /// number of supplied protocol configurations. Stops normally on WouldBlock.
    pub fn accept_inbound_batch<I>(
        &mut self,
        listener: &PeerTcpListener,
        connections: I,
    ) -> InboundAcceptReport
    where
        I: IntoIterator<Item = PeerConnection>,
    {
        let mut report = InboundAcceptReport::default();
        let limit = self.peers.available_slots();
        let mut connections = connections.into_iter();
        for _ in 0..limit {
            let Some(connection) = connections.next() else {
                break;
            };
            match self.accept_one(listener, connection) {
                Ok(Some(peer_id)) => report.accepted.push(peer_id),
                Ok(None) => break,
                Err(error) => report.failed.push(error),
            }
        }
        report
    }

    /// Establish one outbound TCP connection with a bounded connect timeout,
    /// switch it to nonblocking I/O, and register its peer protocol state.
    pub fn connect_outbound(
        &mut self,
        address: SocketAddr,
        timeout: Duration,
        connection: PeerConnection,
    ) -> Result<PeerId, PeerRuntimeError> {
        let stream = PeerTcpStream::connect(address, timeout)?;
        stream.set_nonblocking(true)?;
        let remote = stream.peer_addr()?;
        self.add_stream(stream, connection, PeerDirection::Outbound, remote)
    }

    /// Attempt a bounded batch of outbound connections.
    ///
    /// The caller supplies already-configured protocol connections so this
    /// transport layer never chooses network identity or handshake policy.
    /// Existing peer addresses are skipped, failures are reported per address,
    /// and the batch never exceeds either the requested attempt budget or the
    /// manager's currently available peer slots.
    pub fn connect_outbound_batch<I>(
        &mut self,
        candidates: I,
        timeout: Duration,
        max_attempts: usize,
    ) -> OutboundConnectReport
    where
        I: IntoIterator<Item = (SocketAddr, PeerConnection)>,
    {
        let mut report = OutboundConnectReport::default();
        let mut known_addresses: std::collections::BTreeSet<SocketAddr> = self
            .peers
            .peer_ids()
            .filter_map(|id| self.peers.address(id))
            .collect();
        let attempt_limit = max_attempts.min(self.peers.available_slots());

        for (address, connection) in candidates {
            if report.attempted >= attempt_limit {
                break;
            }
            if !known_addresses.insert(address) {
                report.skipped_duplicates.push(address);
                continue;
            }
            report.attempted += 1;
            match self.connect_outbound(address, timeout, connection) {
                Ok(peer_id) => report.connected.push((address, peer_id)),
                Err(error) => report.failed.push((address, error)),
            }
        }
        report
    }

    /// Read once from a peer, feed protocol bytes, validate newly learned
    /// handshake nonce, and refresh activity after successful socket input.
    pub fn read_peer_once(&mut self, id: PeerId) -> Result<Vec<PeerMessage>, PeerRuntimeError> {
        let stream = self
            .streams
            .get_mut(&id)
            .ok_or(PeerRuntimeError::MissingStream)?;
        let connection = self
            .peers
            .get_mut(id)
            .ok_or(PeerRuntimeError::Manager(PeerManagerError::UnknownPeer))?;
        let messages = match stream.read_once(connection, &mut self.read_buffer) {
            Ok(messages) => messages,
            Err(PeerTcpError::WouldBlock) => {
                return Err(PeerRuntimeError::Tcp(PeerTcpError::WouldBlock));
            }
            Err(error) => {
                self.disconnect(id);
                return Err(PeerRuntimeError::Tcp(error));
            }
        };
        if let Err(error) = self.peers.validate_peer_nonce(id) {
            // Nonce validation removes the logical peer immediately. Remove
            // its socket here as well so rejected self/duplicate connections
            // cannot leave orphaned file descriptors in the runtime.
            self.disconnect(id);
            return Err(PeerRuntimeError::Manager(error));
        }
        self.peers.record_activity(id, Instant::now())?;
        Ok(messages)
    }

    /// Flush one bounded chunk. A zero return means no queued output or no
    /// socket write progress; callers should retry on a later writable event.
    pub fn flush_peer_once(&mut self, id: PeerId) -> Result<usize, PeerRuntimeError> {
        let stream = self
            .streams
            .get_mut(&id)
            .ok_or(PeerRuntimeError::MissingStream)?;
        let connection = self
            .peers
            .get_mut(id)
            .ok_or(PeerRuntimeError::Manager(PeerManagerError::UnknownPeer))?;
        match stream.flush_writes(connection, self.write_chunk_bytes) {
            Ok(written) => {
                if written > 0 {
                    self.peers.record_activity(id, Instant::now())?;
                }
                Ok(written)
            }
            Err(PeerTcpError::WouldBlock) => Err(PeerRuntimeError::Tcp(PeerTcpError::WouldBlock)),
            Err(error) => {
                self.disconnect(id);
                Err(PeerRuntimeError::Tcp(error))
            }
        }
    }

    /// Serve an incoming GetBlocks request from local storage and queue the
    /// bounded Blocks response on the established peer's ordered write queue.
    /// The caller remains responsible for driving flush_peer_once afterward.
    pub fn handle_getblocks_message(
        &mut self,
        id: PeerId,
        message: &PeerMessage,
        store: &crate::block_store::BlockStore,
        max_block_bytes: usize,
        max_response_bytes: usize,
    ) -> Result<(), PeerRuntimeError> {
        let request = message
            .decode_get_blocks()
            .map_err(PeerRuntimeError::Message)?;
        let response = crate::p2p_block_service::serve_getblocks(
            store,
            &request,
            max_block_bytes,
            max_response_bytes,
        )
        .map_err(PeerRuntimeError::BlockService)?;
        let outbound = PeerMessage::blocks(&response, max_response_bytes)
            .map_err(PeerRuntimeError::Message)?;
        let connection = self
            .peers
            .get_mut(id)
            .ok_or(PeerRuntimeError::Manager(PeerManagerError::UnknownPeer))?;
        connection.send(&outbound)?;
        Ok(())
    }

    /// Queue one application message for an established peer. The caller
    /// remains responsible for driving flush_peer_once.
    pub fn queue_message(
        &mut self,
        id: PeerId,
        message: &PeerMessage,
    ) -> Result<(), PeerRuntimeError> {
        let connection = self
            .peers
            .get_mut(id)
            .ok_or(PeerRuntimeError::Manager(PeerManagerError::UnknownPeer))?;
        connection
            .send(message)
            .map_err(PeerRuntimeError::Connection)
    }

    /// Queue a message for every established peer except the optional origin.
    /// Backpressure is reported per peer and does not disconnect that peer.
    /// Successfully queued IDs are returned separately from retryable failures.
    pub fn broadcast_message(
        &mut self,
        message: &PeerMessage,
        exclude: Option<PeerId>,
    ) -> (Vec<PeerId>, Vec<(PeerId, PeerConnectionError)>) {
        let peer_ids: Vec<PeerId> = self.peers.peer_ids().collect();
        let mut queued = Vec::new();
        let mut failed = Vec::new();
        for id in peer_ids {
            if Some(id) == exclude {
                continue;
            }
            let Some(connection) = self.peers.get_mut(id) else {
                continue;
            };
            if connection.state() != crate::p2p_peer::PeerConnectionState::Established {
                continue;
            }
            match connection.send(message) {
                Ok(()) => queued.push(id),
                Err(error) => failed.push((id, error)),
            }
        }
        (queued, failed)
    }

    /// Decode an inbound Blocks reply, enforce request membership/uniqueness,
    /// and return bodies in the original requested order. Full consensus
    /// admission and durable chainstate updates remain the caller's next step.
    pub fn decode_blocks_response<F>(
        &self,
        id: PeerId,
        request: &crate::block_sync::BlockBatchRequest,
        message: &PeerMessage,
        response_byte_limit: usize,
        encoding_limits: crate::block::BlockEncodingLimits,
        download_limits: crate::block_sync::BlockDownloadLimits,
        block_id: F,
    ) -> Result<Vec<crate::block::Block>, PeerRuntimeError>
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
    {
        if self.peers.get(id).is_none() {
            return Err(PeerRuntimeError::Manager(PeerManagerError::UnknownPeer));
        }
        let wire = message
            .decode_blocks(response_byte_limit, encoding_limits.max_block_bytes)
            .map_err(PeerRuntimeError::Message)?;
        let mut blocks = Vec::with_capacity(wire.blocks.len());
        for (_, body) in wire.blocks {
            blocks.push(
                crate::block::Block::deserialize(&body, encoding_limits)
                    .map_err(PeerRuntimeError::BlockEncoding)?,
            );
        }
        let ordered = download_limits
            .order_response(request, &blocks, &block_id)
            .map_err(PeerRuntimeError::BlockBatch)?;
        Ok(ordered.into_iter().cloned().collect())
    }

    /// Decode each transaction payload in an already request-validated block batch,
    /// enforcing the caller's transaction encoding budgets before consensus checks.
    pub fn decode_block_transactions(
        &self,
        id: PeerId,
        blocks: &[crate::block::Block],
        limits: crate::transaction_hash::TransactionEncodingLimits,
    ) -> Result<Vec<Vec<crate::transaction::Transaction>>, PeerRuntimeError> {
        if self.peers.get(id).is_none() {
            return Err(PeerRuntimeError::Manager(PeerManagerError::UnknownPeer));
        }
        let mut decoded = Vec::with_capacity(blocks.len());
        for block in blocks {
            let mut transactions = Vec::with_capacity(block.transactions.len());
            for payload in &block.transactions {
                transactions.push(
                    crate::transaction::Transaction::deserialize(payload, limits)
                        .map_err(PeerRuntimeError::TransactionDecode)?,
                );
            }
            decoded.push(transactions);
        }
        Ok(decoded)
    }

    /// Poll at most max_peers registered peers once for input and output.
    ///
    /// WouldBlock on reads is normal for nonblocking sockets. Fatal I/O errors
    /// are reported per peer; the underlying read/write methods disconnect the
    /// affected peer. This bounds work per supervisor cycle.
    pub fn poll_io_once(&mut self, max_peers: usize) -> PeerIoPollReport {
        let peer_ids: Vec<PeerId> = self.peers.peer_ids().collect();
        let count = max_peers.min(peer_ids.len());
        let mut report = PeerIoPollReport::default();
        if peer_ids.is_empty() {
            self.poll_start = 0;
            return report;
        }
        if count == 0 {
            // A temporarily zero I/O budget must pause, not reset, the
            // round-robin cursor; otherwise the same low-ID peers win again
            // whenever polling resumes.
            return report;
        }
        let start = self.poll_start % peer_ids.len();
        let selected: Vec<PeerId> = (0..count)
            .map(|offset| peer_ids[(start + offset) % peer_ids.len()])
            .collect();
        self.poll_start = (start + count) % peer_ids.len();
        for id in selected {
            match self.read_peer_once(id) {
                Ok(messages) if !messages.is_empty() => report.received.push((id, messages)),
                Ok(_) => {}
                Err(PeerRuntimeError::Tcp(PeerTcpError::WouldBlock)) => {
                    report.read_would_block.push(id);
                }
                Err(error) => {
                    report.read_failed.push((id, error));
                    continue;
                }
            }
            match self.flush_peer_once(id) {
                Ok(written) if written > 0 => report.written.push((id, written)),
                Ok(_) | Err(PeerRuntimeError::Tcp(PeerTcpError::WouldBlock)) => {}
                Err(error) => report.write_failed.push((id, error)),
            }
        }
        report
    }

    /// Enforce handshake and idle deadlines and close corresponding sockets.
    pub fn expire_peers(
        &mut self,
        now: Instant,
        handshake_timeout: Duration,
        idle_timeout: Duration,
    ) -> Vec<PeerId> {
        let expired = self
            .peers
            .expire_peers(now, handshake_timeout, idle_timeout);
        for id in &expired {
            if let Some(stream) = self.streams.remove(id) {
                let _ = stream.shutdown();
            }
        }
        expired
    }

    pub fn disconnect(&mut self, id: PeerId) -> bool {
        if let Some(stream) = self.streams.remove(&id) {
            let _ = stream.shutdown();
        }
        self.peers.disconnect(id)
    }

    pub fn peer_manager(&self) -> &PeerManager {
        &self.peers
    }

    /// Snapshot aggregate resource usage currently reserved by this runtime.
    pub fn resource_usage(&self) -> NodeResourceUsage {
        self.peers.resource_usage()
    }

    pub fn len(&self) -> usize {
        self.peers.len()
    }

    /// Return the number of additional peer connections that can be registered.
    pub fn available_slots(&self) -> usize {
        self.peers.available_slots()
    }

    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    /// Return the sum of bytes currently queued across all registered peers.
    ///
    /// None indicates arithmetic overflow. This is an observation only:
    /// callers must still enforce a process-wide budget when admitting output.
    pub fn total_queued_output_bytes(&self) -> Option<usize> {
        self.peers.peer_ids().try_fold(0usize, |total, peer_id| {
            let queued = self.peers.get(peer_id)?.queued_bytes();
            total.checked_add(queued)
        })
    }

    pub fn stream_ids(&self) -> impl Iterator<Item = PeerId> + '_ {
        self.streams.keys().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p_handshake::PeerHandshakeConfig;
    use crate::p2p_message::PeerMessageLimits;
    use crate::p2p_session::PeerSessionConfig;
    use crate::p2p_tcp::PeerTcpListener;
    use crate::p2p_transport::FrameLimits;
    use std::net::{IpAddr, Ipv4Addr, TcpStream};

    fn connection(nonce: u64) -> PeerConnection {
        let session = PeerSessionConfig::new(
            FrameLimits::new(128).unwrap(),
            PeerMessageLimits::new(1, 125).unwrap(),
        )
        .unwrap();
        PeerConnection::new(
            session,
            PeerHandshakeConfig {
                network_id: *b"SleepPandaNetID!",
                local_nonce: nonce,
            },
            1024,
        )
        .unwrap()
    }

    #[test]
    fn node_config_constructor_applies_all_process_resource_ceilings() {
        let config = crate::node_config::NodeConfig {
            max_peers: 3,
            max_queued_bytes: 4096,
            max_outstanding_requests: 12,
            max_validation_units: 24,
            max_block_storage_bytes: 8192,
            max_mining_cpu_millis: 500,
            ..crate::node_config::NodeConfig::default()
        };
        let runtime = PeerTcpRuntime::new_with_node_config(
            77,
            1024,
            512,
            &config,
        ).unwrap();
        assert_eq!(runtime.peer_manager().resource_budget().limits(),
            crate::node_resource_budget::NodeResourceLimits {
                peer_connections: 3,
                queued_bytes: 4096,
                outstanding_requests: 12,
                validation_units: 24,
                block_storage_bytes: 8192,
                mining_cpu_millis: 500,
            });
    }

    #[test]
    fn registers_tcp_peer_and_flushes_initial_handshake() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), false)
                .unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, address) = listener.accept().unwrap();
        let mut runtime = PeerTcpRuntime::new(7, 2, 256, 256).unwrap();
        let id = runtime
            .add_stream(server, connection(11), PeerDirection::Inbound, address)
            .unwrap();

        assert_eq!(runtime.len(), 1);
        assert!(runtime.flush_peer_once(id).unwrap() > 0);
        let _ = client;
        assert!(runtime.disconnect(id));
        assert!(runtime.is_empty());
    }

    #[test]
    fn nonblocking_accept_pump_handles_empty_and_pending_listener() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), true)
                .unwrap();
        let mut runtime = PeerTcpRuntime::new(7, 2, 256, 256).unwrap();
        assert_eq!(runtime.accept_one(&listener, connection(11)).unwrap(), None);

        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        // A successful client-side connect may return before the listener's
        // nonblocking accept queue is observable on every platform. Pump until
        // the connection is ready rather than assuming immediate visibility.
        let deadline = Instant::now() + Duration::from_secs(1);
        let id = loop {
            if let Some(id) = runtime.accept_one(&listener, connection(12)).unwrap() {
                break id;
            }
            assert!(
                Instant::now() < deadline,
                "connected socket was not accepted"
            );
            std::thread::yield_now();
        };
        assert_eq!(runtime.len(), 1);
        assert_eq!(
            runtime.peer_manager().direction(id),
            Some(PeerDirection::Inbound)
        );
        assert!(runtime.flush_peer_once(id).unwrap() > 0);
        drop(client);
        runtime.disconnect(id);
    }

    #[test]
    fn outbound_connect_registers_nonblocking_peer() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), false)
                .unwrap();
        let mut runtime = PeerTcpRuntime::new(7, 2, 256, 256).unwrap();
        let id = runtime
            .connect_outbound(
                listener.local_addr().unwrap(),
                Duration::from_secs(1),
                connection(13),
            )
            .unwrap();
        let (_accepted, _) = listener.accept().unwrap();
        assert_eq!(
            runtime.peer_manager().direction(id),
            Some(PeerDirection::Outbound)
        );
        assert!(runtime.flush_peer_once(id).unwrap() > 0);
        runtime.disconnect(id);
    }

    #[test]
    fn would_block_does_not_disconnect_peer() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), false)
                .unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, address) = listener.accept().unwrap();
        server.set_nonblocking(true).unwrap();
        let mut runtime = PeerTcpRuntime::new(7, 2, 256, 256).unwrap();
        let id = runtime
            .add_stream(server, connection(11), PeerDirection::Inbound, address)
            .unwrap();

        assert!(matches!(
            runtime.read_peer_once(id),
            Err(PeerRuntimeError::Tcp(PeerTcpError::WouldBlock))
        ));
        assert_eq!(runtime.len(), 1);
        assert!(runtime.peer_manager().get(id).is_some());
        drop(client);
    }

    #[test]
    fn rejects_zero_io_limits() {
        assert!(PeerTcpRuntime::new(7, 2, 0, 128).is_err());
        assert!(PeerTcpRuntime::new(7, 2, 128, 0).is_err());
    }

    #[test]
    fn self_connection_nonce_rejection_closes_orphaned_tcp_stream() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), false)
                .unwrap();
        let client = crate::p2p_tcp::PeerTcpStream::connect(
            listener.local_addr().unwrap(),
            Duration::from_secs(1),
        )
        .unwrap();
        let (server, server_address) = listener.accept().unwrap();
        client.set_nonblocking(true).unwrap();
        server.set_nonblocking(true).unwrap();
        let remote_address = client.peer_addr().unwrap();

        // The inbound node advertises nonce 7 and rejects a remote peer that
        // advertises the same nonce as a self-connection.
        let mut inbound = PeerTcpRuntime::new(7, 2, 256, 256).unwrap();
        let mut outbound = PeerTcpRuntime::new(99, 2, 256, 256).unwrap();
        let inbound_id = inbound
            .add_stream(
                server,
                connection(7),
                PeerDirection::Inbound,
                server_address,
            )
            .unwrap();
        let outbound_id = outbound
            .add_stream(
                client,
                connection(7),
                PeerDirection::Outbound,
                remote_address,
            )
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let _ = outbound.flush_peer_once(outbound_id);
            match inbound.read_peer_once(inbound_id) {
                Err(PeerRuntimeError::Manager(
                    crate::p2p_manager::PeerManagerError::SelfConnection,
                ))
                | Err(PeerRuntimeError::Tcp(PeerTcpError::Connection(
                    PeerConnectionError::Session(crate::p2p_session::PeerSessionError::Handshake(
                        crate::p2p_handshake::HandshakeError::SelfConnection,
                    )),
                ))) => {
                    break;
                }
                Err(PeerRuntimeError::Tcp(PeerTcpError::WouldBlock)) | Ok(_) => {}
                Err(error) => panic!("unexpected peer rejection error: {error:?}"),
            }
            assert!(
                Instant::now() < deadline,
                "self-connection nonce was not rejected"
            );
            std::thread::yield_now();
        }

        assert!(inbound.is_empty());
        assert_eq!(inbound.stream_ids().count(), 0);
        outbound.disconnect(outbound_id);
    }

    #[test]
    fn two_tcp_runtimes_complete_handshake_and_exchange_block_sync_request() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), false)
                .unwrap();
        let client = crate::p2p_tcp::PeerTcpStream::connect(
            listener.local_addr().unwrap(),
            Duration::from_secs(1),
        )
        .unwrap();
        let (server, server_address) = listener.accept().unwrap();
        client.set_nonblocking(true).unwrap();
        server.set_nonblocking(true).unwrap();
        let client_address = client.peer_addr().unwrap();

        let mut outbound = PeerTcpRuntime::new(101, 2, 256, 256).unwrap();
        let mut inbound = PeerTcpRuntime::new(202, 2, 256, 256).unwrap();
        let outbound_id = outbound
            .add_stream(
                client,
                connection(101),
                PeerDirection::Outbound,
                client_address,
            )
            .unwrap();
        let inbound_id = inbound
            .add_stream(
                server,
                connection(202),
                PeerDirection::Inbound,
                server_address,
            )
            .unwrap();

        let handshake_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let _ = outbound.flush_peer_once(outbound_id);
            let _ = inbound.flush_peer_once(inbound_id);
            for result in [
                outbound.read_peer_once(outbound_id),
                inbound.read_peer_once(inbound_id),
            ] {
                if let Err(error) = result {
                    assert!(matches!(
                        error,
                        PeerRuntimeError::Tcp(PeerTcpError::WouldBlock)
                    ));
                }
            }
            let outbound_established = outbound.peer_manager().get(outbound_id).unwrap().state()
                == crate::p2p_peer::PeerConnectionState::Established;
            let inbound_established = inbound.peer_manager().get(inbound_id).unwrap().state()
                == crate::p2p_peer::PeerConnectionState::Established;
            if outbound_established && inbound_established {
                break;
            }
            assert!(
                Instant::now() < handshake_deadline,
                "TCP peers did not complete their version/verack handshake"
            );
            std::thread::yield_now();
        }

        let requested_ids = vec![[42; 32], [43; 32]];
        let request = PeerMessage::get_blocks(&crate::p2p_getblocks::GetBlocksPayload {
            block_ids: requested_ids.clone(),
        })
        .unwrap();
        outbound.queue_message(outbound_id, &request).unwrap();

        let message_deadline = Instant::now() + Duration::from_secs(2);
        let received = loop {
            let _ = outbound.flush_peer_once(outbound_id);
            match inbound.read_peer_once(inbound_id) {
                Ok(messages) if !messages.is_empty() => break messages,
                Ok(_) | Err(PeerRuntimeError::Tcp(PeerTcpError::WouldBlock)) => {}
                Err(error) => panic!("peer read failed: {error:?}"),
            }
            assert!(
                Instant::now() < message_deadline,
                "peer did not receive the block synchronization request"
            );
            std::thread::yield_now();
        };

        assert_eq!(received.len(), 1);
        assert_eq!(
            received[0].decode_get_blocks().unwrap().block_ids,
            requested_ids
        );

        // Respond over the same established TCP connection with bounded block
        // bodies, then decode and verify the received wire payload at the client.
        let block_bodies = crate::p2p_blocks::BlocksPayload {
            blocks: vec![([42; 32], vec![1, 2, 3, 4]), ([43; 32], vec![5, 6, 7, 8])],
        };
        let response = PeerMessage::blocks(&block_bodies, 256).unwrap();
        inbound.queue_message(inbound_id, &response).unwrap();

        let response_deadline = Instant::now() + Duration::from_secs(2);
        let received_response = loop {
            let _ = inbound.flush_peer_once(inbound_id);
            match outbound.read_peer_once(outbound_id) {
                Ok(messages) if !messages.is_empty() => break messages,
                Ok(_) | Err(PeerRuntimeError::Tcp(PeerTcpError::WouldBlock)) => {}
                Err(error) => panic!("block response read failed: {error:?}"),
            }
            assert!(
                Instant::now() < response_deadline,
                "peer did not receive the block bodies"
            );
            std::thread::yield_now();
        };
        assert_eq!(received_response.len(), 1);
        assert_eq!(
            received_response[0].decode_blocks(256, 128).unwrap(),
            block_bodies
        );

        outbound.disconnect(outbound_id);
        inbound.disconnect(inbound_id);
    }
    #[test]
    fn inbound_batch_accepts_only_available_slots_and_resumes_after_disconnect() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), true)
                .unwrap();
        let address = listener.local_addr().unwrap();
        let first_client = TcpStream::connect(address).unwrap();
        let second_client = TcpStream::connect(address).unwrap();
        let mut runtime = PeerTcpRuntime::new(7, 1, 256, 256).unwrap();

        let first_report =
            runtime.accept_inbound_batch(&listener, [connection(11), connection(12)]);
        assert_eq!(first_report.accepted.len(), 1);
        assert!(first_report.failed.is_empty());
        assert_eq!(runtime.len(), 1);
        let first_id = first_report.accepted[0];
        assert_eq!(
            runtime.peer_manager().direction(first_id),
            Some(PeerDirection::Inbound)
        );

        // A full peer table must not admit another queued socket.
        let full_report = runtime.accept_inbound_batch(&listener, [connection(13)]);
        assert!(full_report.accepted.is_empty());
        assert!(full_report.failed.is_empty());
        assert_eq!(runtime.len(), 1);

        assert!(runtime.disconnect(first_id));
        let second_report = runtime.accept_inbound_batch(&listener, [connection(14)]);
        assert_eq!(second_report.accepted.len(), 1);
        assert!(second_report.failed.is_empty());
        assert_eq!(runtime.len(), 1);

        // Both client handles stay alive until their respective sockets have
        // been accepted and registered.
        drop(first_client);
        drop(second_client);
    }

    #[test]
    fn tcp_runtime_enforces_caller_supplied_aggregate_peer_limit() {
        let limits = NodeResourceLimits {
            peer_connections: 1,
            queued_bytes: usize::MAX,
            outstanding_requests: usize::MAX,
            validation_units: usize::MAX,
            block_storage_bytes: usize::MAX,
            mining_cpu_millis: usize::MAX,
        };
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), true)
                .unwrap();
        let first_client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let second_client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut runtime = PeerTcpRuntime::new_with_resource_budget(
            7,
            3,
            256,
            256,
            crate::node_resource_budget::NodeResourceBudget::new(limits),
        )
        .unwrap();

        let first = runtime.accept_inbound_batch(&listener, [connection(11)]);
        assert_eq!(first.accepted.len(), 1);
        assert_eq!(runtime.resource_usage().peer_connections, 1);

        let second = runtime.accept_inbound_batch(&listener, [connection(12)]);
        assert!(second.accepted.is_empty());
        assert_eq!(runtime.resource_usage().peer_connections, 1);

        assert!(runtime.disconnect(first.accepted[0]));
        assert_eq!(runtime.resource_usage().peer_connections, 0);
        let third = runtime.accept_inbound_batch(&listener, [connection(13)]);
        assert_eq!(third.accepted.len(), 1);
        assert_eq!(runtime.resource_usage().peer_connections, 1);
        drop((first_client, second_client));
    }

    #[test]
    fn tcp_runtime_rejects_handshake_when_aggregate_queue_budget_is_exhausted() {
        let limits = NodeResourceLimits {
            peer_connections: 2,
            queued_bytes: 1,
            outstanding_requests: usize::MAX,
            validation_units: usize::MAX,
            block_storage_bytes: usize::MAX,
            mining_cpu_millis: usize::MAX,
        };
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), true)
                .unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, address) = listener.accept().unwrap();
        let mut runtime = PeerTcpRuntime::new_with_resource_budget(
            7, 2, 256, 256, NodeResourceBudget::new(limits),
        ).unwrap();

        assert!(runtime.add_stream(
            server, connection(11), PeerDirection::Inbound, address,
        ).is_err());
        assert!(runtime.is_empty());
        assert_eq!(runtime.resource_usage().peer_connections, 0);
        assert_eq!(runtime.resource_usage().queued_bytes, 0);
        drop(client);
    }

    #[test]
    fn total_queued_output_bytes_sums_registered_peer_queues() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), true)
                .unwrap();
        let mut runtime = PeerTcpRuntime::new(7, 2, 256, 256).unwrap();
        let first_client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (first_stream, first_address) = listener.accept().unwrap();
        let first_id = runtime
            .add_stream(
                first_stream,
                connection(11),
                PeerDirection::Inbound,
                first_address,
            )
            .unwrap();
        let second_client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (second_stream, second_address) = listener.accept().unwrap();
        let second_id = runtime
            .add_stream(
                second_stream,
                connection(12),
                PeerDirection::Inbound,
                second_address,
            )
            .unwrap();

        let expected = runtime.peer_manager().get(first_id).unwrap().queued_bytes()
            + runtime
                .peer_manager()
                .get(second_id)
                .unwrap()
                .queued_bytes();
        assert_eq!(runtime.total_queued_output_bytes(), Some(expected));
        assert!(expected > 0);

        runtime.disconnect(first_id);
        assert_eq!(
            runtime.total_queued_output_bytes(),
            Some(
                runtime
                    .peer_manager()
                    .get(second_id)
                    .unwrap()
                    .queued_bytes()
            )
        );
        drop((first_client, second_client));
    }

    #[test]
    fn bounded_io_poll_rotates_across_all_peers() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), false)
                .unwrap();
        let mut runtime = PeerTcpRuntime::new(7, 2, 256, 256).unwrap();

        let first_client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (first_stream, first_address) = listener.accept().unwrap();
        first_stream.set_nonblocking(true).unwrap();
        let first_id = runtime
            .add_stream(
                first_stream,
                connection(11),
                PeerDirection::Inbound,
                first_address,
            )
            .unwrap();

        let second_client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (second_stream, second_address) = listener.accept().unwrap();
        second_stream.set_nonblocking(true).unwrap();
        let second_id = runtime
            .add_stream(
                second_stream,
                connection(12),
                PeerDirection::Inbound,
                second_address,
            )
            .unwrap();

        let first_poll = runtime.poll_io_once(1);
        assert_eq!(first_poll.written.len(), 1);
        assert_eq!(first_poll.written[0].0, first_id);
        assert!(first_poll.written[0].1 > 0);

        let paused_poll = runtime.poll_io_once(0);
        assert!(paused_poll.received.is_empty());
        assert!(paused_poll.written.is_empty());
        assert!(paused_poll.read_would_block.is_empty());

        let second_poll = runtime.poll_io_once(1);
        assert_eq!(second_poll.written.len(), 1);
        assert_eq!(second_poll.written[0].0, second_id);
        assert!(second_poll.written[0].1 > 0);

        runtime.disconnect(first_id);
        runtime.disconnect(second_id);
        drop((first_client, second_client));
    }

    #[test]
    fn inbound_batch_stops_cleanly_when_listener_would_block() {
        let listener =
            PeerTcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), true)
                .unwrap();
        let mut runtime = PeerTcpRuntime::new(7, 2, 256, 256).unwrap();

        let report = runtime.accept_inbound_batch(&listener, [connection(11), connection(12)]);

        assert!(report.accepted.is_empty());
        assert!(report.failed.is_empty());
        assert!(runtime.is_empty());
    }

    #[test]
    fn outbound_batch_is_bounded_skips_duplicates_and_reports_failures() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let reachable = listener.local_addr().unwrap();
        let refused_listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let refused = refused_listener.local_addr().unwrap();
        drop(refused_listener);

        let mut runtime = PeerTcpRuntime::new(7, 4, 256, 256).unwrap();
        let report = runtime.connect_outbound_batch(
            [
                (reachable, connection(11)),
                (reachable, connection(12)),
                (refused, connection(13)),
            ],
            Duration::from_millis(100),
            2,
        );

        assert_eq!(report.attempted, 2);
        assert_eq!(report.connected.len(), 1);
        assert_eq!(report.connected[0].0, reachable);
        assert_eq!(report.skipped_duplicates, vec![reachable]);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].0, refused);
        assert_eq!(runtime.len(), 1);
        drop(listener);
    }
}
