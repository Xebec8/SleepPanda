//! Node-owned validated chainstate orchestration.
//!
//! This facade owns the block store, journal location, validated branch index,
//! active UTXO set, and active tip. It can only be constructed by replaying a
//! durable journal checkpoint through the caller's trusted consensus validator.
//! Candidate acceptance persists the immutable block body before committing the
//! journal transition, and requires the candidate to extend the active tip.
//!
//! This is not yet a complete node: networking, mempool, template construction,
//! fork-choice/reorganization execution, and concrete network genesis
//! configuration remain outside this module.

use std::convert::Infallible;
use std::path::{Path, PathBuf};

use crate::block::BlockEncodingLimits;
use crate::block_index::{BranchBlockIndex, IndexedBlock};
use crate::block_recovery::{recover_validated_chainstate_from_journal, BlockRecoveryError};
use crate::block_store::BlockStore;
use crate::block_validation::{
    validate_store_and_commit_block, BlockValidationError, BlockValidationParams, ConnectedBlock,
};
use crate::header::BlockHeader;
use crate::pow_engine::PowEngine;
use crate::signing::NETWORK_ID_LENGTH;
use crate::transaction::Transaction;
use crate::utxo::{BlockUndo, UtxoSet};

/// Trusted, network-specific inputs for opening a node chainstate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeChainstateConfig {
    /// Hash of the independently specified genesis block.
    pub genesis_block_hash: [u8; 32],
    /// Frozen network consensus parameters.
    pub validation: BlockValidationParams,
    /// Fixed network identifier used by transaction authorization.
    pub network_id: [u8; NETWORK_ID_LENGTH],
    /// Bounded block-envelope decoding and encoding limits.
    pub block_limits: BlockEncodingLimits,
}

/// Errors while recovering or advancing node-owned chainstate.
#[derive(Debug)]
pub enum NodeChainstateError<E> {
    Recovery(BlockRecoveryError<E>),
    Validation(BlockValidationError),
    CandidateDoesNotExtendActiveTip,
    ActiveTipMissingAfterCommit,
}

/// Owns one recovered active chainstate and its persistence endpoints.
pub struct NodeChainstate {
    block_store: BlockStore,
    journal_path: PathBuf,
    config: NodeChainstateConfig,
    index: BranchBlockIndex,
    active_tip: IndexedBlock,
    utxos: UtxoSet,
    tip_undo: BlockUndo,
}

impl NodeChainstate {
    /// Open chainstate only after full replay agrees with the durable checkpoint.
    ///
    /// The callback must perform complete contextual consensus validation for
    /// each stored block, including genesis validation when applicable, and
    /// apply exactly one block transition to staged_utxos.
    pub fn recover<E, F>(
        block_store: BlockStore,
        journal_path: impl AsRef<Path>,
        config: NodeChainstateConfig,
        trusted_pre_genesis_utxos: &UtxoSet,
        validate_and_apply: F,
    ) -> Result<Self, NodeChainstateError<E>>
    where
        F: FnMut(
            &[u8; 32],
            &crate::block::Block,
            &[Transaction],
            &mut UtxoSet,
            Option<&IndexedBlock>,
        ) -> Result<(IndexedBlock, BlockUndo), E>,
    {
        let journal_path = journal_path.as_ref().to_path_buf();
        let recovered = recover_validated_chainstate_from_journal(
            &block_store,
            &journal_path,
            &config.genesis_block_hash,
            config.block_limits,
            config.validation.transaction_limits,
            trusted_pre_genesis_utxos,
            validate_and_apply,
        )
        .map_err(NodeChainstateError::Recovery)?;

        Ok(Self {
            block_store,
            journal_path,
            config,
            index: recovered.index,
            active_tip: recovered.active_tip,
            utxos: recovered.utxos,
            tip_undo: recovered.tip_undo,
        })
    }

    /// Accept and durably commit a block extending the currently active tip.
    ///
    /// Side-branch storage and reorganization are deliberately separate APIs;
    /// this method will not silently move the active chain to a competing parent.
    pub fn accept_block<E: PowEngine>(
        &mut self,
        engine: &E,
        header: &BlockHeader,
        transactions: &[Transaction],
        adjusted_time: u64,
    ) -> Result<(ConnectedBlock, u64), NodeChainstateError<Infallible>> {
        if header.previous_block_hash != self.active_tip.hash {
            return Err(NodeChainstateError::CandidateDoesNotExtendActiveTip);
        }

        let (connected, sequence) = validate_store_and_commit_block(
            engine,
            &mut self.index,
            &mut self.utxos,
            &self.block_store,
            &self.journal_path,
            header,
            transactions,
            &self.config.validation,
            adjusted_time,
            &self.config.network_id,
            self.config.block_limits,
        )
        .map_err(NodeChainstateError::Validation)?;

        self.active_tip = *self
            .index
            .get(&connected.block_hash)
            .ok_or(NodeChainstateError::ActiveTipMissingAfterCommit)?;
        self.tip_undo = connected.undo.clone();
        Ok((connected, sequence))
    }

    /// Current active tip metadata.
    pub fn active_tip(&self) -> &IndexedBlock {
        &self.active_tip
    }

    /// Read-only view of the fully validated branch index.
    pub fn index(&self) -> &BranchBlockIndex {
        &self.index
    }

    /// Read-only view of the active UTXO set.
    pub fn utxos(&self) -> &UtxoSet {
        &self.utxos
    }

    /// Undo record for the current active tip.
    pub fn tip_undo(&self) -> &BlockUndo {
        &self.tip_undo
    }
}
