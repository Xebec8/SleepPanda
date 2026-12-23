//! Node-owned validated chainstate orchestration.
//!
//! This facade owns the block store, journal location, validated branch index,
//! active UTXO set, and active tip. It can only be constructed by replaying a
//! durable journal checkpoint through the caller's trusted consensus validator.
//! Candidate acceptance persists the immutable block body before committing the
//! journal transition, and requires the candidate to extend the active tip.
//!
//! This is not yet a complete node: networking, mempool, template construction,
//! peer networking, mempool orchestration, template construction, and
//! concrete network genesis configuration remain outside this module.

use std::convert::Infallible;
use std::path::{Path, PathBuf};

use crate::block::{Block, BlockEncodingLimits};
use crate::block_index::{BranchBlockIndex, IndexedBlock};
use crate::block_recovery::{
    recover_validated_chainstate_from_journal_with_recovery_limits, BlockRecoveryError,
};
use crate::block_store::{BlockStore, BlockStoreRecoveryLimits};
use crate::block_validation::{
    validate_and_connect_block_with_timestamp_params, validate_store_and_commit_block_with_timestamp_params, BlockValidationError,
    BlockValidationParams, ConnectedBlock,
};
use crate::header::BlockHeader;
use crate::network_profile_limits::{ProfileResourceLimitError, ProfileResourceLimits, ProfileTimestampParams};
use crate::pow_engine::PowEngine;
use crate::reorganization::{
    plan_reorganization, select_and_plan_reorganization, select_best_indexed_tip,
    stage_and_commit_from_journal, stage_reorganization, ReorganizationCommitError,
    ReorganizationPlan, ReorganizationPlanError, ReorganizationStageError,
};
use crate::signing::NETWORK_ID_LENGTH;
use crate::transaction::Transaction;
use crate::utxo::{BlockUndo, UtxoSet};
use crate::utxo_store::UtxoStoreError;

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
    /// Aggregate block count and encoded-byte budgets during startup replay.
    pub block_store_recovery_limits: BlockStoreRecoveryLimits,
}

/// Failure while admitting a profile and applying its runtime resource ceilings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeChainstateProfileConfigError {
    Profile(crate::network_profile_limits::ApprovedProfileResourceLimitError),
    Runtime(ProfileResourceLimitError),
    NetworkIdMismatch,
    GenesisBlockHashMismatch,
}

impl NodeChainstateConfig {
    /// Build a complete chainstate configuration from an admitted profile,
    /// but only when its identity matches independently supplied trust anchors.
    ///
    /// The profile supplies consensus and resource parameters; it does not
    /// supply its own authority. Callers must obtain both anchors from a
    /// separately trusted deployment configuration.
    pub fn from_approved_profile_json(
        profile_json: &[u8],
        trusted_network_id: [u8; NETWORK_ID_LENGTH],
        trusted_genesis_block_hash: [u8; 32],
        block_store_recovery_limits: BlockStoreRecoveryLimits,
    ) -> Result<Self, NodeChainstateProfileConfigError> {
        let profile =
            crate::network_profile_limits::approved_profile_runtime_config_from_json(profile_json)
                .map_err(NodeChainstateProfileConfigError::Profile)?;

        if trusted_network_id != profile.network_id {
            return Err(NodeChainstateProfileConfigError::NetworkIdMismatch);
        }
        if trusted_genesis_block_hash != profile.genesis_block_hash {
            return Err(NodeChainstateProfileConfigError::GenesisBlockHashMismatch);
        }

        let (block_limits, transaction_limits) = profile
            .resource_limits
            .runtime_limits()
            .map_err(NodeChainstateProfileConfigError::Runtime)?;
        let mut validation = BlockValidationParams {
            network_pow_limit: profile.difficulty.network_pow_limit,
            retarget_interval: profile.difficulty.retarget_interval,
            target_timespan_seconds: profile.difficulty.target_timespan_seconds,
            max_timespan_factor: profile.difficulty.max_timespan_factor,
            max_coinbase_transaction_bytes: 0,
            transaction_limits,
        };
        profile
            .resource_limits
            .apply_to_validation_params(&mut validation)
            .map_err(NodeChainstateProfileConfigError::Runtime)?;

        Ok(Self {
            genesis_block_hash: trusted_genesis_block_hash,
            validation,
            network_id: trusted_network_id,
            block_limits,
            block_store_recovery_limits,
        })
    }

    /// Admit a complete approved profile envelope and atomically apply its
    /// resource ceilings and difficulty parameters to runtime validation.
    /// Draft profiles cannot use this production configuration path.
    pub fn apply_approved_profile_json(
        &mut self,
        profile_json: &[u8],
    ) -> Result<(), NodeChainstateProfileConfigError> {
        let profile = crate::network_profile_limits::approved_profile_runtime_config_from_json(
            profile_json,
        )
        .map_err(NodeChainstateProfileConfigError::Profile)?;

        if self.network_id != profile.network_id {
            return Err(NodeChainstateProfileConfigError::NetworkIdMismatch);
        }
        if self.genesis_block_hash != profile.genesis_block_hash {
            return Err(NodeChainstateProfileConfigError::GenesisBlockHashMismatch);
        }

        let mut validation = self.validation;
        validation.network_pow_limit = profile.difficulty.network_pow_limit;
        validation.retarget_interval = profile.difficulty.retarget_interval;
        validation.target_timespan_seconds = profile.difficulty.target_timespan_seconds;
        validation.max_timespan_factor = profile.difficulty.max_timespan_factor;

        let (block_limits, _) = profile.resource_limits.runtime_limits()
            .map_err(NodeChainstateProfileConfigError::Runtime)?;
        profile.resource_limits.apply_to_validation_params(&mut validation)
            .map_err(NodeChainstateProfileConfigError::Runtime)?;

        self.validation = validation;
        self.block_limits = block_limits;
        Ok(())
    }

    /// Apply resource ceilings from a separately validated network profile.
    ///
    /// This updates both block-envelope limits and transaction/coinbase
    /// validation limits as one operation. The caller remains responsible for
    /// rejecting draft or unresolved profiles before supplying these values.
    pub fn apply_profile_resource_limits(
        &mut self,
        limits: ProfileResourceLimits,
    ) -> Result<(), ProfileResourceLimitError> {
        let (block_limits, _) = limits.runtime_limits()?;
        let mut validation = self.validation;
        limits.apply_to_validation_params(&mut validation)?;

        self.block_limits = block_limits;
        self.validation = validation;
        Ok(())
    }
}

/// Failure while admitting a profile-bound chainstate recovery request.
#[derive(Debug)]
pub enum ApprovedProfileChainstateRecoveryError<E> {
    ProfileConfig(NodeChainstateProfileConfigError),
    Recovery(NodeChainstateError<E>),
}

/// Errors while recovering or advancing node-owned chainstate.
#[derive(Debug)]
pub enum NodeChainstateError<E> {
    Recovery(BlockRecoveryError<E>),
    Validation(BlockValidationError),
    CandidateDoesNotExtendActiveTip,
    DecodedBatchLengthMismatch {
        block_count: usize,
        transaction_batch_count: usize,
    },
    ActiveTipMissingAfterCommit,
    Reorganization(ReorganizationCommitError<UtxoStoreError, ReorganizationBlockError>),
    ReorganizationStoreLock(crate::block_store::BlockStoreIoError),
    SideBranchStage(ReorganizationStageError<UtxoStoreError, ReorganizationBlockError>),
    SideBranchStoreLock(crate::block_store::BlockStoreIoError),
}

/// Errors while loading and validating blocks on a replacement branch.
#[derive(Debug)]
pub enum ReorganizationBlockError {
    BlockStore(crate::block_store::BlockStoreIoError),
    Validation(BlockValidationError),
    MissingParent,
    EmptyTransactionList,
    TransactionDecode(crate::transaction::TransactionError),
    SubsidyIssuanceOverflow,
    IndexedMetadataMismatch,
}

/// Failure while applying production consensus rules during recovery.
#[derive(Debug)]
pub enum RecoveryConsensusError<E> {
    Genesis(E),
    GenesisPow,
    ProfileGenesisMismatch,
    Block(BlockValidationError),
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
    timestamp_params: ProfileTimestampParams,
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
            &BranchBlockIndex,
            &mut UtxoSet,
            Option<&IndexedBlock>,
        ) -> Result<(IndexedBlock, BlockUndo), E>,
    {
        let journal_path = journal_path.as_ref().to_path_buf();
        let recovered = recover_validated_chainstate_from_journal_with_recovery_limits(
            &block_store,
            &journal_path,
            &config.genesis_block_hash,
            config.block_limits,
            config.block_store_recovery_limits,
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
            timestamp_params: ProfileTimestampParams {
                median_time_past_window_blocks: crate::timestamp::MEDIAN_TIME_PAST_WINDOW,
                future_time_allowance_seconds: crate::timestamp::MAX_FUTURE_BLOCK_TIME_SECONDS,
            },
        })
    }

    /// Admit an approved profile, bind its identity and resource ceilings to
    /// the supplied network configuration, then replay chainstate using that
    /// exact configuration. This is the profile-gated recovery entry point.
    pub fn recover_with_approved_profile_json<E, F>(
        block_store: BlockStore,
        journal_path: impl AsRef<Path>,
        config: NodeChainstateConfig,
        profile_json: &[u8],
        trusted_pre_genesis_utxos: &UtxoSet,
        validate_and_apply: F,
    ) -> Result<Self, ApprovedProfileChainstateRecoveryError<E>>
    where
        F: FnMut(
            &[u8; 32],
            &crate::block::Block,
            &[Transaction],
            &BranchBlockIndex,
            &mut UtxoSet,
            Option<&IndexedBlock>,
        ) -> Result<(IndexedBlock, BlockUndo), E>,
    {
        let profile = crate::network_profile_limits::approved_profile_runtime_config_from_json(profile_json)
            .map_err(|error| ApprovedProfileChainstateRecoveryError::ProfileConfig(
                NodeChainstateProfileConfigError::Profile(error),
            ))?;
        let config = NodeChainstateConfig::from_approved_profile_json(
            profile_json,
            config.network_id,
            config.genesis_block_hash,
            config.block_store_recovery_limits,
        )
        .map_err(ApprovedProfileChainstateRecoveryError::ProfileConfig)?;
        let mut recovered = Self::recover(
            block_store,
            journal_path,
            config,
            trusted_pre_genesis_utxos,
            validate_and_apply,
        )
        .map_err(ApprovedProfileChainstateRecoveryError::Recovery)?;
        recovered.timestamp_params = profile.timestamps;
        Ok(recovered)
    }

    /// Admit an approved profile and use its timestamp policy throughout
    /// consensus validation of persisted blocks during journal replay.
    #[allow(clippy::too_many_arguments)]
    pub fn recover_with_approved_profile_consensus<E, P, G>(
        block_store: BlockStore,
        journal_path: impl AsRef<Path>,
        config: NodeChainstateConfig,
        profile_json: &[u8],
        trusted_pre_genesis_utxos: &UtxoSet,
        engine: &P,
        adjusted_time: u64,
        mut validate_genesis: G,
    ) -> Result<Self, ApprovedProfileChainstateRecoveryError<RecoveryConsensusError<E>>>
    where
        P: PowEngine,
        G: FnMut(
            &[u8; 32],
            &Block,
            &[Transaction],
            &mut UtxoSet,
        ) -> Result<(IndexedBlock, BlockUndo), E>,
    {
        let profile = crate::network_profile_limits::approved_profile_runtime_config_from_json(
            profile_json,
        )
        .map_err(|error| ApprovedProfileChainstateRecoveryError::ProfileConfig(
            NodeChainstateProfileConfigError::Profile(error),
        ))?;
        let config = NodeChainstateConfig::from_approved_profile_json(
            profile_json,
            config.network_id,
            config.genesis_block_hash,
            config.block_store_recovery_limits,
        )
        .map_err(ApprovedProfileChainstateRecoveryError::ProfileConfig)?;

        let genesis_data = profile.genesis;
        let expected_genesis_hash = profile.genesis_block_hash;
        let profile_network_id = profile.network_id;
        let profile_pow_limit = profile.difficulty.network_pow_limit;
        let transaction_limits = config.validation.transaction_limits;

        Self::recover_with_consensus_and_timestamp_params::<E, P, _>(
            block_store,
            journal_path,
            config,
            trusted_pre_genesis_utxos,
            engine,
            adjusted_time,
            profile.timestamps,
            move |block_id, block, transactions, staged_utxos| {
                if *block_id != expected_genesis_hash
                    || block.header.serialize() != genesis_data.serialized_header
                    || transactions.len() != 1
                {
                    return Err(RecoveryConsensusError::ProfileGenesisMismatch);
                }
                let transaction = &transactions[0];
                let serialized = transaction.serialize()
                    .map_err(|_| RecoveryConsensusError::ProfileGenesisMismatch)?;
                let txid = crate::transaction_hash::transaction_id(transaction, transaction_limits)
                    .map_err(|_| RecoveryConsensusError::ProfileGenesisMismatch)?;
                if serialized != genesis_data.serialized_transaction
                    || txid != genesis_data.transaction_id
                {
                    return Err(RecoveryConsensusError::ProfileGenesisMismatch);
                }

                // Bind genesis proof-of-work to the admitted profile rather than
                // relying solely on a network-specific callback to check it.
                const GENESIS_KEY_DOMAIN: &[u8] = b"SleepPanda/RandomX/genesis-key/v1\0";
                let genesis_key: crate::pow::Hash256 = <sha2::Sha256 as sha2::Digest>::digest(
                    [GENESIS_KEY_DOMAIN, profile_network_id.as_slice()].concat(),
                ).into();
                if !crate::pow::is_valid_target(
                    &block.header.target,
                    &profile_pow_limit,
                ) {
                    return Err(RecoveryConsensusError::ProfileGenesisMismatch);
                }
                let digest = engine.hash(&genesis_key, &block.header.serialize())
                    .map_err(|_| RecoveryConsensusError::GenesisPow)?;
                if digest != expected_genesis_hash
                    || !crate::pow::hash_meets_target(
                        &digest,
                        &block.header.target,
                        &profile_pow_limit,
                    )
                {
                    return Err(RecoveryConsensusError::ProfileGenesisMismatch);
                }

                validate_genesis(block_id, block, transactions, staged_utxos)
                    .map_err(RecoveryConsensusError::Genesis)
            },
        )
        .map_err(ApprovedProfileChainstateRecoveryError::Recovery)
    }

    /// Recover using the production contextual validator for every non-genesis block.
    ///
    /// Genesis is a network trust anchor and must be checked by the caller's
    /// dedicated genesis validator. Every descendant is checked with the same
    /// RandomX, difficulty, timestamp, Merkle, transaction and UTXO transition
    /// path used for live block acceptance.
    #[allow(clippy::too_many_arguments)]
    pub fn recover_with_consensus<E, P, G>(
        block_store: BlockStore,
        journal_path: impl AsRef<Path>,
        config: NodeChainstateConfig,
        trusted_pre_genesis_utxos: &UtxoSet,
        engine: &P,
        adjusted_time: u64,
        mut validate_genesis: G,
    ) -> Result<Self, NodeChainstateError<RecoveryConsensusError<E>>>
    where
        P: PowEngine,
        G: FnMut(
            &[u8; 32],
            &Block,
            &[Transaction],
            &mut UtxoSet,
        ) -> Result<(IndexedBlock, BlockUndo), E>,
    {
        Self::recover_with_consensus_and_timestamp_params(
            block_store,
            journal_path,
            config,
            trusted_pre_genesis_utxos,
            engine,
            adjusted_time,
            ProfileTimestampParams {
                median_time_past_window_blocks: crate::timestamp::MEDIAN_TIME_PAST_WINDOW,
                future_time_allowance_seconds: crate::timestamp::MAX_FUTURE_BLOCK_TIME_SECONDS,
            },
            move |id, block, transactions, staged_utxos| {
                validate_genesis(id, block, transactions, staged_utxos)
                    .map_err(RecoveryConsensusError::Genesis)
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn recover_with_consensus_and_timestamp_params<E, P, G>(
        block_store: BlockStore,
        journal_path: impl AsRef<Path>,
        config: NodeChainstateConfig,
        trusted_pre_genesis_utxos: &UtxoSet,
        engine: &P,
        adjusted_time: u64,
        timestamp_params: ProfileTimestampParams,
        mut validate_genesis: G,
        ) -> Result<Self, NodeChainstateError<RecoveryConsensusError<E>>>
    where
        P: PowEngine,
        G: FnMut(
            &[u8; 32],
            &Block,
            &[Transaction],
            &mut UtxoSet,
        ) -> Result<(IndexedBlock, BlockUndo), RecoveryConsensusError<E>>,
    {
        let mut recovered = Self::recover(
            block_store,
            journal_path,
            config,
            trusted_pre_genesis_utxos,
            |id, block, transactions, index, staged_utxos, parent| {
                if parent.is_none() {
                    return validate_genesis(id, block, transactions, staged_utxos);
                }

                let connected = validate_and_connect_block_with_timestamp_params(
                    engine,
                    index,
                    staged_utxos,
                    &block.header,
                    transactions,
                    &config.validation,
                    adjusted_time,
                    &config.network_id,
                timestamp_params.median_time_past_window_blocks,
                timestamp_params.future_time_allowance_seconds,
                )
                .map_err(RecoveryConsensusError::Block)?;

                let parent = parent.expect("checked above");
                let claimed_reward = transactions
                    .first()
                    .ok_or(RecoveryConsensusError::Block(BlockValidationError::Merkle(
                        crate::merkle::MerkleError::EmptyTransactionList,
                    )))?
                    .outputs
                    .iter()
                    .try_fold(0u128, |sum, output| {
                        sum.checked_add(u128::from(output.value)).ok_or(
                            RecoveryConsensusError::Block(
                                BlockValidationError::SubsidyIssuanceOverflow,
                            ),
                        )
                    })?;
                let subsidy_delta = claimed_reward.saturating_sub(u128::from(connected.fees));
                let cumulative_subsidy_issued = parent
                    .cumulative_subsidy_issued
                    .checked_add(subsidy_delta)
                    .ok_or(RecoveryConsensusError::Block(
                        BlockValidationError::SubsidyIssuanceOverflow,
                    ))?;

                Ok((
                    IndexedBlock {
                        hash: connected.block_hash,
                        parent_hash: block.header.previous_block_hash,
                        height: connected.height,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued,
                    },
                    connected.undo,
                ))
            },
        )
        .map_err(|error| match error {
            NodeChainstateError::Recovery(recovery) => NodeChainstateError::Recovery(recovery),
            NodeChainstateError::Validation(validation) => {
                NodeChainstateError::Validation(validation)
            }
            NodeChainstateError::CandidateDoesNotExtendActiveTip => {
                NodeChainstateError::CandidateDoesNotExtendActiveTip
            }
            NodeChainstateError::DecodedBatchLengthMismatch {
                block_count,
                transaction_batch_count,
            } => NodeChainstateError::DecodedBatchLengthMismatch {
                block_count,
                transaction_batch_count,
            },
            NodeChainstateError::ActiveTipMissingAfterCommit => {
                NodeChainstateError::ActiveTipMissingAfterCommit
            }
            NodeChainstateError::Reorganization(error) => {
                NodeChainstateError::Reorganization(error)
            }
            NodeChainstateError::ReorganizationStoreLock(error) => {
                NodeChainstateError::ReorganizationStoreLock(error)
            }
            NodeChainstateError::SideBranchStage(error) => {
                NodeChainstateError::SideBranchStage(error)
            }
            NodeChainstateError::SideBranchStoreLock(error) => {
                NodeChainstateError::SideBranchStoreLock(error)
            }
        })?;
        recovered.timestamp_params = timestamp_params;
        Ok(recovered)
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

        let (connected, sequence) = validate_store_and_commit_block_with_timestamp_params(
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
            self.config.block_store_recovery_limits.max_total_bytes,
            self.timestamp_params.median_time_past_window_blocks,
            self.timestamp_params.future_time_allowance_seconds,
        )
        .map_err(NodeChainstateError::Validation)?;

        self.active_tip = *self
            .index
            .get(&connected.block_hash)
            .ok_or(NodeChainstateError::ActiveTipMissingAfterCommit)?;
        self.tip_undo = connected.undo.clone();
        Ok((connected, sequence))
    }

    /// Validate and store a block whose parent is any already indexed branch tip.
    ///
    /// The parent branch's UTXO state is reconstructed by disconnecting the
    /// active suffix and replaying the indexed path to the requested parent.
    /// The candidate is validated against that isolated state. Only its
    /// immutable body and validated index entry are published; the active
    /// UTXOs, tip, and journal are not changed.
    pub fn accept_side_branch_block<E: PowEngine>(
        &mut self,
        engine: &E,
        header: &BlockHeader,
        transactions: &[Transaction],
        adjusted_time: u64,
    ) -> Result<ConnectedBlock, NodeChainstateError<Infallible>> {
        let parent_hash = header.previous_block_hash;
        let parent = *self.index.get(&parent_hash).ok_or_else(|| {
            NodeChainstateError::SideBranchStage(ReorganizationStageError::Plan(
                ReorganizationPlanError::Index(crate::block_index::BlockIndexError::UnknownParent),
            ))
        })?;
        let plan = plan_reorganization(&self.index, &self.active_tip.hash, &parent_hash).map_err(
            |error| NodeChainstateError::SideBranchStage(ReorganizationStageError::Plan(error)),
        )?;

        let _store_lock = self
            .block_store
            .lock_exclusive()
            .map_err(NodeChainstateError::SideBranchStoreLock)?;
        let journal_path = &self.journal_path;
        let staged = stage_reorganization(
            &self.index,
            &self.active_tip.hash,
            &parent_hash,
            &plan,
            &self.utxos,
            |hash| {
                let indexed = self.index.get(hash).ok_or(UtxoStoreError::Journal(
                    crate::utxo_store::JournalError::UndoNotFound,
                ))?;
                crate::utxo_store::ChainstateJournal::load_undo_for_tip(
                    journal_path,
                    crate::chainstate_transition::ChainTip {
                        height: indexed.height,
                        hash: indexed.hash,
                        cumulative_subsidy_issued: indexed.cumulative_subsidy_issued,
                    },
                )
            },
            |branch_utxos, hash| {
                let block = self
                    .block_store
                    .get_block(hash, self.config.block_limits)
                    .map_err(ReorganizationBlockError::BlockStore)?;
                let decoded = block
                    .transactions
                    .iter()
                    .map(|bytes| {
                        Transaction::deserialize(bytes, self.config.validation.transaction_limits)
                            .map_err(ReorganizationBlockError::TransactionDecode)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let connected = validate_and_connect_block_with_timestamp_params(
                    engine,
                    &self.index,
                    branch_utxos,
                    &block.header,
                    &decoded,
                    &self.config.validation,
                    adjusted_time,
                    &self.config.network_id,
                self.timestamp_params.median_time_past_window_blocks,
                self.timestamp_params.future_time_allowance_seconds,
                )
                .map_err(ReorganizationBlockError::Validation)?;
                let indexed_parent = self
                    .index
                    .get(&block.header.previous_block_hash)
                    .ok_or(ReorganizationBlockError::MissingParent)?;
                let claimed = decoded
                    .first()
                    .ok_or(ReorganizationBlockError::EmptyTransactionList)?
                    .outputs
                    .iter()
                    .try_fold(0u128, |sum, output| {
                        sum.checked_add(u128::from(output.value))
                            .ok_or(ReorganizationBlockError::SubsidyIssuanceOverflow)
                    })?;
                let subsidy = indexed_parent
                    .cumulative_subsidy_issued
                    .checked_add(claimed.saturating_sub(u128::from(connected.fees)))
                    .ok_or(ReorganizationBlockError::SubsidyIssuanceOverflow)?;
                let accepted = IndexedBlock {
                    hash: connected.block_hash,
                    parent_hash: block.header.previous_block_hash,
                    height: connected.height,
                    timestamp: block.header.timestamp,
                    target: block.header.target,
                    cumulative_subsidy_issued: subsidy,
                };
                if self.index.get(hash) != Some(&accepted) {
                    return Err(ReorganizationBlockError::IndexedMetadataMismatch);
                }
                Ok(connected.undo)
            },
        )
        .map_err(NodeChainstateError::SideBranchStage)?;

        let mut candidate_utxos = staged.utxos;
        let connected = validate_and_connect_block_with_timestamp_params(
            engine,
            &self.index,
            &mut candidate_utxos,
            header,
            transactions,
            &self.config.validation,
            adjusted_time,
            &self.config.network_id,
        self.timestamp_params.median_time_past_window_blocks,
        self.timestamp_params.future_time_allowance_seconds,
        )
        .map_err(|error| {
            NodeChainstateError::SideBranchStage(ReorganizationStageError::Connect(
                ReorganizationBlockError::Validation(error),
            ))
        })?;
        let claimed = transactions
            .first()
            .ok_or_else(|| {
                NodeChainstateError::SideBranchStage(ReorganizationStageError::Connect(
                    ReorganizationBlockError::EmptyTransactionList,
                ))
            })?
            .outputs
            .iter()
            .try_fold(0u128, |sum, output| {
                sum.checked_add(u128::from(output.value))
                    .ok_or(ReorganizationBlockError::SubsidyIssuanceOverflow)
            })
            .map_err(|error| {
                NodeChainstateError::SideBranchStage(ReorganizationStageError::Connect(error))
            })?;
        let cumulative_subsidy_issued = parent
            .cumulative_subsidy_issued
            .checked_add(claimed.saturating_sub(u128::from(connected.fees)))
            .ok_or_else(|| {
                NodeChainstateError::SideBranchStage(ReorganizationStageError::Connect(
                    ReorganizationBlockError::SubsidyIssuanceOverflow,
                ))
            })?;

        let block = Block {
            header: header.clone(),
            transactions: transactions
                .iter()
                .map(|tx| tx.serialize())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| {
                    NodeChainstateError::SideBranchStage(ReorganizationStageError::Connect(
                        ReorganizationBlockError::TransactionDecode(error),
                    ))
                })?,
        };
        // Validate the index mutation before persisting the body. If insertion
        // fails, no unlinked block is left behind for recovery to misinterpret.
        let mut staged_index = self.index.clone();
        staged_index
            .insert_validated_child(IndexedBlock {
                hash: connected.block_hash,
                parent_hash,
                height: connected.height,
                timestamp: header.timestamp,
                target: header.target,
                cumulative_subsidy_issued,
            })
            .map_err(|error| {
                NodeChainstateError::SideBranchStage(ReorganizationStageError::Connect(
                    ReorganizationBlockError::Validation(BlockValidationError::BlockIndex(error)),
                ))
            })?;

        self.block_store
            .put_block_with_store_lock_and_total_limit(
                &_store_lock,
                &connected.block_hash,
                &block,
                self.config.block_limits,
                self.config.block_store_recovery_limits.max_total_bytes,
            )
            .map_err(|error| {
                NodeChainstateError::SideBranchStage(ReorganizationStageError::Connect(
                    ReorganizationBlockError::BlockStore(error),
                ))
            })?;

        self.index = staged_index;
        Ok(connected)
    }

    /// Reorganize to an already indexed, fully validated greater-work branch.
    ///
    /// Every target-branch body is loaded from immutable storage and revalidated
    /// against the progressively staged UTXO state. The store lock is acquired
    /// before the journal lock. In-memory state is published only after the
    /// durable journal commit succeeds.
    pub fn reorganize_to<E: PowEngine>(
        &mut self,
        engine: &E,
        target_tip_hash: &[u8; 32],
        adjusted_time: u64,
    ) -> Result<(ReorganizationPlan, u64), NodeChainstateError<Infallible>> {
        let plan = crate::reorganization::plan_reorganization(
            &self.index,
            &self.active_tip.hash,
            target_tip_hash,
        )
        .map_err(|error| {
            NodeChainstateError::Reorganization(ReorganizationCommitError::Stage(
                ReorganizationStageError::Plan(error),
            ))
        })?;

        let _store_lock = self
            .block_store
            .lock_exclusive()
            .map_err(NodeChainstateError::ReorganizationStoreLock)?;

        let (staged, sequence) = stage_and_commit_from_journal(
            &self.index,
            &self.active_tip.hash,
            target_tip_hash,
            &self.config.validation.network_pow_limit,
            &mut self.utxos,
            &self.journal_path,
            |branch_index, staged_utxos, block_hash| {
                let block = self
                    .block_store
                    .get_block(block_hash, self.config.block_limits)
                    .map_err(ReorganizationBlockError::BlockStore)?;
                let transactions = block
                    .transactions
                    .iter()
                    .map(|bytes| {
                        Transaction::deserialize(bytes, self.config.validation.transaction_limits)
                            .map_err(ReorganizationBlockError::TransactionDecode)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let connected = validate_and_connect_block_with_timestamp_params(
                    engine,
                    branch_index,
                    staged_utxos,
                    &block.header,
                    &transactions,
                    &self.config.validation,
                    adjusted_time,
                    &self.config.network_id,
                self.timestamp_params.median_time_past_window_blocks,
                self.timestamp_params.future_time_allowance_seconds,
                )
                .map_err(ReorganizationBlockError::Validation)?;
                let parent = branch_index
                    .get(&block.header.previous_block_hash)
                    .ok_or(ReorganizationBlockError::MissingParent)?;
                let claimed_reward = transactions
                    .first()
                    .ok_or(ReorganizationBlockError::EmptyTransactionList)?
                    .outputs
                    .iter()
                    .try_fold(0u128, |sum, output| {
                        sum.checked_add(u128::from(output.value))
                            .ok_or(ReorganizationBlockError::SubsidyIssuanceOverflow)
                    })?;
                let subsidy_delta = claimed_reward.saturating_sub(u128::from(connected.fees));
                let cumulative_subsidy_issued = parent
                    .cumulative_subsidy_issued
                    .checked_add(subsidy_delta)
                    .ok_or(ReorganizationBlockError::SubsidyIssuanceOverflow)?;

                Ok((
                    IndexedBlock {
                        hash: connected.block_hash,
                        parent_hash: block.header.previous_block_hash,
                        height: connected.height,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued,
                    },
                    connected.undo,
                ))
            },
        )
        .map_err(NodeChainstateError::Reorganization)?;

        self.index = staged.index;
        self.active_tip = *self
            .index
            .get(target_tip_hash)
            .ok_or(NodeChainstateError::ActiveTipMissingAfterCommit)?;
        self.tip_undo = staged
            .connected_undo
            .last()
            .map(|(_, undo)| undo.clone())
            .ok_or(NodeChainstateError::ActiveTipMissingAfterCommit)?;
        Ok((plan, sequence))
    }

    /// Execute and durably commit the currently selected greatest-work leaf,
    /// if it differs from the active tip.
    ///
    /// Block admission remains separate: this only considers branches already
    /// fully validated and indexed. Returns `None` when the active tip is
    /// already the selected tip; otherwise returns the committed plan and
    /// journal sequence.
    pub fn reorganize_to_best_work_tip<E: PowEngine>(
        &mut self,
        engine: &E,
        adjusted_time: u64,
    ) -> Result<Option<(ReorganizationPlan, u64)>, NodeChainstateError<Infallible>> {
        let (target_tip, plan) = self.best_indexed_reorganization().map_err(|error| {
            NodeChainstateError::Reorganization(ReorganizationCommitError::Stage(
                ReorganizationStageError::Plan(error),
            ))
        })?;
        if target_tip == self.active_tip.hash {
            return Ok(None);
        }
        let (committed_plan, sequence) = self.reorganize_to(engine, &target_tip, adjusted_time)?;
        debug_assert_eq!(committed_plan, plan);
        Ok(Some((committed_plan, sequence)))
    }
    /// Load non-coinbase transactions from the specified stored blocks.
    /// The caller supplies block hashes in the desired replay order; block
    /// transaction order is preserved. Bodies are decoded using network limits.
    pub fn transactions_for_blocks(
        &self,
        block_hashes: &[[u8; 32]],
    ) -> Result<Vec<Transaction>, ReorganizationBlockError> {
        let mut transactions = Vec::new();
        for block_hash in block_hashes {
            let block = self
                .block_store
                .get_block(block_hash, self.config.block_limits)
                .map_err(ReorganizationBlockError::BlockStore)?;
            let decoded = block
                .transactions
                .iter()
                .map(|bytes| {
                    Transaction::deserialize(bytes, self.config.validation.transaction_limits)
                        .map_err(ReorganizationBlockError::TransactionDecode)
                })
                .collect::<Result<Vec<_>, _>>()?;
            transactions.extend(decoded.into_iter().skip(1));
        }
        Ok(transactions)
    }

    /// Return another handle to this chainstate's block-store directory.
    ///
    /// The handle refers to the same persistent records, not a copied store.
    /// Store operations coordinate through the directory's exclusive lock,
    /// allowing the node event loop to pass a handle to peer-serving routines
    /// without opening an unrelated storage path.
    pub fn block_store_handle(&self) -> BlockStore {
        self.block_store.clone()
    }

    /// Fixed network identifier used for transaction authorization.
    pub fn network_id(&self) -> &[u8; NETWORK_ID_LENGTH] {
        &self.config.network_id
    }

    /// Timestamp policy used by live and recovery consensus validation.
    pub fn timestamp_params(&self) -> ProfileTimestampParams {
        self.timestamp_params
    }

    /// Trusted consensus parameters used by this chainstate instance.
    pub fn validation_params(&self) -> &BlockValidationParams {
        &self.config.validation
    }

    /// Current active tip metadata.
    pub fn active_tip(&self) -> &IndexedBlock {
        &self.active_tip
    }

    /// Read-only access to the durable block store owned by this chainstate.
    ///
    /// Runtime services use this for bounded block-serving operations; ownership
    /// remains with NodeChainstate so storage cannot outlive its chainstate lock.
    pub fn block_store(&self) -> &BlockStore {
        &self.block_store
    }

    /// Read-only view of the fully validated branch index.
    pub fn index(&self) -> &BranchBlockIndex {
        &self.index
    }

    /// Select the greatest-work tip among the active tip and supplied
    /// candidates, returning the ordered branch-switch plan.
    ///
    /// Candidate hashes must refer to blocks already present in this
    /// chainstate's fully validated branch index. Equal-work ties use the
    /// deterministic local hash tie-break documented by the planner.
    /// This only plans a switch; it does not execute or commit one.
    pub fn select_reorganization(
        &self,
        candidate_tips: &[[u8; 32]],
    ) -> Result<([u8; 32], ReorganizationPlan), ReorganizationPlanError> {
        select_and_plan_reorganization(
            &self.index,
            &self.active_tip.hash,
            candidate_tips,
            &self.config.validation.network_pow_limit,
        )
    }

    /// Select the greatest-work tip among the active tip and every indexed
    /// leaf, returning the ordered branch-switch plan.
    ///
    /// The index must contain only fully validated blocks. This is read-only:
    /// it neither admits blocks nor executes or commits a reorganization.
    pub fn best_indexed_reorganization(
        &self,
    ) -> Result<([u8; 32], ReorganizationPlan), ReorganizationPlanError> {
        select_best_indexed_tip(
            &self.index,
            &self.active_tip.hash,
            &self.config.validation.network_pow_limit,
        )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockEncodingLimits};
    use crate::block_index::IndexedBlock;
    use crate::chainstate_transition::ChainTip;
    use crate::header::BlockHeader;
    use crate::mempool::{Mempool, MempoolLimits};
    use crate::merkle::transaction_merkle_root;
    use crate::signing::build_signing_preimage;
    use crate::spend_validation::SINGLE_KEY_LOCK_TAG;
    use crate::transaction::{Transaction, TxInput, TxOutput};
    use crate::transaction_hash::transaction_id;
    use crate::transaction_hash::TransactionEncodingLimits;
    use crate::utxo_store::ChainstateJournal;
    use ed25519_dalek::{Signer, SigningKey};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn root() -> PathBuf {
        static ROOT_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let counter = ROOT_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "spnd-node-chainstate-{}-{stamp}-{counter}",
            std::process::id()
        ))
    }
    fn limits() -> BlockEncodingLimits {
        BlockEncodingLimits {
            max_block_bytes: 1_000_000,
            max_transactions: 10,
            max_transaction_bytes: 100_000,
        }
    }
    fn validation() -> BlockValidationParams {
        BlockValidationParams {
            network_pow_limit: [0xff; 32],
            retarget_interval: 2_016,
            target_timespan_seconds: 120_960,
            max_timespan_factor: 4,
            max_coinbase_transaction_bytes: 16_384,
            transaction_limits: TransactionEncodingLimits {
                max_encoded_bytes: 100_000,
                max_inputs: 100,
                max_outputs: 100,
                max_locking_script_bytes: 10_000,
                max_unlocking_data_bytes: 10_000,
            },
        }
    }
    fn config(genesis: [u8; 32]) -> NodeChainstateConfig {
        NodeChainstateConfig {
            genesis_block_hash: genesis,
            validation: validation(),
            network_id: [0x51; NETWORK_ID_LENGTH],
            block_limits: limits(),
            block_store_recovery_limits: BlockStoreRecoveryLimits::default(),
        }
    }
    fn genesis_block() -> Block {
        Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: [0; 32],
                transaction_merkle_root: [1; 32],
                timestamp: 1_700_000_000,
                target: [0xff; 32],
                nonce: 0,
            },
            transactions: vec![Transaction {
                version: 1,
                inputs: vec![],
                outputs: vec![TxOutput {
                    value: 1,
                    locking_script: vec![0x51],
                }],
                lock_time: 0,
            }
            .serialize()
            .unwrap()],
        }
    }
    struct AcceptAll;
    impl crate::pow_engine::PowEngine for AcceptAll {
        type Error = std::convert::Infallible;
        fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<[u8; 32], Self::Error> {
            Ok([1; 32])
        }
    }

    #[test]
    fn profile_resource_limits_update_chainstate_encoding_and_validation_together() {
        let mut node_config = config([7; 32]);
        let original_pow_limit = node_config.validation.network_pow_limit;
        let limits = ProfileResourceLimits {
            max_block_bytes: 1_048_576,
            max_transaction_bytes: 262_144,
            max_transactions_per_block: 1_000,
            max_inputs_per_transaction: 1_000,
            max_outputs_per_transaction: 1_000,
            max_coinbase_transaction_bytes: 16_384,
            max_locking_script_bytes: 48,
            max_unlocking_data_bytes: 64,
        };

        node_config.apply_profile_resource_limits(limits).unwrap();

        assert_eq!(node_config.block_limits.max_block_bytes, 1_048_576);
        assert_eq!(node_config.block_limits.max_transaction_bytes, 262_144);
        assert_eq!(node_config.block_limits.max_transactions, 1_000);
        assert_eq!(node_config.validation.transaction_limits.max_encoded_bytes, 262_144);
        assert_eq!(node_config.validation.transaction_limits.max_inputs, 1_000);
        assert_eq!(node_config.validation.transaction_limits.max_outputs, 1_000);
        assert_eq!(node_config.validation.max_coinbase_transaction_bytes, 16_384);
        assert_eq!(node_config.validation.network_pow_limit, original_pow_limit);
    }

    #[test]
    fn approved_profile_config_applies_difficulty_and_resource_limits_atomically() {
        use crate::network_profile_json::{
            canonical_profile_bytes_from_envelope, canonical_profile_json_bytes,
            parse_strict_profile_json, profile_fingerprint, StrictJsonValue,
        };

        // Use pinned Regtest vectors in a synthetic admitted envelope; do not
        // alter the checked-in draft or imply that Regtest is approved.
        let draft = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let mut profile = parse_strict_profile_json(draft).unwrap();
        if let StrictJsonValue::Object(root) = &mut profile {
            root.iter_mut().find(|(key, _)| key == "status").unwrap().1 =
                StrictJsonValue::String("approved".into());
            root.iter_mut().find(|(key, _)| key == "unresolved_fields").unwrap().1 =
                StrictJsonValue::Array(Vec::new());
        } else {
            panic!("profile root must be an object");
        }
        let canonical = canonical_profile_bytes_from_envelope(&profile).unwrap();
        let fingerprint = profile_fingerprint(&canonical)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if let StrictJsonValue::Object(root) = &mut profile {
            root.push(("profile_fingerprint".into(), StrictJsonValue::String(fingerprint)));
        }
        let admitted_json = canonical_profile_json_bytes(&profile).unwrap();
        let runtime =
            crate::network_profile_limits::approved_profile_runtime_config_from_json(&admitted_json)
                .unwrap();

        assert!(matches!(
            NodeChainstateConfig::from_approved_profile_json(
                &admitted_json,
                [0; crate::signing::NETWORK_ID_LENGTH],
                runtime.genesis_block_hash,
                BlockStoreRecoveryLimits::default(),
            ),
            Err(NodeChainstateProfileConfigError::NetworkIdMismatch)
        ));
        assert!(matches!(
            NodeChainstateConfig::from_approved_profile_json(
                &admitted_json,
                runtime.network_id,
                [0; 32],
                BlockStoreRecoveryLimits::default(),
            ),
            Err(NodeChainstateProfileConfigError::GenesisBlockHashMismatch)
        ));

        let node_config = NodeChainstateConfig::from_approved_profile_json(
            &admitted_json,
            runtime.network_id,
            runtime.genesis_block_hash,
            BlockStoreRecoveryLimits::default(),
        )
        .unwrap();

        assert_eq!(node_config.validation.network_pow_limit, runtime.difficulty.network_pow_limit);
        assert_eq!(node_config.validation.retarget_interval, runtime.difficulty.retarget_interval);
        assert_eq!(node_config.validation.target_timespan_seconds, runtime.difficulty.target_timespan_seconds);
        assert_eq!(node_config.validation.max_timespan_factor, runtime.difficulty.max_timespan_factor);
        assert_eq!(node_config.block_limits.max_block_bytes, runtime.resource_limits.max_block_bytes as usize);
        assert_eq!(node_config.block_limits.max_transaction_bytes, runtime.resource_limits.max_transaction_bytes as usize);
        assert_eq!(node_config.block_limits.max_transactions, runtime.resource_limits.max_transactions_per_block as usize);
        assert_eq!(node_config.validation.transaction_limits.max_encoded_bytes, runtime.resource_limits.max_transaction_bytes as usize);
        assert_eq!(node_config.validation.transaction_limits.max_inputs, runtime.resource_limits.max_inputs_per_transaction as usize);
        assert_eq!(node_config.validation.transaction_limits.max_outputs, runtime.resource_limits.max_outputs_per_transaction as usize);
        assert_eq!(node_config.validation.max_coinbase_transaction_bytes, runtime.resource_limits.max_coinbase_transaction_bytes as usize);
        assert_eq!(node_config.network_id, runtime.network_id);
        assert_eq!(node_config.genesis_block_hash, runtime.genesis_block_hash);
    }

    #[test]
    fn approved_profile_config_path_rejects_regtest_draft_without_mutation() {
        use crate::network_profile_limits::ApprovedProfileResourceLimitError;
        use super::NodeChainstateProfileConfigError;

        let mut node_config = config([7; 32]);
        let original = node_config;
        let draft = include_bytes!("../networks/regtest/profile-v2-draft.json");

        assert!(matches!(
            node_config.apply_approved_profile_json(draft),
            Err(NodeChainstateProfileConfigError::Profile(
                ApprovedProfileResourceLimitError::Admission(message)
            )) if message.contains("status must be approved")
        ));
        assert_eq!(node_config, original);
    }

    #[test]
    fn approved_profile_recovery_rejects_configured_genesis_mismatch_before_validation() {
        use crate::network_profile_json::{
            canonical_profile_bytes_from_envelope, canonical_profile_json_bytes,
            parse_strict_profile_json, profile_fingerprint, StrictJsonValue,
        };

        // Construct an in-memory admitted envelope from pinned Regtest vectors;
        // the checked-in profile remains a draft.
        let draft = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let mut profile = parse_strict_profile_json(draft).unwrap();
        if let StrictJsonValue::Object(root) = &mut profile {
            root.iter_mut().find(|(key, _)| key == "status").unwrap().1 =
                StrictJsonValue::String("approved".into());
            root.iter_mut().find(|(key, _)| key == "unresolved_fields").unwrap().1 =
                StrictJsonValue::Array(Vec::new());
        } else {
            panic!("profile root must be an object");
        }
        let canonical = canonical_profile_bytes_from_envelope(&profile).unwrap();
        let fingerprint = profile_fingerprint(&canonical)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if let StrictJsonValue::Object(root) = &mut profile {
            root.push(("profile_fingerprint".into(), StrictJsonValue::String(fingerprint)));
        }
        let admitted_json = canonical_profile_json_bytes(&profile).unwrap();

        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        let mut node_config = config([0; 32]);
        node_config.network_id = [
            0xc0, 0x35, 0x07, 0xae, 0xfe, 0xa2, 0x29, 0xae,
            0x79, 0x18, 0x48, 0x03, 0xd2, 0x4a, 0xd8, 0xfa,
        ];
        let result = NodeChainstate::recover_with_approved_profile_consensus(
            store,
            root.join("chainstate.wal"),
            node_config,
            &admitted_json,
            &UtxoSet::new(),
            &AcceptAll,
            1_700_000_100,
            |_, _, _, _| -> Result<(IndexedBlock, BlockUndo), &'static str> {
                panic!("genesis validator must not run when configured genesis differs")
            },
        );

        assert!(matches!(
            result,
            Err(ApprovedProfileChainstateRecoveryError::ProfileConfig(
                NodeChainstateProfileConfigError::GenesisBlockHashMismatch
            ))
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn approved_profile_recovery_rejects_persisted_genesis_bytes_before_validation() {
        use crate::network_profile_json::{
            canonical_profile_bytes_from_envelope, canonical_profile_json_bytes,
            parse_strict_profile_json, profile_fingerprint, StrictJsonValue,
        };

        // Construct an in-memory admitted envelope from pinned Regtest vectors;
        // the checked-in profile remains a draft.
        let draft = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let mut profile = parse_strict_profile_json(draft).unwrap();
        if let StrictJsonValue::Object(root) = &mut profile {
            root.iter_mut().find(|(key, _)| key == "status").unwrap().1 =
                StrictJsonValue::String("approved".into());
            root.iter_mut().find(|(key, _)| key == "unresolved_fields").unwrap().1 =
                StrictJsonValue::Array(Vec::new());
        } else {
            panic!("profile root must be an object");
        }
        let canonical = canonical_profile_bytes_from_envelope(&profile).unwrap();
        let fingerprint = profile_fingerprint(&canonical)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if let StrictJsonValue::Object(root) = &mut profile {
            root.push(("profile_fingerprint".into(), StrictJsonValue::String(fingerprint)));
        }
        let admitted_json = canonical_profile_json_bytes(&profile).unwrap();
        let runtime =
            crate::network_profile_limits::approved_profile_runtime_config_from_json(&admitted_json)
                .unwrap();

        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        // Store a syntactically valid but profile-inconsistent genesis body
        // under the trusted profile genesis key, then checkpoint that key.
        store
            .put_block(&runtime.genesis_block_hash, &genesis_block(), limits())
            .unwrap();
        let journal = root.join("chainstate.wal");
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: runtime.genesis_block_hash,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();

        let mut node_config = config(runtime.genesis_block_hash);
        node_config.network_id = runtime.network_id;
        let result = NodeChainstate::recover_with_approved_profile_consensus(
            store,
            &journal,
            node_config,
            &admitted_json,
            &UtxoSet::new(),
            &AcceptAll,
            1_700_000_100,
            |_, _, _, _| -> Result<(IndexedBlock, BlockUndo), &'static str> {
                panic!("genesis validator must not run for profile-mismatched genesis bytes")
            },
        );

        assert!(matches!(
            result,
            Err(ApprovedProfileChainstateRecoveryError::Recovery(
                NodeChainstateError::Recovery(BlockRecoveryError::Validation(
                    RecoveryConsensusError::ProfileGenesisMismatch
                ))
            ))
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn approved_profile_recovery_accepts_matching_persisted_genesis() {
        use crate::network_profile_json::{
            canonical_profile_bytes_from_envelope, canonical_profile_json_bytes,
            parse_strict_profile_json, profile_fingerprint, StrictJsonValue,
        };
        use std::cell::Cell;

        // Construct an in-memory admitted envelope from pinned Regtest vectors;
        // the checked-in profile remains a draft.
        let draft = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let mut profile = parse_strict_profile_json(draft).unwrap();
        if let StrictJsonValue::Object(root) = &mut profile {
            root.iter_mut().find(|(key, _)| key == "status").unwrap().1 =
                StrictJsonValue::String("approved".into());
            root.iter_mut().find(|(key, _)| key == "unresolved_fields").unwrap().1 =
                StrictJsonValue::Array(Vec::new());
        } else {
            panic!("profile root must be an object");
        }
        let canonical = canonical_profile_bytes_from_envelope(&profile).unwrap();
        let fingerprint = profile_fingerprint(&canonical)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if let StrictJsonValue::Object(root) = &mut profile {
            root.push(("profile_fingerprint".into(), StrictJsonValue::String(fingerprint)));
        }
        let admitted_json = canonical_profile_json_bytes(&profile).unwrap();
        let runtime =
            crate::network_profile_limits::approved_profile_runtime_config_from_json(&admitted_json)
                .unwrap();

        // Reconstruct the exact profile-pinned genesis body, not the generic
        // synthetic genesis fixture used by unrelated chainstate tests.
        let genesis = Block {
            header: BlockHeader::deserialize(&runtime.genesis.serialized_header).unwrap(),
            transactions: vec![runtime.genesis.serialized_transaction.clone()],
        };
        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        store
            .put_block(&runtime.genesis_block_hash, &genesis, limits())
            .unwrap();
        let journal = root.join("chainstate.wal");
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: runtime.genesis_block_hash,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();

        let mut node_config = config(runtime.genesis_block_hash);
        node_config.network_id = runtime.network_id;
        let validator_calls = Cell::new(0usize);
        let genesis_key: crate::pow::Hash256 = <sha2::Sha256 as sha2::Digest>::digest(
            [
                b"SleepPanda/RandomX/genesis-key/v1\0".as_slice(),
                runtime.network_id.as_slice(),
            ]
            .concat(),
        )
        .into();
        let randomx = crate::randomx::RandomXEngine::new(&genesis_key).unwrap();
        let recovered = NodeChainstate::recover_with_approved_profile_consensus(
            store,
            &journal,
            node_config,
            &admitted_json,
            &UtxoSet::new(),
            &randomx,
            1_700_000_100,
            |id, block, _transactions, _utxos| {
                validator_calls.set(validator_calls.get() + 1);
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        )
        .unwrap();

        assert_eq!(validator_calls.get(), 1);
        assert_eq!(recovered.active_tip().hash, runtime.genesis_block_hash);
        assert_eq!(recovered.active_tip().height, 0);
        assert_eq!(recovered.tip_undo(), &BlockUndo::default());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_profile_limits_leave_chainstate_config_unchanged() {
        let mut node_config = config([7; 32]);
        let original = node_config;
        let mut limits = ProfileResourceLimits {
            max_block_bytes: 1_048_576,
            max_transaction_bytes: 262_144,
            max_transactions_per_block: 1_000,
            max_inputs_per_transaction: 1_000,
            max_outputs_per_transaction: 1_000,
            max_coinbase_transaction_bytes: 16_384,
            max_locking_script_bytes: 48,
            max_unlocking_data_bytes: 64,
        };
        limits.max_coinbase_transaction_bytes = limits.max_transaction_bytes + 1;

        assert_eq!(
            node_config.apply_profile_resource_limits(limits),
            Err(ProfileResourceLimitError::CoinbaseExceedsTransactionLimit)
        );
        assert_eq!(node_config, original);
    }

    #[test]
    fn exposed_block_store_handle_uses_chainstate_persistent_directory() {
        let root = root();
        let blocks_path = root.join("blocks");
        let store = BlockStore::open(&blocks_path).unwrap();
        let journal = root.join("chainstate.wal");
        let genesis = [7; 32];
        store
            .put_block(&genesis, &genesis_block(), limits())
            .unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();

        let recovered = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            config(genesis),
            &UtxoSet::new(),
            &AcceptAll,
            1_700_000_100,
            |id, block, _transactions, _utxos| {
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        )
        .unwrap();

        let handle = recovered.block_store_handle();
        let extra_id = [0x62; 32];
        handle
            .put(&extra_id, b"shared chainstate store", 100)
            .unwrap();
        let reopened = BlockStore::open(&blocks_path).unwrap();
        assert_eq!(
            reopened.get(&extra_id, 100).unwrap(),
            b"shared chainstate store"
        );

        drop(reopened);
        drop(handle);
        drop(recovered);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn configured_recovery_block_count_limit_is_enforced_at_node_startup() {
        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        let journal = root.join("chainstate.wal");
        let genesis = [7; 32];
        store
            .put_block(&genesis, &genesis_block(), limits())
            .unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();

        let mut node_config = config(genesis);
        node_config.block_store_recovery_limits.max_blocks = 0;
        let result = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            node_config,
            &UtxoSet::new(),
            &AcceptAll,
            1_700_000_100,
            |_, _, _, _| -> Result<(IndexedBlock, BlockUndo), &'static str> {
                panic!("consensus validation must not run after recovery budget rejection")
            },
        );

        assert!(matches!(
            result,
            Err(NodeChainstateError::Recovery(BlockRecoveryError::Store(
                crate::block_store::BlockStoreIoError::Format(
                    crate::block_store::BlockStoreError::RecoveryBlockCountLimit
                )
            )))
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn consensus_recovery_accepts_valid_descendant_and_restores_checkpoint() {
        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        let journal = root.join("chainstate.wal");
        let genesis = [7; 32];
        let child_id = [1; 32];
        store
            .put_block(&genesis, &genesis_block(), limits())
            .unwrap();

        let coinbase = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time: 0,
        };
        let txid = transaction_id(&coinbase, validation().transaction_limits).unwrap();
        let child = Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: genesis,
                transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
                timestamp: 1_700_000_001,
                target: [0xff; 32],
                nonce: 0,
            },
            transactions: vec![coinbase.serialize().unwrap()],
        };
        store.put_block(&child_id, &child, limits()).unwrap();

        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();

        let recovered = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            config(genesis),
            &UtxoSet::new(),
            &AcceptAll,
            1_700_000_100,
            |id, block, _transactions, _utxos| {
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        )
        .unwrap();

        assert_eq!(recovered.active_tip().hash, genesis);
        assert_eq!(recovered.active_tip().height, 0);
        assert_eq!(recovered.index().get(&child_id).unwrap().height, 1);
        assert!(recovered.utxos().is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn consensus_recovery_rejects_invalid_descendant_header() {
        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        let journal = root.join("chainstate.wal");
        let genesis = [7; 32];
        let child_id = [8; 32];
        store
            .put_block(&genesis, &genesis_block(), limits())
            .unwrap();

        let mut child = genesis_block();
        child.header.version = 2;
        child.header.previous_block_hash = genesis;
        child.header.timestamp += 1;
        store.put_block(&child_id, &child, limits()).unwrap();

        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();

        let result = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            config(genesis),
            &UtxoSet::new(),
            &AcceptAll,
            1_700_000_100,
            |id, block, _transactions, _utxos| {
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        );

        assert!(matches!(
            result,
            Err(NodeChainstateError::Recovery(
                BlockRecoveryError::Validation(RecoveryConsensusError::Block(
                    BlockValidationError::UnsupportedHeaderVersion(2)
                ))
            ))
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn consensus_recovery_rejects_invalid_persisted_side_branch() {
        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        let journal = root.join("chainstate.wal");
        let genesis = [7; 32];
        let active_id = [1; 32];
        let side_id = [2; 32];
        store
            .put_block(&genesis, &genesis_block(), limits())
            .unwrap();

        let coinbase = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time: 0,
        };
        let txid = transaction_id(&coinbase, validation().transaction_limits).unwrap();
        let active_block = Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: genesis,
                transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
                timestamp: 1_700_000_001,
                target: [0xff; 32],
                nonce: 0,
            },
            transactions: vec![coinbase.serialize().unwrap()],
        };
        store
            .put_block(&active_id, &active_block, limits())
            .unwrap();

        // This sibling is linked to the same trusted genesis and persisted,
        // but its unsupported header version must make recovery fail even
        // though the journal selects the valid active child below.
        let mut invalid_side_block = active_block.clone();
        invalid_side_block.header.version = 2;
        invalid_side_block.header.nonce = 1;
        store
            .put_block(&side_id, &invalid_side_block, limits())
            .unwrap();

        let mut expected_utxos = UtxoSet::new();
        let (_, expected_undo) = expected_utxos
            .apply_block_with_context(txid, &coinbase.outputs, &[], 0, active_id, 1)
            .unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();
        ChainstateJournal::append_block_commit_v2(
            &journal,
            1,
            genesis,
            active_id,
            500_000_000,
            &expected_utxos,
            &expected_undo,
        )
        .unwrap();

        let result = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            config(genesis),
            &UtxoSet::new(),
            &AcceptAll,
            1_700_000_100,
            |id, block, _transactions, _utxos| {
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        );

        assert!(matches!(
            result,
            Err(NodeChainstateError::Recovery(
                BlockRecoveryError::Validation(RecoveryConsensusError::Block(
                    BlockValidationError::UnsupportedHeaderVersion(2)
                ))
            ))
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn consensus_recovery_restores_valid_descendant_checkpoint_state() {
        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        let journal = root.join("chainstate.wal");
        let genesis = [7; 32];
        let child_id = [1; 32];
        store
            .put_block(&genesis, &genesis_block(), limits())
            .unwrap();

        let coinbase = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time: 0,
        };
        let txid = transaction_id(&coinbase, validation().transaction_limits).unwrap();
        let child = Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: genesis,
                transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
                timestamp: 1_700_000_001,
                target: [0xff; 32],
                nonce: 0,
            },
            transactions: vec![coinbase.serialize().unwrap()],
        };
        store.put_block(&child_id, &child, limits()).unwrap();

        let mut expected_utxos = UtxoSet::new();
        let (_, expected_undo) = expected_utxos
            .apply_block_with_context(txid, &coinbase.outputs, &[], 0, child_id, 1)
            .unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();
        ChainstateJournal::append_block_commit_v2(
            &journal,
            1,
            genesis,
            child_id,
            500_000_000,
            &expected_utxos,
            &expected_undo,
        )
        .unwrap();

        let recovered = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            config(genesis),
            &UtxoSet::new(),
            &AcceptAll,
            1_700_000_100,
            |id, block, _transactions, _utxos| {
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        )
        .unwrap();

        assert_eq!(recovered.active_tip().hash, child_id);
        assert_eq!(recovered.active_tip().height, 1);
        assert_eq!(
            recovered.active_tip().cumulative_subsidy_issued,
            500_000_000
        );
        assert_eq!(recovered.utxos(), &expected_utxos);
        assert_eq!(recovered.utxos().len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_refuses_to_open_when_consensus_replay_rejects_genesis() {
        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        let journal = root.join("chainstate.wal");
        let genesis = [7; 32];
        store
            .put_block(&genesis, &genesis_block(), limits())
            .unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();
        let result = NodeChainstate::recover(
            store,
            &journal,
            config(genesis),
            &UtxoSet::new(),
            |_, _, _, _, _, _| Err::<(IndexedBlock, BlockUndo), _>("invalid genesis"),
        );
        assert!(matches!(
            result,
            Err(NodeChainstateError::Recovery(
                BlockRecoveryError::Validation("invalid genesis")
            ))
        ));
        fs::remove_dir_all(root).unwrap();
    }

    fn replay_block(
        hash: &[u8; 32],
        block: &Block,
        transactions: &[Transaction],
        _index: &BranchBlockIndex,
        utxos: &mut UtxoSet,
        parent: Option<&IndexedBlock>,
    ) -> Result<(IndexedBlock, BlockUndo), String> {
        let height = parent.map_or(0, |metadata| metadata.height + 1);
        let mut cumulative_subsidy_issued =
            parent.map_or(0, |metadata| metadata.cumulative_subsidy_issued);
        let undo = if parent.is_some() {
            let coinbase = transactions
                .first()
                .ok_or_else(|| "missing coinbase".to_string())?;
            let txid = transaction_id(coinbase, validation().transaction_limits)
                .map_err(|error| format!("{error:?}"))?;
            let (_, undo) = utxos
                .apply_block_with_context(
                    txid,
                    &coinbase.outputs,
                    &[],
                    cumulative_subsidy_issued,
                    *hash,
                    height,
                )
                .map_err(|error| format!("{error:?}"))?;
            let subsidy = coinbase.outputs.iter().try_fold(0u128, |sum, output| {
                sum.checked_add(u128::from(output.value))
                    .ok_or_else(|| "subsidy overflow".to_string())
            })?;
            cumulative_subsidy_issued = cumulative_subsidy_issued
                .checked_add(subsidy)
                .ok_or_else(|| "subsidy overflow".to_string())?;
            undo
        } else {
            BlockUndo::default()
        };
        Ok((
            IndexedBlock {
                hash: *hash,
                parent_hash: block.header.previous_block_hash,
                height,
                timestamp: block.header.timestamp,
                target: block.header.target,
                cumulative_subsidy_issued,
            },
            undo,
        ))
    }

    #[test]
    fn accepted_block_is_recovered_with_identical_active_tip_and_utxos() {
        let root = root();
        let store_path = root.join("blocks");
        let journal = root.join("chainstate.wal");
        let genesis = [7; 32];
        let store = BlockStore::open(&store_path).unwrap();
        store
            .put_block(&genesis, &genesis_block(), limits())
            .unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();

        let mut node = NodeChainstate::recover(
            store,
            &journal,
            config(genesis),
            &UtxoSet::new(),
            replay_block,
        )
        .unwrap();
        let coinbase = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time: 0,
        };
        let txid = transaction_id(&coinbase, validation().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: genesis,
            transaction_merkle_root: transaction_merkle_root(&[txid]).unwrap(),
            timestamp: 1_700_000_001,
            target: [0xff; 32],
            nonce: 0,
        };
        let (connected, sequence) = node
            .accept_block(&AcceptAll, &header, &[coinbase], header.timestamp)
            .unwrap();
        assert_eq!(sequence, 1);
        assert_eq!(connected.block_hash, [1; 32]);
        let accepted_tip = *node.active_tip();
        let accepted_utxos = node.utxos().clone();
        let accepted_undo = node.tip_undo().clone();
        assert_eq!(accepted_tip.height, 1);
        assert_eq!(accepted_utxos.len(), 1);

        drop(node);
        let store = BlockStore::open(&store_path).unwrap();
        let recovered = NodeChainstate::recover(
            store,
            &journal,
            config(genesis),
            &UtxoSet::new(),
            replay_block,
        )
        .unwrap();
        assert_eq!(*recovered.active_tip(), accepted_tip);
        assert_eq!(*recovered.utxos(), accepted_utxos);
        assert_eq!(*recovered.tip_undo(), accepted_undo);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn competing_parent_is_rejected_without_mutating_active_state() {
        let root = root();
        let store = BlockStore::open(root.join("blocks")).unwrap();
        let active = IndexedBlock {
            hash: [1; 32],
            parent_hash: [0; 32],
            height: 0,
            timestamp: 1_700_000_000,
            target: [0xff; 32],
            cumulative_subsidy_issued: 0,
        };
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(active).unwrap();
        let mut node = NodeChainstate {
            block_store: store,
            journal_path: root.join("chainstate.wal"),
            config: config(active.hash),
            index,
            active_tip: active,
            utxos: UtxoSet::new(),
            tip_undo: BlockUndo::default(),
            timestamp_params: ProfileTimestampParams {
                median_time_past_window_blocks: crate::timestamp::MEDIAN_TIME_PAST_WINDOW,
                future_time_allowance_seconds: crate::timestamp::MAX_FUTURE_BLOCK_TIME_SECONDS,
            },
        };
        let before_index = node.index.clone();
        let before_utxos = node.utxos.clone();
        let competing_header = BlockHeader {
            version: 1,
            previous_block_hash: [9; 32],
            transaction_merkle_root: [0; 32],
            timestamp: active.timestamp + 1,
            target: [0xff; 32],
            nonce: 0,
        };
        let result = node.accept_block(&AcceptAll, &competing_header, &[], active.timestamp + 1);
        assert!(matches!(
            result,
            Err(NodeChainstateError::CandidateDoesNotExtendActiveTip)
        ));
        assert_eq!(node.active_tip, active);
        assert_eq!(node.index, before_index);
        assert_eq!(node.utxos, before_utxos);
        fs::remove_dir_all(root).unwrap();
    }

    fn mempool_test_node(root: &Path) -> NodeChainstate {
        fs::create_dir_all(root).unwrap();
        let active = IndexedBlock {
            hash: [7; 32],
            parent_hash: [0; 32],
            height: 0,
            timestamp: 1_700_000_000,
            target: [0xff; 32],
            cumulative_subsidy_issued: 0,
        };
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(active).unwrap();

        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut utxos = UtxoSet::new();
        utxos
            .insert_trusted(
                crate::transaction::OutPoint {
                    transaction_id: [0x11; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 10_000,
                    locking_script,
                },
            )
            .unwrap();
        utxos
            .insert_trusted(
                crate::transaction::OutPoint {
                    transaction_id: [0x12; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 10_000,
                    locking_script: {
                        let mut script = SINGLE_KEY_LOCK_TAG.to_vec();
                        script.extend_from_slice(&signing_key.verifying_key().to_bytes());
                        script
                    },
                },
            )
            .unwrap();

        let journal_path = root.join("chainstate.wal");
        ChainstateJournal::initialize_v2_checkpoint(
            &journal_path,
            ChainTip {
                height: active.height,
                hash: active.hash,
                cumulative_subsidy_issued: active.cumulative_subsidy_issued,
            },
            &utxos,
        )
        .unwrap();

        NodeChainstate {
            block_store: BlockStore::open(root.join("blocks")).unwrap(),
            journal_path,
            config: config(active.hash),
            index,
            active_tip: active,
            utxos,
            tip_undo: BlockUndo::default(),
            timestamp_params: ProfileTimestampParams {
                median_time_past_window_blocks: crate::timestamp::MEDIAN_TIME_PAST_WINDOW,
                future_time_allowance_seconds: crate::timestamp::MAX_FUTURE_BLOCK_TIME_SECONDS,
            },
        }
    }

    fn signed_mempool_test_transaction(node: &NodeChainstate) -> Transaction {
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut transaction = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::transaction::OutPoint {
                    transaction_id: [0x11; 32],
                    output_index: 0,
                },
                unlocking_data: vec![0; crate::signature::ED25519_SIGNATURE_LENGTH],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 9_000,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        };
        let previous = &node
            .utxos()
            .get(&transaction.inputs[0].previous_output)
            .unwrap()
            .output;
        let preimage =
            build_signing_preimage(&transaction, 0, previous, node.network_id()).unwrap();
        transaction.inputs[0].unlocking_data = signing_key.sign(&preimage).to_bytes().to_vec();
        transaction
    }

    #[test]
    fn mempool_byte_capacity_rejection_preserves_existing_entries_and_accounting() {
        let root = root();
        let node = mempool_test_node(&root);
        let first = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let second = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let first_size = first
            .serialize_with_max_bytes(
                node.validation_params()
                    .transaction_limits
                    .max_encoded_bytes,
            )
            .unwrap()
            .len();
        let mut pool = Mempool::new(MempoolLimits::new(10, first_size)).unwrap();
        let first_id = pool.admit(&node, first).unwrap();
        let original_bytes = pool.total_bytes();

        assert!(matches!(
            pool.admit(&node, second),
            Err(crate::mempool::MempoolError::PoolFull)
        ));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000).len(), 1);
        assert_eq!(pool.select(100_000)[0].transaction_id(), first_id);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_remove_confirmed_releases_spent_inputs_and_byte_accounting() {
        let root = root();
        let node = mempool_test_node(&root);
        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let txid = pool.admit(&node, transaction.clone()).unwrap();
        let original_bytes = pool.total_bytes();

        pool.remove_confirmed(&[txid]);

        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));

        let re_admitted = pool.admit(&node, transaction).unwrap();
        assert_eq!(re_admitted, txid);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_remove_confirmed_preserves_other_entries_and_spent_inputs() {
        let root = root();
        let node = mempool_test_node(&root);
        let first = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let second = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let conflicting = signed_mempool_test_transaction_for(&node, [0x12; 32], 8_999);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let first_id = pool.admit(&node, first.clone()).unwrap();
        let second_id = pool.admit(&node, second.clone()).unwrap();
        let original_bytes = pool.total_bytes();
        let second_size = pool
            .select(100_000)
            .into_iter()
            .find(|entry| entry.transaction_id() == second_id)
            .unwrap()
            .encoded_size();

        pool.remove_confirmed(&[first_id]);

        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), second_size);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        let selected = pool.select(100_000);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].transaction_id(), second_id);
        assert!(matches!(
            pool.admit(&node, conflicting),
            Err(crate::mempool::MempoolError::ConflictingInput(_))
        ));

        assert_eq!(pool.admit(&node, first).unwrap(), first_id);
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.total_bytes(), original_bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_remove_confirmed_is_idempotent_for_duplicate_and_unknown_ids() {
        let root = root();
        let node = mempool_test_node(&root);
        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let txid = pool.admit(&node, transaction).unwrap();
        let original_bytes = pool.total_bytes();
        assert!(original_bytes > 0);

        pool.remove_confirmed(&[[0x99; 32], txid, txid, [0x98; 32]]);

        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert!(pool.select(100_000).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_binds_empty_pool_to_active_tip() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        assert_eq!(pool.active_tip_hash(), None);
        assert!(pool.revalidate(&node).is_empty());

        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_clear_resets_entries_spent_bytes_and_tip_binding() {
        let root = root();
        let node = mempool_test_node(&root);
        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        pool.admit(&node, transaction.clone()).unwrap();
        assert_eq!(pool.len(), 1);
        assert!(pool.total_bytes() > 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));

        pool.clear();

        assert_eq!(pool.len(), 0);
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), None);
        assert!(pool.select(100_000).is_empty());

        pool.admit(&node, transaction).unwrap();
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_admission_rejects_unknown_origin_metadata_without_mutation() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let outpoint = crate::transaction::OutPoint {
            transaction_id: [0x11; 32],
            output_index: 0,
        };
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_legacy_unknown_origin(
                outpoint,
                TxOutput {
                    value: 10_000,
                    locking_script: {
                        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
                        let mut script = SINGLE_KEY_LOCK_TAG.to_vec();
                        script.extend_from_slice(&signing_key.verifying_key().to_bytes());
                        script
                    },
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;

        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        assert_eq!(
            pool.admit(&node, transaction),
            Err(crate::mempool::MempoolError::OriginMetadataUnknown(
                outpoint
            ))
        );
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), None);
        assert!(pool.select(100_000).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_admission_rejects_immature_coinbase_spend_without_mutation() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let outpoint = crate::transaction::OutPoint {
            transaction_id: [0x11; 32],
            output_index: 0,
        };
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted_with_coinbase_origin(
                outpoint,
                TxOutput {
                    value: 10_000,
                    locking_script,
                },
                crate::utxo::CoinbaseOrigin {
                    block_hash: node.active_tip().hash,
                    height: node.active_tip().height,
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;

        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        assert_eq!(
            pool.admit(&node, transaction),
            Err(crate::mempool::MempoolError::CoinbaseMaturity(
                crate::coinbase_maturity::CoinbaseMaturityError::Immature {
                    creation_height: 0,
                    candidate_height: 1,
                    spendable_height: 100,
                }
            ))
        );
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), None);
        assert!(pool.select(100_000).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_admission_accepts_coinbase_spend_at_exact_maturity_height() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = node.active_tip;
        let mut parent = genesis;

        for height in 1..100u64 {
            let hash_byte = height as u8 + 20;
            let block = IndexedBlock {
                hash: [hash_byte; 32],
                parent_hash: parent.hash,
                height,
                timestamp: genesis.timestamp + height,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            };
            node.index.insert_validated_child(block).unwrap();
            parent = block;
        }
        node.active_tip = parent;

        let outpoint = crate::transaction::OutPoint {
            transaction_id: [0x11; 32],
            output_index: 0,
        };
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted_with_coinbase_origin(
                outpoint,
                TxOutput {
                    value: 10_000,
                    locking_script,
                },
                crate::utxo::CoinbaseOrigin {
                    block_hash: genesis.hash,
                    height: 0,
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;

        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let txid = pool.admit(&node, transaction).unwrap();

        assert_eq!(node.active_tip().height + 1, 100);
        assert_eq!(pool.len(), 1);
        assert!(pool.total_bytes() > 0);
        assert_eq!(pool.select(100_000)[0].transaction_id(), txid);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_admission_rejects_mature_coinbase_from_competing_branch() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = node.active_tip;

        let competing_block = IndexedBlock {
            hash: [0x55; 32],
            parent_hash: genesis.hash,
            height: 1,
            timestamp: genesis.timestamp + 1,
            target: [0xff; 32],
            cumulative_subsidy_issued: 0,
        };
        node.index.insert_validated_child(competing_block).unwrap();

        let mut parent = genesis;
        for height in 1..=100u64 {
            let block = IndexedBlock {
                hash: [height as u8 + 100; 32],
                parent_hash: parent.hash,
                height,
                timestamp: genesis.timestamp + height,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            };
            node.index.insert_validated_child(block).unwrap();
            parent = block;
        }
        node.active_tip = parent;

        let outpoint = crate::transaction::OutPoint {
            transaction_id: [0x11; 32],
            output_index: 0,
        };
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted_with_coinbase_origin(
                outpoint,
                TxOutput {
                    value: 10_000,
                    locking_script,
                },
                crate::utxo::CoinbaseOrigin {
                    block_hash: competing_block.hash,
                    height: competing_block.height,
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;

        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        assert_eq!(
            pool.admit(&node, transaction),
            Err(crate::mempool::MempoolError::CoinbaseMaturity(
                crate::coinbase_maturity::CoinbaseMaturityError::OriginNotOnCandidateBranch
            ))
        );
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), None);
        assert!(pool.select(100_000).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_drops_coinbase_spend_after_reorg_orphans_origin() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = node.active_tip;

        let old_origin = IndexedBlock {
            hash: [0xf0; 32],
            parent_hash: genesis.hash,
            height: 1,
            timestamp: genesis.timestamp + 1,
            target: [0xff; 32],
            cumulative_subsidy_issued: 0,
        };
        node.index.insert_validated_child(old_origin).unwrap();

        let mut old_parent = old_origin;
        for height in 2..=100u64 {
            let block = IndexedBlock {
                hash: [height as u8 + 20; 32],
                parent_hash: old_parent.hash,
                height,
                timestamp: genesis.timestamp + height,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            };
            node.index.insert_validated_child(block).unwrap();
            old_parent = block;
        }
        node.active_tip = old_parent;

        let outpoint = crate::transaction::OutPoint {
            transaction_id: [0x11; 32],
            output_index: 0,
        };
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted_with_coinbase_origin(
                outpoint,
                TxOutput {
                    value: 10_000,
                    locking_script,
                },
                crate::utxo::CoinbaseOrigin {
                    block_hash: old_origin.hash,
                    height: old_origin.height,
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;

        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let txid = pool.admit(&node, transaction).unwrap();
        assert_eq!(pool.len(), 1);
        assert!(pool.total_bytes() > 0);
        assert_eq!(pool.active_tip_hash(), Some(old_parent.hash));

        let mut fork_parent = genesis;
        for height in 1..=100u64 {
            let block = IndexedBlock {
                hash: [height as u8 + 130; 32],
                parent_hash: fork_parent.hash,
                height,
                timestamp: genesis.timestamp + height + 1_000,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            };
            node.index.insert_validated_child(block).unwrap();
            fork_parent = block;
        }
        node.active_tip = fork_parent;

        assert_eq!(pool.revalidate(&node), vec![txid]);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(fork_parent.hash));
        assert!(pool.select(100_000).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_retains_mature_coinbase_spend_when_origin_is_shared() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = node.active_tip;

        let shared_origin = IndexedBlock {
            hash: [0xf0; 32],
            parent_hash: genesis.hash,
            height: 1,
            timestamp: genesis.timestamp + 1,
            target: [0xff; 32],
            cumulative_subsidy_issued: 0,
        };
        node.index.insert_validated_child(shared_origin).unwrap();

        let mut old_parent = shared_origin;
        for height in 2..=100u64 {
            let block = IndexedBlock {
                hash: [height as u8 + 20; 32],
                parent_hash: old_parent.hash,
                height,
                timestamp: genesis.timestamp + height,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            };
            node.index.insert_validated_child(block).unwrap();
            old_parent = block;
        }
        node.active_tip = old_parent;

        let outpoint = crate::transaction::OutPoint {
            transaction_id: [0x11; 32],
            output_index: 0,
        };
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted_with_coinbase_origin(
                outpoint,
                TxOutput {
                    value: 10_000,
                    locking_script,
                },
                crate::utxo::CoinbaseOrigin {
                    block_hash: shared_origin.hash,
                    height: shared_origin.height,
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;

        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let txid = pool.admit(&node, transaction).unwrap();
        let original_bytes = pool.total_bytes();
        assert_eq!(pool.len(), 1);
        assert!(original_bytes > 0);
        assert_eq!(pool.active_tip_hash(), Some(old_parent.hash));

        // Reorganize after the coinbase origin: the origin remains an ancestor
        // of the new tip, so its mature spend must remain valid.
        let mut fork_parent = shared_origin;
        for height in 2..=100u64 {
            let block = IndexedBlock {
                hash: [height as u8 + 130; 32],
                parent_hash: fork_parent.hash,
                height,
                timestamp: genesis.timestamp + height + 1_000,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            };
            node.index.insert_validated_child(block).unwrap();
            fork_parent = block;
        }
        node.active_tip = fork_parent;

        assert!(pool.revalidate(&node).is_empty());
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.active_tip_hash(), Some(fork_parent.hash));
        assert_eq!(pool.select(100_000)[0].transaction_id(), txid);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_drops_coinbase_spend_if_reorg_makes_it_immature() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = node.active_tip;

        let origin = IndexedBlock {
            hash: [0xfa; 32],
            parent_hash: genesis.hash,
            height: 1,
            timestamp: genesis.timestamp + 1,
            target: [0xff; 32],
            cumulative_subsidy_issued: 0,
        };
        node.index.insert_validated_child(origin).unwrap();

        let mut old_parent = origin;
        for height in 2..=100u64 {
            let block = IndexedBlock {
                hash: [height as u8 + 20; 32],
                parent_hash: old_parent.hash,
                height,
                timestamp: genesis.timestamp + height,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            };
            node.index.insert_validated_child(block).unwrap();
            old_parent = block;
        }
        node.active_tip = old_parent;

        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted_with_coinbase_origin(
                crate::transaction::OutPoint {
                    transaction_id: [0x11; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 10_000,
                    locking_script,
                },
                crate::utxo::CoinbaseOrigin {
                    block_hash: origin.hash,
                    height: origin.height,
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;

        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let txid = pool.admit(&node, transaction).unwrap();
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.active_tip_hash(), Some(old_parent.hash));

        // The shorter fork keeps the coinbase origin but moves the candidate
        // height below the maturity threshold.
        let mut fork_parent = origin;
        for height in 2..=98u64 {
            let block = IndexedBlock {
                hash: [height as u8 + 130; 32],
                parent_hash: fork_parent.hash,
                height,
                timestamp: genesis.timestamp + height + 1_000,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            };
            node.index.insert_validated_child(block).unwrap();
            fork_parent = block;
        }
        node.active_tip = fork_parent;

        assert_eq!(pool.revalidate(&node), vec![txid]);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(fork_parent.hash));
        assert!(pool.select(100_000).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_drops_entries_with_unknown_origin_metadata() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction).unwrap();

        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_legacy_unknown_origin(
                crate::transaction::OutPoint {
                    transaction_id: [0x11; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 10_000,
                    locking_script: {
                        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
                        let mut script = SINGLE_KEY_LOCK_TAG.to_vec();
                        script.extend_from_slice(&signing_key.verifying_key().to_bytes());
                        script
                    },
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;
        node.active_tip.hash = [0x0b; 32];
        node.active_tip.height += 1;

        assert_eq!(pool.revalidate(&node), vec![txid]);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_drops_entries_with_invalidated_authorization() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction).unwrap();
        assert_eq!(pool.len(), 1);
        assert!(pool.total_bytes() > 0);

        let replacement_key = SigningKey::from_bytes(&[0x20; 32]);
        let mut replacement_script = SINGLE_KEY_LOCK_TAG.to_vec();
        replacement_script.extend_from_slice(&replacement_key.verifying_key().to_bytes());
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted(
                crate::transaction::OutPoint {
                    transaction_id: [0x11; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 10_000,
                    locking_script: replacement_script,
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;
        node.active_tip.hash = [0x0a; 32];
        node.active_tip.height += 1;

        assert_eq!(pool.revalidate(&node), vec![txid]);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_drops_conflicting_entries_deterministically() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let first = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let second = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let first_id = pool.admit(&node, first).unwrap();
        let second_id = pool.admit(&node, second).unwrap();
        assert_eq!(pool.len(), 2);

        let active = *node.active_tip();
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted(
                crate::transaction::OutPoint {
                    transaction_id: [0x13; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 10_000,
                    locking_script: {
                        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
                        let mut script = SINGLE_KEY_LOCK_TAG.to_vec();
                        script.extend_from_slice(&signing_key.verifying_key().to_bytes());
                        script
                    },
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;
        node.active_tip.hash = [0x08; 32];

        let dropped = pool.revalidate(&node);
        let mut expected_dropped = vec![first_id, second_id];
        expected_dropped.sort_unstable();
        assert_eq!(dropped, expected_dropped);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_retains_valid_entries_when_other_inputs_disappear() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let invalid = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let retained = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let invalid_id = pool.admit(&node, invalid).unwrap();
        let retained_id = pool.admit(&node, retained).unwrap();
        let retained_size = pool
            .select(100_000)
            .into_iter()
            .find(|entry| entry.transaction_id() == retained_id)
            .unwrap()
            .encoded_size();

        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted(
                crate::transaction::OutPoint {
                    transaction_id: [0x12; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 10_000,
                    locking_script: {
                        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
                        let mut script = SINGLE_KEY_LOCK_TAG.to_vec();
                        script.extend_from_slice(&signing_key.verifying_key().to_bytes());
                        script
                    },
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;
        node.active_tip.hash = [0x09; 32];
        node.active_tip.height += 1;

        assert_eq!(pool.revalidate(&node), vec![invalid_id]);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), retained_size);
        assert_eq!(pool.select(100_000)[0].transaction_id(), retained_id);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_allows_admission_against_new_active_tip() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let existing = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let existing_id = pool.admit(&node, existing).unwrap();

        node.active_tip.hash = [0x08; 32];
        node.active_tip.height += 1;

        assert!(matches!(
            pool.admit(
                &node,
                signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000)
            ),
            Err(crate::mempool::MempoolError::StaleChain)
        ));

        assert!(pool.revalidate(&node).is_empty());
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.select(100_000)[0].transaction_id(), existing_id);

        let next = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let next_id = pool.admit(&node, next).unwrap();
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert!(pool
            .select(100_000)
            .iter()
            .any(|entry| entry.transaction_id() == next_id));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_stale_chain_rejection_preserves_existing_entries_and_accounting() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let existing = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let existing_id = pool.admit(&node, existing).unwrap();
        let original_bytes = pool.total_bytes();
        let original_tip = pool.active_tip_hash();

        node.active_tip.hash = [0x08; 32];
        let candidate = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        assert!(matches!(
            pool.admit(&node, candidate),
            Err(crate::mempool::MempoolError::StaleChain)
        ));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.active_tip_hash(), original_tip);
        assert_eq!(pool.select(100_000)[0].transaction_id(), existing_id);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_duplicate_admission_preserves_existing_entry_and_accounting() {
        let root = root();
        let node = mempool_test_node(&root);
        let transaction = signed_mempool_test_transaction(&node);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let txid = pool.admit(&node, transaction.clone()).unwrap();
        let original_bytes = pool.total_bytes();

        assert!(matches!(
            pool.admit(&node, transaction),
            Err(crate::mempool::MempoolError::DuplicateTransaction(duplicate_id))
                if duplicate_id == txid
        ));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        let selected = pool.select(100_000);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].transaction_id(), txid);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_rejects_zero_resource_limits() {
        assert!(matches!(
            Mempool::new(MempoolLimits::new(0, 100_000)),
            Err(crate::mempool::MempoolError::InvalidLimits)
        ));
        assert!(matches!(
            Mempool::new(MempoolLimits::new(10, 0)),
            Err(crate::mempool::MempoolError::InvalidLimits)
        ));
        assert!(Mempool::new(MempoolLimits::new(1, 1)).is_ok());
    }

    #[test]
    fn failed_first_admission_does_not_bind_empty_mempool_to_chain_tip() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let mut missing_input = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        missing_input.inputs[0].previous_output.transaction_id = [0x13; 32];
        assert!(matches!(
            pool.admit(&node, missing_input),
            Err(crate::mempool::MempoolError::StateTransition(
                crate::utxo::UtxoError::MissingInput(_)
            ))
        ));
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), None);

        let valid = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let valid_id = pool.admit(&node, valid).unwrap();
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000)[0].transaction_id(), valid_id);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejected_authorization_preserves_mempool_state_and_spent_inputs() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let existing = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let existing_id = pool.admit(&node, existing).unwrap();
        let original_bytes = pool.total_bytes();

        let mut invalid = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        invalid.inputs[0].unlocking_data[0] ^= 1;
        assert!(matches!(
            pool.admit(&node, invalid),
            Err(crate::mempool::MempoolError::Authorization(_))
        ));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000)[0].transaction_id(), existing_id);

        let valid = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let valid_id = pool.admit(&node, valid).unwrap();
        assert_eq!(pool.len(), 2);
        assert_eq!(
            pool.total_bytes(),
            original_bytes + pool.select(100_000)[1].encoded_size()
        );
        assert!(pool
            .select(100_000)
            .iter()
            .any(|entry| entry.transaction_id() == valid_id));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_missing_input_rejection_preserves_existing_entries_and_accounting() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let existing = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let existing_id = pool.admit(&node, existing.clone()).unwrap();
        let original_bytes = pool.total_bytes();

        let mut missing_input = existing;
        missing_input.inputs[0].previous_output.transaction_id = [0x13; 32];
        assert!(matches!(
            pool.admit(&node, missing_input),
            Err(crate::mempool::MempoolError::StateTransition(
                crate::utxo::UtxoError::MissingInput(_)
            ))
        ));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000)[0].transaction_id(), existing_id);

        let valid = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let valid_id = pool.admit(&node, valid).unwrap();
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert!(pool
            .select(100_000)
            .iter()
            .any(|entry| entry.transaction_id() == valid_id));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_insufficient_fee_rejection_preserves_existing_entries_and_accounting() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let existing = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let existing_id = pool.admit(&node, existing).unwrap();
        let original_bytes = pool.total_bytes();

        let insufficient_fee = signed_mempool_test_transaction_for(&node, [0x12; 32], 10_001);
        assert!(matches!(
            pool.admit(&node, insufficient_fee),
            Err(crate::mempool::MempoolError::StateTransition(
                crate::utxo::UtxoError::Value(
                    crate::transaction::TransactionError::OutputsExceedInputs {
                        inputs: 10_000,
                        outputs: 10_001
                    }
                )
            ))
        ));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000)[0].transaction_id(), existing_id);

        let valid = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let valid_id = pool.admit(&node, valid).unwrap();
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert!(pool
            .select(100_000)
            .iter()
            .any(|entry| entry.transaction_id() == valid_id));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_duplicate_input_rejection_preserves_existing_entries_and_accounting() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let existing = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let existing_id = pool.admit(&node, existing).unwrap();
        let original_bytes = pool.total_bytes();

        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut duplicate_input = Transaction {
            version: 1,
            inputs: vec![
                TxInput {
                    previous_output: crate::transaction::OutPoint {
                        transaction_id: [0x12; 32],
                        output_index: 0,
                    },
                    unlocking_data: vec![0; crate::signature::ED25519_SIGNATURE_LENGTH],
                    sequence: u32::MAX,
                };
                2
            ],
            outputs: vec![TxOutput {
                value: 9_000,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        };
        let previous = &node
            .utxos()
            .get(&duplicate_input.inputs[0].previous_output)
            .unwrap()
            .output;
        for index in 0..duplicate_input.inputs.len() {
            let preimage =
                build_signing_preimage(&duplicate_input, index, previous, node.network_id())
                    .unwrap();
            duplicate_input.inputs[index].unlocking_data =
                signing_key.sign(&preimage).to_bytes().to_vec();
        }

        assert!(matches!(
            pool.admit(&node, duplicate_input),
            Err(crate::mempool::MempoolError::StateTransition(
                crate::utxo::UtxoError::DuplicateInput(_)
            ))
        ));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000)[0].transaction_id(), existing_id);

        let valid = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let valid_id = pool.admit(&node, valid).unwrap();
        assert_eq!(pool.len(), 2);
        assert!(pool
            .select(100_000)
            .iter()
            .any(|entry| entry.transaction_id() == valid_id));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_capacity_rejection_preserves_existing_entries_and_accounting() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(1, 100_000)).unwrap();
        let first = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let second = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let first_id = pool.admit(&node, first).unwrap();
        let original_bytes = pool.total_bytes();

        assert!(matches!(
            pool.admit(&node, second),
            Err(crate::mempool::MempoolError::PoolFull)
        ));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000).len(), 1);
        assert_eq!(pool.select(100_000)[0].transaction_id(), first_id);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_selection_breaks_equal_fee_rate_ties_by_transaction_id() {
        let root = root();
        let node = mempool_test_node(&root);
        let first = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let second = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let mut forward = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let mut reverse = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let first_id = forward.admit(&node, first.clone()).unwrap();
        let second_id = forward.admit(&node, second.clone()).unwrap();
        reverse.admit(&node, second).unwrap();
        reverse.admit(&node, first).unwrap();

        let forward_ids: Vec<_> = forward
            .select(100_000)
            .into_iter()
            .map(|entry| entry.transaction_id())
            .collect();
        let reverse_ids: Vec<_> = reverse
            .select(100_000)
            .into_iter()
            .map(|entry| entry.transaction_id())
            .collect();

        assert_eq!(forward_ids, reverse_ids);
        assert_eq!(forward_ids, {
            let mut ids = vec![first_id, second_id];
            ids.sort();
            ids
        });

        let first_size = forward.select(100_000)[0].encoded_size();
        let second_size = forward.select(100_000)[1].encoded_size();
        assert_eq!(first_size, second_size);
        let expected_first = first_id.min(second_id);
        let forward_limited = forward.select(first_size);
        let reverse_limited = reverse.select(first_size);
        assert_eq!(forward_limited.len(), 1);
        assert_eq!(reverse_limited.len(), 1);
        assert_eq!(forward_limited[0].transaction_id(), expected_first);
        assert_eq!(reverse_limited[0].transaction_id(), expected_first);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_selection_prioritizes_fee_rate_with_deterministic_ties() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let low_fee = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_500);
        let high_fee = signed_mempool_test_transaction_for(&node, [0x12; 32], 8_000);
        let low_fee_id = pool.admit(&node, low_fee).unwrap();
        let high_fee_id = pool.admit(&node, high_fee).unwrap();

        let low_entry = pool
            .select(100_000)
            .into_iter()
            .find(|entry| entry.transaction_id() == low_fee_id)
            .unwrap();
        let high_entry = pool
            .select(100_000)
            .into_iter()
            .find(|entry| entry.transaction_id() == high_fee_id)
            .unwrap();
        assert_eq!(low_entry.encoded_size(), high_entry.encoded_size());
        assert!(high_entry.fee() > low_entry.fee());

        let selected = pool.select(high_entry.encoded_size());
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].transaction_id(), high_fee_id);
        fs::remove_dir_all(root).unwrap();
    }

    fn signed_mempool_test_transaction_for(
        node: &NodeChainstate,
        previous_transaction_id: [u8; 32],
        output_value: u64,
    ) -> Transaction {
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut transaction = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::transaction::OutPoint {
                    transaction_id: previous_transaction_id,
                    output_index: 0,
                },
                unlocking_data: vec![0; crate::signature::ED25519_SIGNATURE_LENGTH],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: output_value,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        };
        let previous = &node
            .utxos()
            .get(&transaction.inputs[0].previous_output)
            .unwrap()
            .output;
        let preimage =
            build_signing_preimage(&transaction, 0, previous, node.network_id()).unwrap();
        transaction.inputs[0].unlocking_data = signing_key.sign(&preimage).to_bytes().to_vec();
        transaction
    }

    #[test]
    fn reorganization_reconciliation_prefers_existing_mempool_entry_over_conflicting_disconnected_transaction(
    ) {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let existing = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let existing_id = pool.admit(&node, existing).unwrap();
        let disconnected = signed_mempool_test_transaction_for(&node, [0x12; 32], 8_000);
        let disconnected_id =
            transaction_id(&disconnected, validation().transaction_limits).unwrap();
        assert_ne!(existing_id, disconnected_id);

        let dropped = pool.reconcile_reorganization(&node, [disconnected]);

        assert_eq!(dropped, vec![disconnected_id]);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), pool.select(100_000)[0].encoded_size());
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000).len(), 1);
        assert_eq!(pool.select(100_000)[0].transaction_id(), existing_id);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reorganization_reconciliation_deduplicates_disconnected_mempool_transaction() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction.clone()).unwrap();
        let bytes_before = pool.total_bytes();

        let dropped = pool.reconcile_reorganization(&node, [transaction]);

        assert!(dropped.is_empty());
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), bytes_before);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000).len(), 1);
        assert_eq!(pool.select(100_000)[0].transaction_id(), txid);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reorganization_reconciliation_drops_mempool_conflict_with_new_active_branch() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let mempool_transaction = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let mempool_id = pool.admit(&node, mempool_transaction).unwrap();
        assert_eq!(pool.len(), 1);

        // Model the replacement branch consuming the same input with a
        // different transaction before reconciling the pool.
        let branch_transaction = signed_mempool_test_transaction_for(&node, [0x12; 32], 8_000);
        let branch_id =
            transaction_id(&branch_transaction, validation().transaction_limits).unwrap();
        node.utxos
            .apply_transaction(&branch_transaction, branch_id)
            .unwrap();
        node.active_tip.hash = [8; 32];
        node.active_tip.height += 1;

        let dropped = pool.reconcile_reorganization(&node, std::iter::empty());

        assert_eq!(dropped, vec![mempool_id]);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn accepted_non_mining_block_revalidates_mempool_after_commit() {
        use crate::mining_service::{
            accept_block_with_mempool, build_active_coinbase, publish_active_work,
        };
        use crate::work_registry::NodeWorkRegistry;

        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction.clone()).unwrap();
        let original_tip = *node.active_tip();
        let coinbase = build_active_coinbase(&node, 1_000, vec![0x51])
            .unwrap()
            .transaction;
        let transactions = vec![coinbase, transaction];
        let timestamp = original_tip.timestamp + 1;
        let registry = NodeWorkRegistry::default();
        let work = publish_active_work(&node, &registry, &transactions, timestamp, timestamp, 1, 1)
            .unwrap();

        let (connected, _journal_sequence, dropped) = accept_block_with_mempool(
            &mut node,
            &AcceptAll,
            &work.header,
            &transactions,
            timestamp,
            &mut pool,
        )
        .unwrap();

        assert_eq!(connected.height, 1);
        assert_eq!(node.active_tip().hash, connected.block_hash);
        assert_ne!(node.active_tip().hash, original_tip.hash);
        assert_eq!(dropped, vec![txid]);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn accepted_non_mining_block_retains_unconfirmed_valid_mempool_entry() {
        use crate::mining_service::{
            accept_block_with_mempool, build_active_coinbase, publish_active_work,
        };
        use crate::work_registry::NodeWorkRegistry;

        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let confirmed = signed_mempool_test_transaction(&node);
        let confirmed_id = pool.admit(&node, confirmed.clone()).unwrap();
        let unconfirmed = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let unconfirmed_id = pool.admit(&node, unconfirmed.clone()).unwrap();
        let unconfirmed_size = pool
            .select(100_000)
            .into_iter()
            .find(|entry| entry.transaction_id() == unconfirmed_id)
            .unwrap()
            .encoded_size();
        let original_tip = *node.active_tip();
        let coinbase = build_active_coinbase(&node, 1_000, vec![0x51])
            .unwrap()
            .transaction;
        let transactions = vec![coinbase, confirmed];
        let timestamp = original_tip.timestamp + 1;
        let registry = NodeWorkRegistry::default();
        let work = publish_active_work(&node, &registry, &transactions, timestamp, timestamp, 1, 1)
            .unwrap();

        let (_connected, _journal_sequence, dropped) = accept_block_with_mempool(
            &mut node,
            &AcceptAll,
            &work.header,
            &transactions,
            timestamp,
            &mut pool,
        )
        .unwrap();

        assert_eq!(dropped, vec![confirmed_id]);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), unconfirmed_size);
        assert_eq!(pool.select(100_000)[0].transaction_id(), unconfirmed_id);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejected_non_mining_block_does_not_mutate_mempool() {
        use crate::mining_service::{
            accept_block_with_mempool, build_active_coinbase, MiningServiceError,
        };

        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction).unwrap();
        let original_tip = *node.active_tip();
        let original_bytes = pool.total_bytes();
        let coinbase = build_active_coinbase(&node, 1_000, vec![0x51])
            .unwrap()
            .transaction;
        let coinbase_id = transaction_id(&coinbase, validation().transaction_limits).unwrap();
        let merkle_root = transaction_merkle_root(&[coinbase_id]).unwrap();
        let header = BlockHeader {
            version: 2,
            previous_block_hash: original_tip.hash,
            transaction_merkle_root: merkle_root,
            timestamp: original_tip.timestamp + 1,
            target: [0xff; 32],
            nonce: 0,
        };

        let result = accept_block_with_mempool(
            &mut node,
            &AcceptAll,
            &header,
            &[coinbase],
            header.timestamp,
            &mut pool,
        );

        assert!(matches!(
            result,
            Err(MiningServiceError::Chainstate(
                NodeChainstateError::Validation(BlockValidationError::UnsupportedHeaderVersion(2))
            ))
        ));
        assert_eq!(*node.active_tip(), original_tip);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.select(100_000)[0].transaction_id(), txid);
        assert_eq!(pool.active_tip_hash(), Some(original_tip.hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejected_miner_candidate_does_not_mutate_mempool() {
        use crate::mining_service::{accept_miner_candidate_with_mempool, MiningServiceError};
        use crate::pow_engine::PowEngine;
        use crate::work_protocol::{CandidateBlock, MiningWork};
        use crate::work_registry::NodeWorkRegistry;

        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction.clone()).unwrap();
        let original_tip = *node.active_tip();
        let original_bytes = pool.total_bytes();

        let work = MiningWork {
            job_id: 1,
            key: b"test-key".to_vec(),
            header: BlockHeader {
                version: 2,
                previous_block_hash: original_tip.hash,
                transaction_merkle_root: [3; 32],
                timestamp: original_tip.timestamp + 1,
                target: [0xff; 32],
                nonce: 0,
            },
            pow_limit: [0xff; 32],
            max_attempts: 1,
        };
        let candidate = CandidateBlock {
            job_id: work.job_id,
            header: work.header.clone(),
            digest: [1; 32],
        };
        let registry = NodeWorkRegistry::default();
        registry.publish(work).unwrap();

        struct AcceptAll;
        impl PowEngine for AcceptAll {
            type Error = std::convert::Infallible;

            fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<[u8; 32], Self::Error> {
                Ok([1; 32])
            }
        }

        let result = accept_miner_candidate_with_mempool(
            &mut node,
            &registry,
            &AcceptAll,
            &candidate,
            &[transaction],
            original_tip.timestamp + 1,
            &mut pool,
        );

        assert!(matches!(
            result,
            Err(MiningServiceError::Chainstate(
                NodeChainstateError::Validation(BlockValidationError::UnsupportedHeaderVersion(2))
            ))
        ));
        assert_eq!(*node.active_tip(), original_tip);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), original_bytes);
        assert_eq!(pool.select(100_000)[0].transaction_id(), txid);
        assert_eq!(pool.active_tip_hash(), Some(original_tip.hash));
        assert_eq!(registry.active_work().unwrap().job_id, 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn accepted_miner_candidate_revalidates_mempool_after_commit() {
        use crate::mining_service::{
            accept_miner_candidate_with_mempool, build_active_coinbase, publish_active_work,
        };
        use crate::pow_engine::PowEngine;
        use crate::work_protocol::CandidateBlock;
        use crate::work_registry::NodeWorkRegistry;

        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction.clone()).unwrap();
        let original_tip = *node.active_tip();

        let coinbase = build_active_coinbase(&node, 1_000, vec![0x51])
            .unwrap()
            .transaction;
        let transactions = vec![coinbase, transaction];
        let timestamp = original_tip.timestamp + 1;
        let registry = NodeWorkRegistry::default();
        let work = publish_active_work(&node, &registry, &transactions, timestamp, timestamp, 1, 1)
            .unwrap();
        let candidate = CandidateBlock {
            job_id: work.job_id,
            header: work.header.clone(),
            digest: [1; 32],
        };

        struct AcceptAll;
        impl PowEngine for AcceptAll {
            type Error = std::convert::Infallible;

            fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<[u8; 32], Self::Error> {
                Ok([1; 32])
            }
        }

        let (accepted, dropped) = accept_miner_candidate_with_mempool(
            &mut node,
            &registry,
            &AcceptAll,
            &candidate,
            &transactions,
            timestamp,
            &mut pool,
        )
        .unwrap();

        assert_eq!(accepted.connected.height, 1);
        assert_eq!(node.active_tip().hash, accepted.connected.block_hash);
        assert_ne!(node.active_tip().hash, original_tip.hash);
        assert_eq!(dropped, vec![txid]);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert!(accepted.work_invalidated);
        assert!(registry.active_work().is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn accepted_block_revalidation_keeps_unconfirmed_valid_mempool_entries() {
        use crate::mining_service::{
            accept_miner_candidate_with_mempool, build_active_coinbase, publish_active_work,
        };
        use crate::pow_engine::PowEngine;
        use crate::work_protocol::CandidateBlock;
        use crate::work_registry::NodeWorkRegistry;

        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let confirmed = signed_mempool_test_transaction(&node);
        let confirmed_id = pool.admit(&node, confirmed.clone()).unwrap();
        let unconfirmed = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let unconfirmed_id = pool.admit(&node, unconfirmed.clone()).unwrap();
        let unconfirmed_size = pool
            .select(100_000)
            .into_iter()
            .find(|entry| entry.transaction_id() == unconfirmed_id)
            .unwrap()
            .encoded_size();
        let original_tip = *node.active_tip();

        let coinbase = build_active_coinbase(&node, 1_000, vec![0x51])
            .unwrap()
            .transaction;
        let transactions = vec![coinbase, confirmed];
        let timestamp = original_tip.timestamp + 1;
        let registry = NodeWorkRegistry::default();
        let work = publish_active_work(&node, &registry, &transactions, timestamp, timestamp, 1, 1)
            .unwrap();
        let candidate = CandidateBlock {
            job_id: work.job_id,
            header: work.header.clone(),
            digest: [1; 32],
        };

        struct AcceptAll;
        impl PowEngine for AcceptAll {
            type Error = std::convert::Infallible;

            fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<[u8; 32], Self::Error> {
                Ok([1; 32])
            }
        }

        let (accepted, dropped) = accept_miner_candidate_with_mempool(
            &mut node,
            &registry,
            &AcceptAll,
            &candidate,
            &transactions,
            timestamp,
            &mut pool,
        )
        .unwrap();

        assert_eq!(accepted.connected.height, 1);
        assert_eq!(dropped, vec![confirmed_id]);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), unconfirmed_size);
        assert_eq!(pool.select(100_000)[0].transaction_id(), unconfirmed_id);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert!(accepted.work_invalidated);
        assert!(registry.active_work().is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_work_publication_includes_selected_transactions_and_validated_fees() {
        use crate::mining_service::{build_active_coinbase, publish_active_mempool_work};
        use crate::work_registry::NodeWorkRegistry;

        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction.clone()).unwrap();
        let selected = pool.select(100_000);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].transaction_id(), txid);
        assert_eq!(selected[0].fee(), 1_000);

        let payout_script = vec![0x51];
        let expected_coinbase = build_active_coinbase(&node, 1_000, payout_script.clone())
            .unwrap()
            .transaction;
        let coinbase_id = transaction_id(
            &expected_coinbase,
            node.validation_params().transaction_limits,
        )
        .unwrap();
        let expected_root = transaction_merkle_root(&[coinbase_id, txid]).unwrap();

        let timestamp = node.active_tip().timestamp + 1;
        let (assembled_work, assembled_transactions) =
            crate::mining_service::build_active_mempool_work(
                &node,
                &pool,
                payout_script.clone(),
                100_000,
                timestamp,
                timestamp,
                41,
                1,
            )
            .unwrap();
        assert_eq!(
            assembled_transactions
                .iter()
                .map(|transaction| transaction_id(
                    transaction,
                    node.validation_params().transaction_limits
                )
                .unwrap())
                .collect::<Vec<_>>(),
            vec![coinbase_id, txid]
        );
        assert_eq!(assembled_work.header.transaction_merkle_root, expected_root);

        let registry = NodeWorkRegistry::default();
        let work = crate::mining_service::publish_active_mempool_work(
            &node,
            &registry,
            &pool,
            payout_script,
            100_000,
            timestamp,
            timestamp,
            42,
            1,
        )
        .unwrap();

        assert_eq!(work.job_id, 42);
        assert_eq!(work.header.previous_block_hash, node.active_tip().hash);
        assert_eq!(work.header.transaction_merkle_root, expected_root);
        assert_eq!(registry.active_work().unwrap().header, work.header);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_work_publication_rejects_stale_pool_without_publishing_work() {
        use crate::mining_service::{publish_active_mempool_work, MiningServiceError};
        use crate::work_registry::NodeWorkRegistry;

        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        pool.admit(&node, signed_mempool_test_transaction(&node))
            .unwrap();

        let registry = NodeWorkRegistry::default();
        let parent_timestamp = node.active_tip.timestamp;
        let published = publish_active_mempool_work(
            &node,
            &registry,
            &pool,
            vec![0x51],
            100_000,
            parent_timestamp + 1,
            parent_timestamp + 1,
            1,
            1,
        )
        .unwrap();

        node.active_tip.hash = [8; 32];
        node.active_tip.height += 1;
        let result = publish_active_mempool_work(
            &node,
            &registry,
            &pool,
            vec![0x51],
            100_000,
            parent_timestamp + 2,
            parent_timestamp + 2,
            2,
            1,
        );

        assert!(matches!(result, Err(MiningServiceError::MempoolStale)));
        assert_eq!(registry.active_work().unwrap(), published);
        assert_eq!(pool.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_mempool_work_build_preserves_active_job() {
        use crate::mining_service::{publish_active_mempool_work, MiningServiceError};
        use crate::mining_template::MiningTemplateError;
        use crate::timestamp::TimestampValidationError;
        use crate::work_registry::NodeWorkRegistry;

        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        pool.admit(&node, signed_mempool_test_transaction(&node))
            .unwrap();
        let registry = NodeWorkRegistry::default();
        let parent_timestamp = node.active_tip().timestamp;

        let published = publish_active_mempool_work(
            &node,
            &registry,
            &pool,
            vec![0x51],
            100_000,
            parent_timestamp + 1,
            parent_timestamp + 1,
            1,
            1,
        )
        .unwrap();
        assert_eq!(registry.active_work().unwrap(), published);

        let result = publish_active_mempool_work(
            &node,
            &registry,
            &pool,
            vec![0x51],
            100_000,
            parent_timestamp,
            parent_timestamp + 1,
            2,
            1,
        );

        assert!(matches!(
            result,
            Err(MiningServiceError::Template(
                MiningTemplateError::Timestamp(
                    TimestampValidationError::MedianTimePastViolation { .. }
                )
            ))
        ));
        assert_eq!(registry.active_work().unwrap(), published);
        assert_eq!(pool.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_drops_spend_when_previous_output_value_changes() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction).unwrap();
        assert_eq!(pool.select(100_000)[0].fee(), 1_000);
        assert!(pool.total_bytes() > 0);

        // The signature commits to the previous output, including its value.
        // A replacement chain with a different value at this outpoint must
        // therefore invalidate the old spend rather than refresh its fee.
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut replacement_utxos = UtxoSet::new();
        replacement_utxos
            .insert_trusted(
                crate::transaction::OutPoint {
                    transaction_id: [0x11; 32],
                    output_index: 0,
                },
                TxOutput {
                    value: 9_500,
                    locking_script,
                },
            )
            .unwrap();
        node.utxos = replacement_utxos;
        node.active_tip.hash = [0x08; 32];
        node.active_tip.height += 1;

        assert_eq!(pool.revalidate(&node), vec![txid]);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_retains_valid_entry_and_rebinds_tip() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction).unwrap();
        assert_eq!(pool.select(100_000)[0].fee(), 1_000);

        let mut updated_node = node;
        updated_node.active_tip.hash = [8; 32];
        updated_node.active_tip.height += 1;

        assert!(pool.revalidate(&updated_node).is_empty());
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.active_tip_hash(), Some([8; 32]));
        let retained = pool.select(100_000);
        assert_eq!(retained[0].transaction_id(), txid);
        assert_eq!(retained[0].fee(), 1_000);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_drops_multiple_confirmed_entries_in_transaction_id_order() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let first = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let second = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let first_id = pool.admit(&node, first.clone()).unwrap();
        let second_id = pool.admit(&node, second.clone()).unwrap();

        node.utxos.apply_transaction(&first, first_id).unwrap();
        node.utxos.apply_transaction(&second, second_id).unwrap();
        node.active_tip.hash = [8; 32];
        node.active_tip.height += 1;

        let mut expected_dropped = vec![first_id, second_id];
        expected_dropped.sort();
        assert_eq!(pool.revalidate(&node), expected_dropped);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_revalidation_drops_transaction_confirmed_on_new_tip() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction.clone()).unwrap();

        node.utxos.apply_transaction(&transaction, txid).unwrap();
        node.active_tip.hash = [8; 32];
        node.active_tip.height += 1;

        assert_eq!(pool.revalidate(&node), vec![txid]);
        assert!(pool.is_empty());
        assert_eq!(pool.total_bytes(), 0);
        assert_eq!(pool.active_tip_hash(), Some([8; 32]));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_selection_skips_oversized_high_fee_rate_entry_and_continues() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let smaller = signed_mempool_test_transaction_for(&node, [0x11; 32], 9_000);
        let smaller_id = pool.admit(&node, smaller).unwrap();

        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut larger = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::transaction::OutPoint {
                    transaction_id: [0x12; 32],
                    output_index: 0,
                },
                unlocking_data: vec![0; crate::signature::ED25519_SIGNATURE_LENGTH],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 1_000,
                locking_script: vec![0x51; 256],
            }],
            lock_time: 0,
        };
        let previous = &node
            .utxos()
            .get(&larger.inputs[0].previous_output)
            .unwrap()
            .output;
        let preimage = build_signing_preimage(&larger, 0, previous, node.network_id()).unwrap();
        larger.inputs[0].unlocking_data = signing_key.sign(&preimage).to_bytes().to_vec();
        let larger_id = pool.admit(&node, larger).unwrap();

        let smaller_size = pool
            .select(100_000)
            .into_iter()
            .find(|entry| entry.transaction_id() == smaller_id)
            .unwrap()
            .encoded_size();
        let larger_entry = pool
            .select(100_000)
            .into_iter()
            .find(|entry| entry.transaction_id() == larger_id)
            .unwrap();
        assert!(larger_entry.encoded_size() > smaller_size);
        assert!(
            u128::from(larger_entry.fee()) * smaller_size as u128
                > 1_000u128 * larger_entry.encoded_size() as u128
        );

        let selected = pool.select(smaller_size);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].transaction_id(), smaller_id);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_selection_is_read_only_for_pool_accounting_and_conflicts() {
        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        let txid = pool.admit(&node, transaction).unwrap();
        let bytes_before_selection = pool.total_bytes();
        let tip_before_selection = pool.active_tip_hash();

        let first_selection = pool.select(100_000);
        let second_selection = pool.select(100_000);

        assert_eq!(first_selection, second_selection);
        assert_eq!(first_selection.len(), 1);
        assert_eq!(first_selection[0].transaction_id(), txid);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), bytes_before_selection);
        assert_eq!(pool.active_tip_hash(), tip_before_selection);

        let conflicting = signed_mempool_test_transaction_for(&node, [0x11; 32], 8_000);
        assert!(matches!(
            pool.admit(&node, conflicting),
            Err(crate::mempool::MempoolError::ConflictingInput(_))
        ));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), bytes_before_selection);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reorganize_to_rejects_active_tip_without_mutating_chainstate() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let active_tip = *node.active_tip();
        let active_utxos = node.utxos.clone();
        let active_index = node.index.clone();
        let active_undo = node.tip_undo.clone();

        let result = node.reorganize_to(&AcceptAll, &active_tip.hash, active_tip.timestamp + 1);

        assert!(matches!(
            result,
            Err(NodeChainstateError::Reorganization(
                ReorganizationCommitError::Stage(ReorganizationStageError::PlanMismatch)
            ))
        ));
        assert_eq!(*node.active_tip(), active_tip);
        assert_eq!(node.utxos(), &active_utxos);
        assert_eq!(node.index, active_index);
        assert_eq!(node.tip_undo(), &active_undo);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reorganize_to_disconnects_active_branch_and_recovers_replacement_branch() {
        struct NoncePow;
        impl crate::pow_engine::PowEngine for NoncePow {
            type Error = std::convert::Infallible;

            fn hash(&self, _key: &[u8], input: &[u8]) -> Result<[u8; 32], Self::Error> {
                let nonce = u64::from_le_bytes(input[108..116].try_into().unwrap());
                Ok([nonce as u8; 32])
            }
        }

        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = *node.active_tip();
        let initial_utxos = node.utxos().clone();
        node.block_store
            .put_block(&genesis.hash, &genesis_block(), limits())
            .unwrap();

        let make_coinbase = |lock_time| Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time,
        };

        // Establish a real active branch that the replacement must disconnect.
        let active_coinbase = make_coinbase(1);
        let active_txid =
            transaction_id(&active_coinbase, validation().transaction_limits).unwrap();
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut parent_locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        parent_locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut disconnected_spend = signed_mempool_test_transaction(&node);
        disconnected_spend.outputs[0].locking_script = parent_locking_script;
        let parent_previous = &node
            .utxos()
            .get(&disconnected_spend.inputs[0].previous_output)
            .unwrap()
            .output;
        let parent_preimage =
            build_signing_preimage(&disconnected_spend, 0, parent_previous, node.network_id())
                .unwrap();
        disconnected_spend.inputs[0].unlocking_data =
            signing_key.sign(&parent_preimage).to_bytes().to_vec();
        let disconnected_spend_id =
            transaction_id(&disconnected_spend, validation().transaction_limits).unwrap();
        let mut disconnected_child = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::transaction::OutPoint {
                    transaction_id: disconnected_spend_id,
                    output_index: 0,
                },
                unlocking_data: vec![0; crate::signature::ED25519_SIGNATURE_LENGTH],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 8_000,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        };
        let mut staged = node.utxos().clone();
        staged
            .apply_transaction(&disconnected_spend, disconnected_spend_id)
            .unwrap();
        let child_previous = &staged
            .get(&disconnected_child.inputs[0].previous_output)
            .unwrap()
            .output;
        let child_preimage =
            build_signing_preimage(&disconnected_child, 0, child_previous, node.network_id())
                .unwrap();
        disconnected_child.inputs[0].unlocking_data =
            signing_key.sign(&child_preimage).to_bytes().to_vec();
        let disconnected_child_id =
            transaction_id(&disconnected_child, validation().transaction_limits).unwrap();
        let active_header = BlockHeader {
            version: 1,
            previous_block_hash: genesis.hash,
            transaction_merkle_root: transaction_merkle_root(&[
                active_txid,
                disconnected_spend_id,
                disconnected_child_id,
            ])
            .unwrap(),
            timestamp: genesis.timestamp + 1,
            target: [0xff; 32],
            nonce: 1,
        };
        node.accept_block(
            &NoncePow,
            &active_header,
            &[
                active_coinbase,
                disconnected_spend.clone(),
                disconnected_child.clone(),
            ],
            genesis.timestamp + 100,
        )
        .unwrap();
        let active_hash = [1; 32];
        let active_outpoint = crate::transaction::OutPoint {
            transaction_id: active_txid,
            output_index: 0,
        };
        assert!(node.utxos().get(&active_outpoint).is_some());

        // Build a two-block competing branch from genesis, giving it more work.
        let side_one = make_coinbase(2);
        let side_one_id = transaction_id(&side_one, validation().transaction_limits).unwrap();
        let side_one_header = BlockHeader {
            version: 1,
            previous_block_hash: genesis.hash,
            transaction_merkle_root: transaction_merkle_root(&[side_one_id]).unwrap(),
            timestamp: genesis.timestamp + 1,
            target: [0xff; 32],
            nonce: 2,
        };
        let side_one_hash = [2; 32];
        node.block_store
            .put_block(
                &side_one_hash,
                &Block {
                    header: side_one_header.clone(),
                    transactions: vec![side_one.serialize().unwrap()],
                },
                limits(),
            )
            .unwrap();
        node.index
            .insert_validated_child(IndexedBlock {
                hash: side_one_hash,
                parent_hash: genesis.hash,
                height: 1,
                timestamp: side_one_header.timestamp,
                target: side_one_header.target,
                cumulative_subsidy_issued: 500_000_000,
            })
            .unwrap();

        let side_two = make_coinbase(3);
        let side_two_id = transaction_id(&side_two, validation().transaction_limits).unwrap();
        let side_two_header = BlockHeader {
            version: 1,
            previous_block_hash: side_one_hash,
            transaction_merkle_root: transaction_merkle_root(&[side_two_id]).unwrap(),
            timestamp: genesis.timestamp + 2,
            target: [0xff; 32],
            nonce: 3,
        };
        let side_two_hash = [3; 32];
        node.block_store
            .put_block(
                &side_two_hash,
                &Block {
                    header: side_two_header.clone(),
                    transactions: vec![side_two.serialize().unwrap()],
                },
                limits(),
            )
            .unwrap();
        node.index
            .insert_validated_child(IndexedBlock {
                hash: side_two_hash,
                parent_hash: side_one_hash,
                height: 2,
                timestamp: side_two_header.timestamp,
                target: side_two_header.target,
                cumulative_subsidy_issued: 1_000_000_000,
            })
            .unwrap();

        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let preexisting = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let preexisting_id = pool.admit(&node, preexisting).unwrap();
        let pool_bytes_before_failure = pool.total_bytes();
        let pool_entries_before_failure = pool.select(100_000);

        // A missing disconnected body must fail before the durable reorganization
        // or mempool reconciliation can change either state.
        let active_block = node.block_store.get_block(&active_hash, limits()).unwrap();
        let active_tip_before_failure = *node.active_tip();
        let utxos_before_failure = node.utxos().clone();
        let undo_before_failure = node.tip_undo().clone();
        fs::remove_file(root.join("blocks").join(format!("{}.blk", "01".repeat(32)))).unwrap();

        let failure = crate::mining_service::reorganize_to_best_work_tip_with_mempool(
            &mut node,
            &NoncePow,
            genesis.timestamp + 100,
            &mut pool,
        );
        assert!(matches!(
            failure,
            Err(crate::mining_service::MiningServiceError::ReorganizationBlocks(_))
        ));
        assert_eq!(*node.active_tip(), active_tip_before_failure);
        assert_eq!(node.utxos(), &utxos_before_failure);
        assert_eq!(node.tip_undo(), &undo_before_failure);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), pool_bytes_before_failure);
        assert_eq!(pool.active_tip_hash(), Some(active_tip_before_failure.hash));
        assert_eq!(
            pool.select(100_000).len(),
            pool_entries_before_failure.len()
        );
        assert_eq!(pool.select(100_000)[0].transaction_id(), preexisting_id);

        node.block_store
            .put_block(&active_hash, &active_block, limits())
            .unwrap();

        // A present but undecodable disconnected body must provide the same
        // preflight guarantee as a missing body.
        fs::write(
            root.join("blocks").join(format!("{}.blk", "01".repeat(32))),
            b"not a valid stored block",
        )
        .unwrap();
        let decode_failure = crate::mining_service::reorganize_to_best_work_tip_with_mempool(
            &mut node,
            &NoncePow,
            genesis.timestamp + 100,
            &mut pool,
        );
        assert!(matches!(
            decode_failure,
            Err(crate::mining_service::MiningServiceError::ReorganizationBlocks(_))
        ));
        assert_eq!(*node.active_tip(), active_tip_before_failure);
        assert_eq!(node.utxos(), &utxos_before_failure);
        assert_eq!(node.tip_undo(), &undo_before_failure);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), pool_bytes_before_failure);
        assert_eq!(pool.active_tip_hash(), Some(active_tip_before_failure.hash));
        assert_eq!(
            pool.select(100_000).len(),
            pool_entries_before_failure.len()
        );
        assert_eq!(pool.select(100_000)[0].transaction_id(), preexisting_id);

        fs::remove_file(root.join("blocks").join(format!("{}.blk", "01".repeat(32)))).unwrap();
        node.block_store
            .put_block(&active_hash, &active_block, limits())
            .unwrap();

        let (committed, dropped) = crate::mining_service::reorganize_to_best_work_tip_with_mempool(
            &mut node,
            &NoncePow,
            genesis.timestamp + 100,
            &mut pool,
        )
        .unwrap();
        let (plan, sequence) = committed.expect("the indexed side branch has greater work");
        assert!(dropped.is_empty());
        assert_eq!(pool.len(), 3);
        assert_eq!(pool.active_tip_hash(), Some(side_two_hash));
        let recovered_package = pool.select(100_000);
        assert_eq!(recovered_package.len(), 3);
        assert!(recovered_package
            .iter()
            .any(|entry| entry.transaction_id() == preexisting_id));
        assert!(recovered_package
            .iter()
            .any(|entry| entry.transaction_id() == disconnected_spend_id));
        assert!(recovered_package
            .iter()
            .any(|entry| entry.transaction_id() == disconnected_child_id));
        assert_eq!(plan.common_ancestor, genesis.hash);
        assert_eq!(plan.disconnect, vec![active_hash]);
        assert_eq!(plan.connect, vec![side_one_hash, side_two_hash]);
        assert_eq!(sequence, 2);
        assert_eq!(node.active_tip().hash, side_two_hash);
        assert_eq!(node.active_tip().height, 2);
        assert!(node.utxos().get(&active_outpoint).is_none());
        assert!(node
            .utxos()
            .get(&crate::transaction::OutPoint {
                transaction_id: side_one_id,
                output_index: 0,
            })
            .is_some());
        assert!(node
            .utxos()
            .get(&crate::transaction::OutPoint {
                transaction_id: side_two_id,
                output_index: 0,
            })
            .is_some());
        assert_ne!(node.tip_undo(), &BlockUndo::default());

        let expected_utxos = node.utxos().clone();
        let expected_tip = *node.active_tip();
        let expected_undo = node.tip_undo().clone();
        drop(node);

        let recovered = NodeChainstate::recover_with_consensus(
            BlockStore::open(root.join("blocks")).unwrap(),
            root.join("chainstate.wal"),
            config(genesis.hash),
            &initial_utxos,
            &NoncePow,
            genesis.timestamp + 100,
            |_id, block, _transactions, _utxos| {
                Ok::<_, std::convert::Infallible>((
                    IndexedBlock {
                        hash: genesis.hash,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        )
        .unwrap();

        assert_eq!(*recovered.active_tip(), expected_tip);
        assert_eq!(recovered.utxos(), &expected_utxos);
        assert_eq!(recovered.tip_undo(), &expected_undo);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn automatic_best_work_reorganization_is_a_noop_when_active_tip_is_best() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let active = *node.active_tip();
        let initial_utxos = node.utxos().clone();
        let initial_undo = node.tip_undo().clone();

        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let (result, dropped) = crate::mining_service::reorganize_to_best_work_tip_with_mempool(
            &mut node,
            &AcceptAll,
            active.timestamp + 1,
            &mut pool,
        )
        .unwrap();

        assert!(result.is_none());
        assert!(dropped.is_empty());
        assert!(pool.is_empty());
        assert_eq!(pool.active_tip_hash(), None);
        assert_eq!(*node.active_tip(), active);
        assert_eq!(node.utxos(), &initial_utxos);
        assert_eq!(node.tip_undo(), &initial_undo);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn node_selects_best_indexed_leaf_without_mutating_active_chainstate() {
        let root = root();
        let mut node = mempool_test_node(&root);
        let active = *node.active_tip();
        let initial_utxos = node.utxos().clone();

        node.index
            .insert_validated_child(IndexedBlock {
                hash: [8; 32],
                parent_hash: active.hash,
                height: 1,
                timestamp: active.timestamp + 1,
                target: [0x7f; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();
        node.index
            .insert_validated_child(IndexedBlock {
                hash: [9; 32],
                parent_hash: [8; 32],
                height: 2,
                timestamp: active.timestamp + 2,
                target: [0x7f; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();
        node.index
            .insert_validated_child(IndexedBlock {
                hash: [10; 32],
                parent_hash: active.hash,
                height: 1,
                timestamp: active.timestamp + 1,
                target: [0xff; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();

        let (selected_tip, plan) = node.best_indexed_reorganization().unwrap();

        assert_eq!(selected_tip, [9; 32]);
        assert_eq!(plan.common_ancestor, active.hash);
        assert!(plan.disconnect.is_empty());
        assert_eq!(plan.connect, vec![[8; 32], [9; 32]]);
        assert_eq!(*node.active_tip(), active);
        assert_eq!(node.utxos(), &initial_utxos);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn block_sync_coordinator_reorganizes_to_greater_work_side_branch() {
        struct NoncePow;
        impl crate::pow_engine::PowEngine for NoncePow {
            type Error = std::convert::Infallible;
            fn hash(&self, _key: &[u8], input: &[u8]) -> Result<[u8; 32], Self::Error> {
                let nonce = u64::from_le_bytes(input[108..116].try_into().unwrap());
                Ok([nonce as u8; 32])
            }
        }

        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = *node.active_tip();
        node.block_store
            .put_block(&genesis.hash, &genesis_block(), limits())
            .unwrap();

        let coinbase = |lock_time| Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time,
        };
        let header = |parent, tx: &Transaction, timestamp, nonce| BlockHeader {
            version: 1,
            previous_block_hash: parent,
            transaction_merkle_root: transaction_merkle_root(&[transaction_id(
                tx,
                validation().transaction_limits,
            )
            .unwrap()])
            .unwrap(),
            timestamp,
            target: [0xff; 32],
            nonce,
        };

        let active_tx = coinbase(1);
        let active_header = header(genesis.hash, &active_tx, genesis.timestamp + 1, 1);
        node.accept_block(
            &NoncePow,
            &active_header,
            &[active_tx],
            active_header.timestamp,
        )
        .unwrap();
        let active_tip = node.active_tip().hash;

        let side_tx = coinbase(2);
        let side_header = header(genesis.hash, &side_tx, genesis.timestamp + 2, 2);
        let side = node
            .accept_side_branch_block(&NoncePow, &side_header, &[side_tx], side_header.timestamp)
            .unwrap();

        let extending_tx = coinbase(3);
        let extending_header = header(side.block_hash, &extending_tx, side_header.timestamp + 1, 3);
        let (connected, reorganization) = crate::block_sync::accept_side_branch_and_reorganize(
            &mut node,
            &NoncePow,
            &extending_header,
            &[extending_tx],
            extending_header.timestamp,
        )
        .unwrap();

        assert_eq!(connected.block_hash, [3; 32]);
        let (plan, sequence) = reorganization.expect("greater-work branch should reorganize");
        assert_eq!(plan.common_ancestor, genesis.hash);
        assert_eq!(plan.disconnect, vec![active_tip]);
        assert_eq!(plan.connect, vec![side.block_hash, connected.block_hash]);
        // The active block admission is sequence 1; the atomic reorganization is the second durable chainstate transition.
        assert_eq!(sequence, 2);
        assert_eq!(node.active_tip().hash, connected.block_hash);
        assert_eq!(node.active_tip().height, 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn block_sync_coordinator_rejects_invalid_side_branch_without_reorganizing() {
        struct NoncePow;
        impl crate::pow_engine::PowEngine for NoncePow {
            type Error = std::convert::Infallible;
            fn hash(&self, _key: &[u8], input: &[u8]) -> Result<[u8; 32], Self::Error> {
                let nonce = u64::from_le_bytes(input[108..116].try_into().unwrap());
                Ok([nonce as u8; 32])
            }
        }

        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = *node.active_tip();
        node.block_store
            .put_block(&genesis.hash, &genesis_block(), limits())
            .unwrap();

        let invalid_tx = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time: 9,
        };
        let invalid_header = BlockHeader {
            version: 1,
            previous_block_hash: genesis.hash,
            // Deliberately mismatch the transaction merkle root.
            transaction_merkle_root: [0x55; 32],
            timestamp: genesis.timestamp + 1,
            target: [0xff; 32],
            nonce: 2,
        };
        let initial_tip = *node.active_tip();
        let result = crate::block_sync::accept_side_branch_and_reorganize(
            &mut node,
            &NoncePow,
            &invalid_header,
            &[invalid_tx],
            invalid_header.timestamp,
        );

        assert!(
            result.is_err(),
            "malformed side-branch block must be rejected"
        );
        assert_eq!(*node.active_tip(), initial_tip);
        assert!(node.index().get(&[2; 32]).is_none());
        assert!(node.block_store.get_block(&[2; 32], limits()).is_err());

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn side_branch_admission_reconstructs_parent_state_and_preserves_active_chainstate() {
        struct NoncePow;
        impl crate::pow_engine::PowEngine for NoncePow {
            type Error = std::convert::Infallible;
            fn hash(&self, _key: &[u8], input: &[u8]) -> Result<[u8; 32], Self::Error> {
                let nonce = u64::from_le_bytes(input[108..116].try_into().unwrap());
                Ok([nonce as u8; 32])
            }
        }

        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = *node.active_tip();
        let initial_utxos = node.utxos().clone();
        node.block_store
            .put_block(&genesis.hash, &genesis_block(), limits())
            .unwrap();
        let make_coinbase = |lock_time| Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time,
        };
        let make_header = |parent, coinbase: &Transaction, timestamp, nonce| BlockHeader {
            version: 1,
            previous_block_hash: parent,
            transaction_merkle_root: transaction_merkle_root(&[transaction_id(
                coinbase,
                validation().transaction_limits,
            )
            .unwrap()])
            .unwrap(),
            timestamp,
            target: [0xff; 32],
            nonce,
        };

        // Commit a real active child so side-branch validation must undo it
        // before reconstructing the genesis parent's UTXO state.
        let active_coinbase = make_coinbase(1);
        let active_header = make_header(genesis.hash, &active_coinbase, genesis.timestamp + 1, 1);
        node.accept_block(
            &NoncePow,
            &active_header,
            &[active_coinbase],
            active_header.timestamp,
        )
        .unwrap();
        let active_tip = *node.active_tip();
        let active_utxos = node.utxos().clone();
        let active_undo = node.tip_undo().clone();
        let active_index = node.index().clone();

        let side_coinbase = make_coinbase(2);
        let side_header = make_header(genesis.hash, &side_coinbase, genesis.timestamp + 2, 2);
        let side = node
            .accept_side_branch_block(
                &NoncePow,
                &side_header,
                &[side_coinbase.clone()],
                side_header.timestamp,
            )
            .unwrap();

        assert_eq!(side.block_hash, [2; 32]);
        let side_indexed = node.index().get(&side.block_hash).unwrap();
        assert_eq!(side_indexed.parent_hash, genesis.hash);
        assert_eq!(side_indexed.height, 1);
        assert!(node
            .block_store
            .get_block(&side.block_hash, limits())
            .is_ok());

        // Extend the non-active branch to prove admission uses that branch's
        // parent state and recovery can rebuild a deeper competing leaf.
        let side_tip_coinbase = make_coinbase(4);
        let side_tip_header = make_header(
            side.block_hash,
            &side_tip_coinbase,
            side_header.timestamp + 1,
            4,
        );
        let side_tip = node
            .accept_side_branch_block(
                &NoncePow,
                &side_tip_header,
                &[side_tip_coinbase],
                side_tip_header.timestamp,
            )
            .unwrap();
        assert_eq!(side_tip.block_hash, [4; 32]);
        let side_tip_indexed = node.index().get(&side_tip.block_hash).unwrap();
        assert_eq!(side_tip_indexed.parent_hash, side.block_hash);
        assert_eq!(side_tip_indexed.height, 2);
        assert_eq!(side_tip_indexed.cumulative_subsidy_issued, 1_000_000_000);

        assert_eq!(*node.active_tip(), active_tip);
        assert_eq!(node.utxos(), &active_utxos);
        assert_eq!(node.tip_undo(), &active_undo);
        assert_ne!(node.index(), &active_index);

        // Re-admitting the same validated block must fail as a duplicate
        // without changing the published index or active chainstate.
        let before_duplicate_index = node.index().clone();
        let before_duplicate_tip = *node.active_tip();
        let before_duplicate_utxos = node.utxos().clone();
        let before_duplicate_undo = node.tip_undo().clone();
        let duplicate = node.accept_side_branch_block(
            &NoncePow,
            &side_header,
            &[side_coinbase],
            side_header.timestamp,
        );
        assert!(matches!(
            duplicate,
            Err(NodeChainstateError::SideBranchStage(
                ReorganizationStageError::Connect(ReorganizationBlockError::Validation(
                    BlockValidationError::BlockIndex(
                        crate::block_index::BlockIndexError::DuplicateBlock
                    )
                ))
            ))
        ));
        assert_eq!(node.index(), &before_duplicate_index);
        assert_eq!(*node.active_tip(), before_duplicate_tip);
        assert_eq!(node.utxos(), &before_duplicate_utxos);
        assert_eq!(node.tip_undo(), &before_duplicate_undo);

        // A malformed candidate must not publish either a body or an index
        // entry, and must leave the active chainstate untouched.
        let rejected_coinbase = make_coinbase(3);
        let mut rejected_header =
            make_header(genesis.hash, &rejected_coinbase, genesis.timestamp + 3, 3);
        rejected_header.transaction_merkle_root = [0x44; 32];
        let before_index = node.index().clone();
        let before_active = *node.active_tip();
        let before_utxos = node.utxos().clone();
        let before_undo = node.tip_undo().clone();
        let rejected = node.accept_side_branch_block(
            &NoncePow,
            &rejected_header,
            &[rejected_coinbase],
            rejected_header.timestamp,
        );
        assert!(matches!(
            rejected,
            Err(NodeChainstateError::SideBranchStage(
                ReorganizationStageError::Connect(ReorganizationBlockError::Validation(
                    BlockValidationError::MerkleRootMismatch
                ))
            ))
        ));
        assert_eq!(node.index(), &before_index);
        assert_eq!(*node.active_tip(), before_active);
        assert_eq!(node.utxos(), &before_utxos);
        assert_eq!(node.tip_undo(), &before_undo);
        assert!(node.block_store.get_block(&[3; 32], limits()).is_err());

        // Restart rebuilds the complete validated branch index from durable
        // block bodies, while the journal checkpoint keeps the active branch
        // selected. The recovery callback is deliberately the same replay
        // fixture used by the chainstate recovery tests.
        let store_path = root.join("blocks");
        let journal_path = root.join("chainstate.wal");
        drop(node);
        let mut recovered = NodeChainstate::recover_with_consensus(
            BlockStore::open(&store_path).unwrap(),
            &journal_path,
            config(genesis.hash),
            &initial_utxos,
            &NoncePow,
            side_header.timestamp + 100,
            |id, block, _transactions, _utxos| {
                Ok::<_, std::convert::Infallible>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        )
        .unwrap();
        assert_eq!(*recovered.active_tip(), active_tip);
        assert_eq!(recovered.utxos(), &active_utxos);
        let recovered_side = recovered.index().get(&side.block_hash).unwrap();
        assert_eq!(recovered_side.parent_hash, genesis.hash);
        assert_eq!(recovered_side.height, 1);
        assert_eq!(recovered_side.cumulative_subsidy_issued, 500_000_000);
        let recovered_side_tip = recovered.index().get(&side_tip.block_hash).unwrap();
        assert_eq!(recovered_side_tip.parent_hash, side.block_hash);
        assert_eq!(recovered_side_tip.height, 2);
        assert_eq!(recovered_side_tip.cumulative_subsidy_issued, 1_000_000_000);
        let (best_tip, plan) = recovered.best_indexed_reorganization().unwrap();
        assert_eq!(best_tip, side_tip.block_hash);
        assert_eq!(plan.common_ancestor, genesis.hash);
        assert_eq!(plan.connect, vec![side.block_hash, side_tip.block_hash]);
        assert_eq!(*recovered.active_tip(), active_tip);
        let recovered_active = recovered.index().get(&active_tip.hash).unwrap();
        assert_eq!(recovered_active.height, 1);
        assert_eq!(recovered_active.cumulative_subsidy_issued, 500_000_000);

        // The recovered side-branch bodies and index must be sufficient to
        // execute the reorganization, not merely advertise it as the best tip.
        let (executed_plan, sequence) = recovered
            .reorganize_to(
                &NoncePow,
                &side_tip.block_hash,
                side_tip_header.timestamp + 100,
            )
            .unwrap();
        assert_eq!(executed_plan.common_ancestor, genesis.hash);
        assert_eq!(executed_plan.disconnect, vec![active_tip.hash]);
        assert_eq!(
            executed_plan.connect,
            vec![side.block_hash, side_tip.block_hash]
        );
        assert_eq!(sequence, 2);
        assert_eq!(recovered.active_tip().hash, side_tip.block_hash);
        assert_eq!(recovered.active_tip().height, 2);
        assert_eq!(
            recovered.active_tip().cumulative_subsidy_issued,
            1_000_000_000
        );
        assert_ne!(recovered.utxos(), &active_utxos);
        assert_ne!(recovered.tip_undo(), &BlockUndo::default());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reorganize_to_commits_greater_work_branch_and_recovers_from_journal() {
        struct NoncePow;
        impl crate::pow_engine::PowEngine for NoncePow {
            type Error = std::convert::Infallible;

            fn hash(&self, _key: &[u8], input: &[u8]) -> Result<[u8; 32], Self::Error> {
                let nonce = u64::from_le_bytes(input[108..116].try_into().unwrap());
                Ok([nonce as u8; 32])
            }
        }

        let root = root();
        let mut node = mempool_test_node(&root);
        let genesis = *node.active_tip();
        let initial_utxos = node.utxos().clone();
        node.block_store
            .put_block(&genesis.hash, &genesis_block(), limits())
            .unwrap();

        let coinbase = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time: 0,
        };
        let coinbase_id = transaction_id(&coinbase, validation().transaction_limits).unwrap();
        let header = BlockHeader {
            version: 1,
            previous_block_hash: genesis.hash,
            transaction_merkle_root: transaction_merkle_root(&[coinbase_id]).unwrap(),
            timestamp: genesis.timestamp + 1,
            target: [0xff; 32],
            nonce: 1,
        };
        let target_hash = [1; 32];
        let block = Block {
            header: header.clone(),
            transactions: vec![coinbase.serialize().unwrap()],
        };
        node.block_store
            .put_block(&target_hash, &block, limits())
            .unwrap();
        node.index
            .insert_validated_child(IndexedBlock {
                hash: target_hash,
                parent_hash: genesis.hash,
                height: 1,
                timestamp: header.timestamp,
                target: header.target,
                cumulative_subsidy_issued: 500_000_000,
            })
            .unwrap();

        let (plan, sequence) = node
            .reorganize_to(&NoncePow, &target_hash, genesis.timestamp + 100)
            .unwrap();
        assert_eq!(plan.common_ancestor, genesis.hash);
        assert!(plan.disconnect.is_empty());
        assert_eq!(plan.connect, vec![target_hash]);
        assert_eq!(sequence, 1);
        assert_eq!(node.active_tip().hash, target_hash);
        assert_eq!(node.active_tip().height, 1);
        assert_eq!(node.active_tip().cumulative_subsidy_issued, 500_000_000);
        assert!(node
            .utxos()
            .get(&crate::transaction::OutPoint {
                transaction_id: coinbase_id,
                output_index: 0,
            })
            .is_some());
        assert_ne!(node.tip_undo(), &BlockUndo::default());

        let expected_utxos = node.utxos().clone();
        drop(node);

        let recovered = NodeChainstate::recover_with_consensus(
            BlockStore::open(root.join("blocks")).unwrap(),
            root.join("chainstate.wal"),
            config(genesis.hash),
            &initial_utxos,
            &NoncePow,
            genesis.timestamp + 100,
            |_id, block, _transactions, _utxos| {
                Ok::<_, std::convert::Infallible>((
                    IndexedBlock {
                        hash: genesis.hash,
                        parent_hash: block.header.previous_block_hash,
                        height: 0,
                        timestamp: block.header.timestamp,
                        target: block.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        )
        .unwrap();

        assert_eq!(recovered.active_tip().hash, target_hash);
        assert_eq!(recovered.active_tip().height, 1);
        assert_eq!(recovered.utxos(), &expected_utxos);
        assert_ne!(recovered.tip_undo(), &BlockUndo::default());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_reorganization_deduplicates_disconnected_transactions() {
        let root = root();
        let node = mempool_test_node(&root);
        let transaction = signed_mempool_test_transaction(&node);
        let encoded_size = transaction.serialize().unwrap().len();
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();

        let dropped =
            pool.reconcile_reorganization(&node, vec![transaction.clone(), transaction.clone()]);

        assert!(dropped.is_empty());
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.total_bytes(), encoded_size);
        let selected = pool.select(100_000);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].transaction(), &transaction);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn disconnected_block_transactions_are_recovered_and_readmitted_to_mempool() {
        let root = root();
        let node = mempool_test_node(&root);
        let transaction = signed_mempool_test_transaction(&node);
        let block_hash = [0x73; 32];
        let block = Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: node.active_tip().hash,
                transaction_merkle_root: [0; 32],
                timestamp: node.active_tip().timestamp + 1,
                target: [0xff; 32],
                nonce: 73,
            },
            transactions: vec![
                Transaction {
                    version: 1,
                    inputs: vec![TxInput {
                        previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                        unlocking_data: vec![],
                        sequence: u32::MAX,
                    }],
                    outputs: vec![TxOutput {
                        value: 1,
                        locking_script: vec![0x51],
                    }],
                    lock_time: 0,
                }
                .serialize()
                .unwrap(),
                transaction.serialize().unwrap(),
            ],
        };
        node.block_store
            .put_block(&block_hash, &block, limits())
            .unwrap();

        let recovered = node.transactions_for_blocks(&[block_hash]).unwrap();
        assert_eq!(recovered, vec![transaction.clone()]);

        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let dropped = pool.reconcile_reorganization(&node, recovered);
        assert!(dropped.is_empty());
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.active_tip_hash(), Some(node.active_tip().hash));
        assert_eq!(pool.select(100_000)[0].transaction(), &transaction);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_selection_respects_exact_transaction_byte_budget() {
        use crate::mining_service::{build_active_coinbase, publish_active_mempool_work};
        use crate::work_registry::NodeWorkRegistry;

        let root = root();
        let node = mempool_test_node(&root);
        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let transaction = signed_mempool_test_transaction(&node);
        pool.admit(&node, transaction).unwrap();

        let selected_size = pool.select(100_000)[0].encoded_size();
        assert!(pool.select(0).is_empty());
        assert!(pool.select(selected_size - 1).is_empty());
        assert_eq!(pool.select(selected_size).len(), 1);

        let payout_script = vec![0x51];
        let expected_coinbase = build_active_coinbase(&node, 0, payout_script.clone())
            .unwrap()
            .transaction;
        let coinbase_id = transaction_id(
            &expected_coinbase,
            node.validation_params().transaction_limits,
        )
        .unwrap();
        let registry = NodeWorkRegistry::default();
        let timestamp = node.active_tip().timestamp + 1;
        let work = publish_active_mempool_work(
            &node,
            &registry,
            &pool,
            payout_script,
            selected_size - 1,
            timestamp,
            timestamp,
            43,
            1,
        )
        .unwrap();

        assert_eq!(
            work.header.transaction_merkle_root,
            transaction_merkle_root(&[coinbase_id]).unwrap()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mempool_admits_multilevel_package_and_selects_ancestors_before_descendants() {
        let root = root();
        let node = mempool_test_node(&root);
        let signing_key = SigningKey::from_bytes(&[0x19; 32]);
        let mut locking_script = SINGLE_KEY_LOCK_TAG.to_vec();
        locking_script.extend_from_slice(&signing_key.verifying_key().to_bytes());
        let mut parent = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::transaction::OutPoint {
                    transaction_id: [0x11; 32],
                    output_index: 0,
                },
                unlocking_data: vec![0; crate::signature::ED25519_SIGNATURE_LENGTH],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 9_000,
                    locking_script: locking_script.clone(),
                },
                TxOutput {
                    value: 500,
                    locking_script: locking_script.clone(),
                },
            ],
            lock_time: 0,
        };
        let previous = &node
            .utxos()
            .get(&parent.inputs[0].previous_output)
            .unwrap()
            .output;
        let preimage = build_signing_preimage(&parent, 0, previous, node.network_id()).unwrap();
        parent.inputs[0].unlocking_data = signing_key.sign(&preimage).to_bytes().to_vec();
        let parent_id =
            transaction_id(&parent, node.validation_params().transaction_limits).unwrap();

        let mut staged = node.utxos().clone();
        staged.apply_transaction(&parent, parent_id).unwrap();
        let mut child = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::transaction::OutPoint {
                    transaction_id: parent_id,
                    output_index: 0,
                },
                unlocking_data: vec![0; crate::signature::ED25519_SIGNATURE_LENGTH],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 8_000,
                locking_script: {
                    let mut script = SINGLE_KEY_LOCK_TAG.to_vec();
                    script.extend_from_slice(&signing_key.verifying_key().to_bytes());
                    script
                },
            }],
            lock_time: 0,
        };
        let previous = &staged.get(&child.inputs[0].previous_output).unwrap().output;
        let preimage = build_signing_preimage(&child, 0, previous, node.network_id()).unwrap();
        child.inputs[0].unlocking_data = signing_key.sign(&preimage).to_bytes().to_vec();
        let child_id = transaction_id(&child, node.validation_params().transaction_limits).unwrap();
        staged.apply_transaction(&child, child_id).unwrap();

        let mut grandchild = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::transaction::OutPoint {
                    transaction_id: child_id,
                    output_index: 0,
                },
                unlocking_data: vec![0; crate::signature::ED25519_SIGNATURE_LENGTH],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 1_000,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        };
        let previous = &staged
            .get(&grandchild.inputs[0].previous_output)
            .unwrap()
            .output;
        let preimage = build_signing_preimage(&grandchild, 0, previous, node.network_id()).unwrap();
        grandchild.inputs[0].unlocking_data = signing_key.sign(&preimage).to_bytes().to_vec();
        let grandchild_id =
            transaction_id(&grandchild, node.validation_params().transaction_limits).unwrap();

        // A sibling spends a second output of the same parent, exercising a
        // shared ancestor across two independently selectable branches.
        let mut sibling = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::transaction::OutPoint {
                    transaction_id: parent_id,
                    output_index: 1,
                },
                unlocking_data: vec![0; crate::signature::ED25519_SIGNATURE_LENGTH],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 1,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        };
        let previous = &staged
            .get(&sibling.inputs[0].previous_output)
            .unwrap()
            .output;
        let preimage = build_signing_preimage(&sibling, 0, previous, node.network_id()).unwrap();
        sibling.inputs[0].unlocking_data = signing_key.sign(&preimage).to_bytes().to_vec();
        let sibling_id =
            transaction_id(&sibling, node.validation_params().transaction_limits).unwrap();

        let mut pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        assert_eq!(pool.admit(&node, parent.clone()).unwrap(), parent_id);
        assert_eq!(pool.admit(&node, child.clone()).unwrap(), child_id);
        assert_eq!(
            pool.admit(&node, grandchild.clone()).unwrap(),
            grandchild_id
        );
        assert_eq!(pool.admit(&node, sibling.clone()).unwrap(), sibling_id);
        let independent = signed_mempool_test_transaction_for(&node, [0x12; 32], 9_000);
        let independent_id = pool.admit(&node, independent).unwrap();
        assert_eq!(pool.len(), 5);

        let package_size = parent.serialize().unwrap().len()
            + child.serialize().unwrap().len()
            + grandchild.serialize().unwrap().len();
        let selected_package = pool.select(package_size);
        assert_eq!(selected_package.len(), 3);
        assert_eq!(selected_package[0].transaction_id(), parent_id);
        assert_eq!(selected_package[1].transaction_id(), child_id);
        assert_eq!(selected_package[2].transaction_id(), grandchild_id);
        assert!(!selected_package
            .iter()
            .any(|entry| entry.transaction_id() == independent_id));

        // One byte less than the full package must not admit that package.
        let below_package_budget = pool.select(package_size - 1);
        assert!(!below_package_budget
            .iter()
            .any(|entry| entry.transaction_id() == grandchild_id));

        let mut recovered_pool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
        let dropped = recovered_pool.reconcile_reorganization(
            &node,
            vec![grandchild.clone(), child.clone(), parent.clone()],
        );
        assert!(dropped.is_empty());
        assert_eq!(recovered_pool.len(), 3);
        let recovered_package = recovered_pool.select(100_000);
        assert_eq!(recovered_package.len(), 3);

        let all_selected = pool.select(100_000);
        let selected_ids: Vec<_> = all_selected
            .iter()
            .map(|entry| entry.transaction_id())
            .collect();
        assert_eq!(selected_ids.len(), 5);
        assert_eq!(
            selected_ids
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            5
        );
        let parent_position = selected_ids.iter().position(|id| *id == parent_id).unwrap();
        let sibling_position = selected_ids
            .iter()
            .position(|id| *id == sibling_id)
            .unwrap();
        assert!(parent_position < sibling_position);
        assert_eq!(recovered_package[0].transaction_id(), parent_id);
        assert_eq!(recovered_package[1].transaction_id(), child_id);
        assert_eq!(recovered_package[2].transaction_id(), grandchild_id);

        let mut bounded_pool = Mempool::new(MempoolLimits::new(2, 100_000)).unwrap();
        let dropped = bounded_pool.reconcile_reorganization(
            &node,
            vec![grandchild.clone(), child.clone(), parent.clone()],
        );
        assert_eq!(dropped, vec![grandchild_id]);
        assert_eq!(bounded_pool.len(), 2);
        let bounded_package = bounded_pool.select(100_000);
        assert_eq!(bounded_package.len(), 2);
        assert_eq!(bounded_package[0].transaction_id(), parent_id);
        assert_eq!(bounded_package[1].transaction_id(), child_id);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn independent_nodes_sync_longer_branch_and_reorganize_to_shared_chain() {
        struct NoncePow;
        impl crate::pow_engine::PowEngine for NoncePow {
            type Error = std::convert::Infallible;
            fn hash(&self, _key: &[u8], input: &[u8]) -> Result<[u8; 32], Self::Error> {
                let nonce = u64::from_le_bytes(input[108..116].try_into().unwrap());
                Ok([nonce as u8; 32])
            }
        }

        let source_root = root();
        let receiver_root = root();
        let mut source = mempool_test_node(&source_root);
        let mut receiver = mempool_test_node(&receiver_root);
        let genesis = *source.active_tip();
        assert_eq!(*receiver.active_tip(), genesis);
        source
            .block_store
            .put_block(&genesis.hash, &genesis_block(), limits())
            .unwrap();
        receiver
            .block_store
            .put_block(&genesis.hash, &genesis_block(), limits())
            .unwrap();

        let coinbase = |lock_time| Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: crate::block_transactions::COINBASE_NULL_OUTPOINT,
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![
                TxOutput {
                    value: 500_000_000,
                    locking_script: vec![0x51],
                },
                TxOutput {
                    value: 0,
                    locking_script: vec![
                        0x6a, 0x18, 0x53, 0x50, 0x4e, 0x44, 0x2f, 0x43, 0x42, 0x45, 0x78,
                        0x74, 0x72, 0x61, 0x2f, 0x76, 0x31, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                },
            ],
            lock_time,
        };
        let make_header =
            |parent: [u8; 32], tx: &Transaction, timestamp: u64, nonce: u64| BlockHeader {
                version: 1,
                previous_block_hash: parent,
                transaction_merkle_root: transaction_merkle_root(&[transaction_id(
                    tx,
                    validation().transaction_limits,
                )
                .unwrap()])
                .unwrap(),
                timestamp,
                target: [0xff; 32],
                nonce,
            };

        // The source node builds a two-block branch from the shared genesis.
        let source_first_tx = coinbase(101);
        let source_first = make_header(genesis.hash, &source_first_tx, genesis.timestamp + 1, 1);
        let first_connected = source
            .accept_block(
                &NoncePow,
                &source_first,
                &[source_first_tx.clone()],
                source_first.timestamp,
            )
            .unwrap()
            .0;
        let source_second_tx = coinbase(102);
        let source_second = make_header(
            first_connected.block_hash,
            &source_second_tx,
            source_first.timestamp + 1,
            2,
        );
        source
            .accept_block(
                &NoncePow,
                &source_second,
                &[source_second_tx.clone()],
                source_second.timestamp,
            )
            .unwrap();

        // The receiver independently mines a competing one-block branch.
        let receiver_tx = coinbase(201);
        let receiver_header = make_header(genesis.hash, &receiver_tx, genesis.timestamp + 2, 3);
        receiver
            .accept_block(
                &NoncePow,
                &receiver_header,
                &[receiver_tx],
                receiver_header.timestamp,
            )
            .unwrap();
        let receiver_fork_tip = receiver.active_tip().hash;

        // Simulate the ordered block batch received from the source peer.
        let (accepted, reorganization) =
            crate::block_sync::accept_side_branch_batch_and_reorganize(
                &mut receiver,
                &NoncePow,
                &[
                    (&source_first, &[source_first_tx][..]),
                    (&source_second, &[source_second_tx][..]),
                ],
                source_second.timestamp,
            )
            .unwrap();

        assert_eq!(accepted.len(), 2);
        let (plan, _) = reorganization.expect("the two-block peer branch has greater work");
        assert_eq!(plan.common_ancestor, genesis.hash);
        assert_eq!(plan.disconnect, vec![receiver_fork_tip]);
        assert_eq!(plan.connect, vec![first_connected.block_hash, [2; 32]]);
        assert_eq!(source.active_tip(), receiver.active_tip());
        assert_eq!(source.utxos(), receiver.utxos());
        assert_eq!(receiver.active_tip().height, 2);

        fs::remove_dir_all(source_root).unwrap();
        fs::remove_dir_all(receiver_root).unwrap();
    }
}
