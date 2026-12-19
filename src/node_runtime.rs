//! Top-level node service joining peer I/O, consensus chainstate, and mempool.
//!
//! This is an integration boundary, not a daemon or a complete network
//! configuration. The caller must open chainstate using trusted, frozen
//! network parameters and drive the TCP runtime from its event loop.

use crate::block::BlockEncodingLimits;
use crate::block_sync::{BlockBatchRequest, BlockDownloadLimits};
use crate::mempool::{Mempool, MempoolError};
use crate::node_chainstate::NodeChainstate;
use crate::p2p_message::PeerMessage;
use crate::p2p_peer::PeerConnectionState;
use crate::p2p_runtime::{PeerRuntimeError, PeerTcpRuntime};
use crate::pow_engine::PowEngine;
use crate::transaction::Transaction;
use crate::transaction_hash::TransactionEncodingLimits;
use std::time::Instant;

/// Failures while dispatching a peer's block response into node services.
#[derive(Debug)]
pub enum NodeRuntimeError {
    Peer(PeerRuntimeError),
    UnknownPeer,
    PeerNotEstablished,
    Admission(crate::p2p_sync_admission::BatchAdmissionError),
    TransactionAdmission(MempoolError),
}

/// The in-process integration point for the network-facing node services.
///
/// Owns one proof-of-work engine, recovered chainstate, transaction pool, and
/// TCP peer runtime. It intentionally does not choose genesis data, consensus
/// parameters, storage paths, or a process/event-loop policy.
pub struct NodeRuntime<E: PowEngine> {
    engine: E,
    chainstate: NodeChainstate,
    mempool: Mempool,
    peers: PeerTcpRuntime,
}

impl<E: PowEngine> NodeRuntime<E> {
    pub fn new(
        engine: E,
        chainstate: NodeChainstate,
        mempool: Mempool,
        peers: PeerTcpRuntime,
    ) -> Self {
        Self {
            engine,
            chainstate,
            mempool,
            peers,
        }
    }

    /// Decode a request-bound Blocks response, validate and durably admit each
    /// block in request order, and reconcile the mempool after every commit.
    ///
    /// Only an established peer may supply application data. The caller
    /// supplies the block-ID derivation because it depends on the network's
    /// configured proof-of-work key schedule. A failed later block does not
    /// roll back earlier durable admissions; the pool is reconciled after each
    /// successful one by the admission layer.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_peer_blocks<F>(
        &mut self,
        peer_id: u64,
        request: &BlockBatchRequest,
        message: &PeerMessage,
        response_byte_limit: usize,
        block_limits: BlockEncodingLimits,
        download_limits: BlockDownloadLimits,
        transaction_limits: TransactionEncodingLimits,
        adjusted_time: u64,
        block_id: F,
    ) -> Result<
        (
            Vec<crate::p2p_sync_admission::BlockAdmission>,
            Vec<[u8; 32]>,
        ),
        NodeRuntimeError,
    >
    where
        F: Fn(&crate::block::Block) -> crate::pow::Hash256,
    {
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }

        let blocks = self
            .peers
            .decode_blocks_response(
                peer_id,
                request,
                message,
                response_byte_limit,
                block_limits,
                download_limits,
                block_id,
            )
            .map_err(NodeRuntimeError::Peer)?;
        let decoded = self
            .peers
            .decode_block_transactions(peer_id, &blocks, transaction_limits)
            .map_err(NodeRuntimeError::Peer)?;

        crate::p2p_sync_admission::admit_decoded_batch_with_mempool(
            &mut self.chainstate,
            &self.engine,
            &blocks,
            &decoded,
            adjusted_time,
            &mut self.mempool,
        )
        .map_err(NodeRuntimeError::Admission)
    }

    /// Admit a decoded transaction received from an established peer.
    ///
    /// Wire decoding, message-size enforcement, and peer-level rate limiting
    /// must happen before this method. Transaction validity, fees, conflicts,
    /// and active-chain binding are derived by the mempool from chainstate.
    /// This method does not relay the transaction to other peers.
    pub fn admit_peer_transaction(
        &mut self,
        peer_id: u64,
        transaction: Transaction,
    ) -> Result<[u8; 32], NodeRuntimeError> {
        let peer = self
            .peers
            .peer_manager()
            .get(peer_id)
            .ok_or(NodeRuntimeError::UnknownPeer)?;
        if peer.state() != PeerConnectionState::Established {
            return Err(NodeRuntimeError::PeerNotEstablished);
        }

        self.mempool
            .admit(&self.chainstate, transaction)
            .map_err(NodeRuntimeError::TransactionAdmission)
    }

    /// Expire stale peers and close their underlying sockets.
    pub fn expire_peers(
        &mut self,
        now: Instant,
        handshake_timeout: std::time::Duration,
        idle_timeout: std::time::Duration,
    ) -> Vec<u64> {
        self.peers
            .expire_peers(now, handshake_timeout, idle_timeout)
    }

    pub fn chainstate(&self) -> &NodeChainstate {
        &self.chainstate
    }

    pub fn mempool(&self) -> &Mempool {
        &self.mempool
    }

    pub fn mempool_mut(&mut self) -> &mut Mempool {
        &mut self.mempool
    }

    pub fn peers(&self) -> &PeerTcpRuntime {
        &self.peers
    }

    pub fn peers_mut(&mut self) -> &mut PeerTcpRuntime {
        &mut self.peers
    }
}
