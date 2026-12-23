//! Profile-bound, exclusively locked chainstate recovery for any approved network.
//!
//! Unlike the Regtest convenience wrapper, this API leaves network-specific
//! genesis UTXO policy to an explicit validator while enforcing profile
//! identity, genesis bytes, proof of work, consensus parameters, and recovery
//! limits in the shared chainstate recovery path.

use crate::block_store::{BlockStore, BlockStoreIoError, BlockStoreRecoveryLimits};
use crate::node_chainstate::{
    ApprovedProfileChainstateRecoveryError, NodeChainstate, NodeChainstateConfig,
    NodeChainstateProfileConfigError, RecoveryConsensusError,
};
use crate::pow_engine::PowEngine;
use crate::utxo::{BlockUndo, UtxoSet};
use crate::block_index::IndexedBlock;
use crate::block::Block;
use std::path::Path;

/// Chainstate and its exclusive data-directory lock, owned as one lifetime unit.
pub struct LockedApprovedProfileChainstate {
    data_dir_lock: crate::node_data_dir::NodeDataDirLock,
    pub chainstate: NodeChainstate,
}

impl LockedApprovedProfileChainstate {
    /// Transfer the lock alongside the recovered chainstate into a node runtime.
    pub fn into_parts(self) -> (crate::node_data_dir::NodeDataDirLock, NodeChainstate) {
        (self.data_dir_lock, self.chainstate)
    }
}

/// Preserve compatibility with the Regtest recovery wrapper while allowing
/// NodeRuntime to own the network-generic locked recovery result.
impl From<crate::genesis_validation::LockedApprovedRegtestChainstate>
    for LockedApprovedProfileChainstate
{
    fn from(recovered: crate::genesis_validation::LockedApprovedRegtestChainstate) -> Self {
        let (data_dir_lock, chainstate) = recovered.into_parts();
        Self {
            data_dir_lock,
            chainstate,
        }
    }
}

/// Errors from approved-profile recovery before a network service is started.
#[derive(Debug)]
pub enum LockedApprovedProfileRecoveryError<E> {
    Profile(NodeChainstateProfileConfigError),
    DataDirectory(std::io::Error),
    BlockStore(BlockStoreIoError),
    Recovery(ApprovedProfileChainstateRecoveryError<RecoveryConsensusError<E>>),
}

/// Admit a profile, compare independent trust anchors, lock storage, and replay
/// chainstate using that profile's exact consensus and resource parameters.
///
/// The genesis callback is deliberately explicit: each network must validate
/// its own genesis UTXO transition. Profile admission independently checks the
/// canonical genesis header/transaction, block identifier, and genesis PoW.
/// No listener or network socket is opened by this function.
#[allow(clippy::too_many_arguments)]
pub fn recover_locked_approved_profile_chainstate<E, P, G>(
    data_directory: impl AsRef<Path>,
    profile_json: &[u8],
    trusted_network_id: [u8; crate::signing::NETWORK_ID_LENGTH],
    trusted_genesis_block_hash: [u8; 32],
    adjusted_time: u64,
    recovery_limits: BlockStoreRecoveryLimits,
    pre_genesis_utxos: &UtxoSet,
    engine: &P,
    validate_genesis: G,
) -> Result<LockedApprovedProfileChainstate, LockedApprovedProfileRecoveryError<E>>
where
    P: PowEngine,
    G: FnMut(
        &[u8; 32],
        &Block,
        &[crate::transaction::Transaction],
        &mut UtxoSet,
    ) -> Result<(IndexedBlock, BlockUndo), E>,
{
    let config = NodeChainstateConfig::from_approved_profile_json(
        profile_json,
        trusted_network_id,
        trusted_genesis_block_hash,
        recovery_limits,
    )
    .map_err(LockedApprovedProfileRecoveryError::Profile)?;

    let data_directory = data_directory.as_ref();
    let data_dir_lock = crate::node_data_dir::NodeDataDirLock::acquire(data_directory)
        .map_err(LockedApprovedProfileRecoveryError::DataDirectory)?;
    let block_store = BlockStore::open_existing(data_directory.join("blocks"))
        .map_err(LockedApprovedProfileRecoveryError::BlockStore)?;
    let chainstate = NodeChainstate::recover_with_approved_profile_consensus(
        block_store,
        data_directory.join("chainstate.wal"),
        config,
        profile_json,
        pre_genesis_utxos,
        engine,
        adjusted_time,
        validate_genesis,
    )
    .map_err(LockedApprovedProfileRecoveryError::Recovery)?;

    Ok(LockedApprovedProfileChainstate {
        data_dir_lock,
        chainstate,
    })
}
