//! Consensus-gated reconstruction of the in-memory block index from disk.
//!
//! The supplied validator is responsible for full network consensus checks.
//! This module enforces that validation output matches the stored block and
//! that records are inserted in parent-before-child order.

use crate::block::BlockEncodingLimits;
use crate::block_index::{BlockIndexError, BranchBlockIndex, IndexedBlock};
use crate::block_store::{BlockStore, BlockStoreIoError, BlockStoreRecoveryLimits};
use crate::transaction::{Transaction, TransactionError};
use crate::transaction_hash::TransactionEncodingLimits;
use crate::utxo::{BlockUndo, UtxoSet};
use std::path::Path;

use crate::utxo_store::{ChainstateJournal, RecoveredChainstate, UtxoStoreError};

#[derive(Debug)]
pub enum BlockRecoveryError<E> {
    Store(BlockStoreIoError),
    Index(BlockIndexError),
    Validation(E),
    MetadataMismatch,
    TransactionDecode(TransactionError),
    CheckpointMismatch,
    Disconnect(crate::utxo::UtxoError),
    Journal(UtxoStoreError),
    JournalCheckpointMissing,
}
impl<E> From<UtxoStoreError> for BlockRecoveryError<E> {
    fn from(error: UtxoStoreError) -> Self {
        Self::Journal(error)
    }
}
impl<E> From<BlockStoreIoError> for BlockRecoveryError<E> {
    fn from(error: BlockStoreIoError) -> Self {
        Self::Store(error)
    }
}
impl<E> From<BlockIndexError> for BlockRecoveryError<E> {
    fn from(error: BlockIndexError) -> Self {
        Self::Index(error)
    }
}

/// Rebuild an index from stored blocks after caller-supplied full consensus
/// validation. The validator receives None for genesis and the already
/// validated parent for every other block. It must check proof of work,
/// transactions, timestamps, rewards and all other consensus rules using
/// trusted network parameters. This function does not choose an active tip.
pub fn recover_validated_block_index<E, F>(
    store: &BlockStore,
    genesis_id: &[u8; 32],
    limits: BlockEncodingLimits,
    transaction_limits: TransactionEncodingLimits,
    mut validate: F,
) -> Result<BranchBlockIndex, BlockRecoveryError<E>>
where
    F: FnMut(
        &[u8; 32],
        &crate::block::Block,
        &[Transaction],
        Option<&IndexedBlock>,
    ) -> Result<IndexedBlock, E>,
{
    let ordered = store.load_linked_blocks_from_genesis(genesis_id, limits)?;
    let mut index = BranchBlockIndex::new();
    for (block_id, block) in &ordered {
        let transactions = block
            .transactions
            .iter()
            .map(|bytes| {
                Transaction::deserialize(bytes, transaction_limits)
                    .map_err(BlockRecoveryError::TransactionDecode)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let parent = if block_id == genesis_id {
            if block.header.previous_block_hash != [0; 32] {
                return Err(BlockRecoveryError::MetadataMismatch);
            }
            None
        } else {
            Some(
                index
                    .get(&block.header.previous_block_hash)
                    .ok_or(BlockRecoveryError::MetadataMismatch)?,
            )
        };
        let metadata = validate(block_id, block, &transactions, parent)
            .map_err(BlockRecoveryError::Validation)?;
        if metadata.hash != *block_id
            || metadata.parent_hash != block.header.previous_block_hash
            || metadata.timestamp != block.header.timestamp
            || metadata.target != block.header.target
            || metadata.height != parent.map_or(0, |p| p.height.saturating_add(1))
        {
            return Err(BlockRecoveryError::MetadataMismatch);
        }
        match parent {
            None => index.insert_genesis(metadata)?,
            Some(_) => index.insert_validated_child(metadata)?,
        }
    }
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;
    use crate::header::BlockHeader;
    use crate::transaction::{Transaction, TxOutput};
    use crate::transaction_hash::TransactionEncodingLimits;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TEST_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    fn directory() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "spnd-recovery-{}-{stamp}-{sequence}",
            std::process::id()
        ))
    }
    fn block(parent: [u8; 32], marker: u8) -> Block {
        Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: parent,
                transaction_merkle_root: [marker; 32],
                timestamp: 1_700_000_000 + u64::from(marker),
                target: [0x33; 32],
                nonce: u64::from(marker),
            },
            transactions: vec![Transaction {
                version: 1,
                inputs: vec![],
                outputs: vec![TxOutput {
                    value: u64::from(marker),
                    locking_script: vec![0x51],
                }],
                lock_time: 0,
            }
            .serialize()
            .unwrap()],
        }
    }
    fn limits() -> BlockEncodingLimits {
        BlockEncodingLimits {
            max_block_bytes: 4096,
            max_transactions: 2,
            max_transaction_bytes: 1024,
        }
    }
    fn tx_limits() -> TransactionEncodingLimits {
        TransactionEncodingLimits {
            max_encoded_bytes: 1024,
            max_inputs: 10,
            max_outputs: 10,
            max_locking_script_bytes: 100,
            max_unlocking_data_bytes: 100,
        }
    }

    #[test]
    fn rebuilds_index_only_after_validator_accepts_parent_ordered_blocks() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        let child = [2; 32];
        store
            .put_block(&child, &block(genesis, 2), limits())
            .unwrap();
        store
            .put_block(&genesis, &block([0; 32], 1), limits())
            .unwrap();
        let index = recover_validated_block_index(
            &store,
            &genesis,
            limits(),
            tx_limits(),
            |id, block, transactions, parent| {
                assert_eq!(transactions.len(), 1);
                let (height, subsidy) = match parent {
                    None => (0, 0),
                    Some(parent) => (parent.height + 1, parent.cumulative_subsidy_issued + 5),
                };
                Ok::<_, &'static str>(IndexedBlock {
                    hash: *id,
                    parent_hash: block.header.previous_block_hash,
                    height,
                    timestamp: block.header.timestamp,
                    target: block.header.target,
                    cumulative_subsidy_issued: subsidy,
                })
            },
        )
        .unwrap();
        assert_eq!(index.get(&genesis).unwrap().height, 0);
        assert_eq!(index.get(&child).unwrap().height, 1);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn malformed_stored_transaction_is_rejected_before_validator_runs() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        let mut malformed = block([0; 32], 1);
        malformed.transactions = vec![vec![0x01]];
        store.put_block(&genesis, &malformed, limits()).unwrap();
        let result = recover_validated_block_index(
            &store,
            &genesis,
            limits(),
            tx_limits(),
            |_, _, _, _| -> Result<IndexedBlock, &'static str> {
                panic!("validator must not see undecodable transactions")
            },
        );
        assert!(matches!(
            result,
            Err(BlockRecoveryError::TransactionDecode(
                TransactionError::TruncatedEncoding
            ))
        ));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn validator_rejection_prevents_index_reconstruction() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        store
            .put_block(&genesis, &block([0; 32], 1), limits())
            .unwrap();
        let result =
            recover_validated_block_index(&store, &genesis, limits(), tx_limits(), |_, _, _, _| {
                Err::<IndexedBlock, _>("consensus rejected genesis")
            });
        assert!(matches!(result, Err(BlockRecoveryError::Validation(_))));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn mismatched_validator_metadata_is_rejected() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        store
            .put_block(&genesis, &block([0; 32], 1), limits())
            .unwrap();
        let result = recover_validated_block_index(
            &store,
            &genesis,
            limits(),
            tx_limits(),
            |_, block, _, _| {
                Ok::<_, &'static str>(IndexedBlock {
                    hash: [9; 32],
                    parent_hash: block.header.previous_block_hash,
                    height: 0,
                    timestamp: block.header.timestamp,
                    target: block.header.target,
                    cumulative_subsidy_issued: 0,
                })
            },
        );
        assert!(matches!(result, Err(BlockRecoveryError::MetadataMismatch)));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn replays_utxos_and_requires_exact_persisted_checkpoint_match() {
        use crate::transaction::{OutPoint, TxOutput};
        use crate::utxo_store::RecoveredChainstate;

        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        let stored = block([0; 32], 1);
        store.put_block(&genesis, &stored, limits()).unwrap();

        let mut expected = UtxoSet::new();
        expected
            .insert_trusted(
                OutPoint {
                    transaction_id: genesis,
                    output_index: 0,
                },
                TxOutput {
                    value: 1,
                    locking_script: vec![0x51],
                },
            )
            .unwrap();
        let checkpoint = RecoveredChainstate {
            sequence: 0,
            height: 0,
            block_hash: genesis,
            cumulative_subsidy_issued: 0,
            utxos: expected.clone(),
            undo_payload: Vec::new(),
        };
        let recovered = recover_validated_chainstate(
            &store,
            &genesis,
            limits(),
            tx_limits(),
            &UtxoSet::new(),
            &checkpoint,
            |id, stored, transactions, index, staged, parent| {
                assert!(parent.is_none());
                assert_eq!(transactions.len(), 1);
                staged
                    .insert_trusted(
                        OutPoint {
                            transaction_id: *id,
                            output_index: 0,
                        },
                        transactions[0].outputs[0].clone(),
                    )
                    .unwrap();
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: stored.header.previous_block_hash,
                        height: 0,
                        timestamp: stored.header.timestamp,
                        target: stored.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        )
        .unwrap();
        assert_eq!(recovered.utxos, expected);
        assert_eq!(recovered.index.get(&genesis).unwrap().hash, genesis);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn checkpoint_mismatch_discards_replayed_chainstate() {
        use crate::transaction::OutPoint;

        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        let stored = block([0; 32], 1);
        store.put_block(&genesis, &stored, limits()).unwrap();
        let checkpoint = RecoveredChainstate {
            sequence: 0,
            height: 0,
            block_hash: genesis,
            cumulative_subsidy_issued: 0,
            utxos: UtxoSet::new(),
            undo_payload: Vec::new(),
        };
        let result = recover_validated_chainstate(
            &store,
            &genesis,
            limits(),
            tx_limits(),
            &UtxoSet::new(),
            &checkpoint,
            |id, stored, transactions, _index, staged, _| {
                staged
                    .insert_trusted(
                        OutPoint {
                            transaction_id: *id,
                            output_index: 0,
                        },
                        transactions[0].outputs[0].clone(),
                    )
                    .unwrap();
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: stored.header.previous_block_hash,
                        height: 0,
                        timestamp: stored.header.timestamp,
                        target: stored.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        );
        assert!(matches!(
            result,
            Err(BlockRecoveryError::CheckpointMismatch)
        ));
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn recovery_replays_sibling_forks_from_their_own_parent_state() {
        use crate::transaction::TxOutput;
        use crate::utxo_store::RecoveredChainstate;

        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        let selected = [2; 32];
        let sibling = [3; 32];
        let uncommitted_tip = [4; 32];
        store
            .put_block(&genesis, &block([0; 32], 1), limits())
            .unwrap();
        store
            .put_block(&selected, &block(genesis, 2), limits())
            .unwrap();
        store
            .put_block(&sibling, &block(genesis, 3), limits())
            .unwrap();
        store
            .put_block(&uncommitted_tip, &block(sibling, 4), limits())
            .unwrap();

        let mut expected = UtxoSet::new();
        expected
            .apply_block(
                genesis,
                &[TxOutput {
                    value: 1,
                    locking_script: vec![0x51],
                }],
                &[],
                0,
            )
            .unwrap();
        let (_, selected_undo) = expected
            .apply_block(
                selected,
                &[TxOutput {
                    value: 2,
                    locking_script: vec![0x51],
                }],
                &[],
                0,
            )
            .unwrap();
        let checkpoint = RecoveredChainstate {
            sequence: 1,
            height: 1,
            block_hash: selected,
            cumulative_subsidy_issued: 5,
            utxos: expected.clone(),
            undo_payload: selected_undo.serialize().unwrap(),
        };

        let recovered = recover_validated_chainstate(
            &store,
            &genesis,
            limits(),
            tx_limits(),
            &UtxoSet::new(),
            &checkpoint,
            |id, stored, transactions, index, staged, parent| {
                if let Some(parent) = parent {
                    assert_eq!(index.get(&parent.hash), Some(parent));
                    assert_eq!(stored.header.previous_block_hash, parent.hash);
                } else {
                    assert_eq!(stored.header.previous_block_hash, [0; 32]);
                }
                let (_, undo) = staged
                    .apply_block(*id, &transactions[0].outputs, &[], 0)
                    .unwrap();
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: stored.header.previous_block_hash,
                        height: parent.map_or(0, |p| p.height + 1),
                        timestamp: stored.header.timestamp,
                        target: stored.header.target,
                        cumulative_subsidy_issued: parent
                            .map_or(0, |p| p.cumulative_subsidy_issued + 5),
                    },
                    undo,
                ))
            },
        )
        .unwrap();

        assert_eq!(recovered.utxos, expected);
        assert_eq!(recovered.active_tip.hash, selected);
        assert_eq!(recovered.active_tip.height, 1);
        assert!(recovered.index.get(&selected).is_some());
        assert!(recovered.index.get(&sibling).is_some());
        assert!(recovered.index.get(&uncommitted_tip).is_some());
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn loads_journal_checkpoint_before_consensus_gated_replay() {
        use crate::chainstate_transition::ChainTip;
        use crate::transaction::{OutPoint, TxOutput};

        let path = directory();
        let block_directory = path.join("blocks");
        let journal_path = path.join("chainstate.wal");
        let store = BlockStore::open(&block_directory).unwrap();
        let genesis = [1; 32];
        let stored = block([0; 32], 1);
        store.put_block(&genesis, &stored, limits()).unwrap();

        let mut expected = UtxoSet::new();
        expected
            .insert_trusted(
                OutPoint {
                    transaction_id: genesis,
                    output_index: 0,
                },
                TxOutput {
                    value: 1,
                    locking_script: vec![0x51],
                },
            )
            .unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal_path,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &expected,
        )
        .unwrap();

        let recovered = recover_validated_chainstate_from_journal(
            &store,
            &journal_path,
            &genesis,
            limits(),
            tx_limits(),
            &UtxoSet::new(),
            |id, stored, transactions, index, staged, parent| {
                assert!(parent.is_none());
                staged
                    .insert_trusted(
                        OutPoint {
                            transaction_id: *id,
                            output_index: 0,
                        },
                        transactions[0].outputs[0].clone(),
                    )
                    .unwrap();
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: stored.header.previous_block_hash,
                        height: 0,
                        timestamp: stored.header.timestamp,
                        target: stored.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    BlockUndo::default(),
                ))
            },
        )
        .unwrap();
        assert_eq!(recovered.utxos, expected);
        assert_eq!(recovered.index.get(&genesis).unwrap().hash, genesis);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn journal_checkpoint_remains_active_when_uncommitted_descendant_is_stored() {
        use crate::chainstate_transition::ChainTip;
        use crate::transaction::{OutPoint, TxOutput};

        let path = directory();
        let block_directory = path.join("blocks");
        let journal_path = path.join("chainstate.wal");
        let store = BlockStore::open(&block_directory).unwrap();
        let genesis = [1; 32];
        let uncommitted_child = [2; 32];
        store
            .put_block(&genesis, &block([0; 32], 1), limits())
            .unwrap();
        // Model the crash window: the immutable body reached disk, but no
        // corresponding active-tip journal transition was appended.
        store
            .put_block(&uncommitted_child, &block(genesis, 2), limits())
            .unwrap();

        let mut genesis_utxos = UtxoSet::new();
        genesis_utxos
            .insert_trusted(
                OutPoint {
                    transaction_id: genesis,
                    output_index: 0,
                },
                TxOutput {
                    value: 1,
                    locking_script: vec![0x51],
                },
            )
            .unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal_path,
            ChainTip {
                height: 0,
                hash: genesis,
                cumulative_subsidy_issued: 0,
            },
            &genesis_utxos,
        )
        .unwrap();
        // Model a second crash window: the checkpoint is durable, but the
        // process loses power while appending the next journal frame.
        let checkpoint_len = fs::metadata(&journal_path).unwrap().len();
        {
            use std::io::Write;
            fs::OpenOptions::new()
                .append(true)
                .open(&journal_path)
                .unwrap()
                .write_all(&[0x53, 0x50])
                .unwrap();
        }

        let recovered = recover_validated_chainstate_from_journal(
            &store,
            &journal_path,
            &genesis,
            limits(),
            tx_limits(),
            &UtxoSet::new(),
            |id, stored, transactions, index, staged, parent| {
                let undo = match parent {
                    None => {
                        staged
                            .insert_trusted(
                                OutPoint {
                                    transaction_id: *id,
                                    output_index: 0,
                                },
                                transactions[0].outputs[0].clone(),
                            )
                            .unwrap();
                        BlockUndo::default()
                    }
                    Some(_) => {
                        staged
                            .apply_block(*id, &transactions[0].outputs, &[], 0)
                            .unwrap()
                            .1
                    }
                };
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: stored.header.previous_block_hash,
                        height: parent.map_or(0, |p| p.height + 1),
                        timestamp: stored.header.timestamp,
                        target: stored.header.target,
                        cumulative_subsidy_issued: 0,
                    },
                    undo,
                ))
            },
        )
        .unwrap();

        assert_eq!(recovered.active_tip.hash, genesis);
        assert_eq!(recovered.active_tip.height, 0);
        assert_eq!(recovered.utxos, genesis_utxos);
        assert!(recovered.index.get(&uncommitted_child).is_some());
        assert!(recovered
            .utxos
            .get(&OutPoint {
                transaction_id: uncommitted_child,
                output_index: 0,
            })
            .is_none());
        // Startup recovery truncates the incomplete frame while preserving
        // the previously committed checkpoint.
        assert_eq!(fs::metadata(&journal_path).unwrap().len(), checkpoint_len);

        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn invalid_stored_side_branch_rejects_recovery_even_when_checkpoint_branch_is_valid() {
        use crate::transaction::TxOutput;
        use crate::utxo_store::RecoveredChainstate;

        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        let selected = [2; 32];
        let invalid_sibling = [3; 32];
        store
            .put_block(&genesis, &block([0; 32], 1), limits())
            .unwrap();
        store
            .put_block(&selected, &block(genesis, 2), limits())
            .unwrap();
        store
            .put_block(&invalid_sibling, &block(genesis, 3), limits())
            .unwrap();

        let mut expected = UtxoSet::new();
        expected
            .apply_block(
                genesis,
                &[TxOutput {
                    value: 1,
                    locking_script: vec![0x51],
                }],
                &[],
                0,
            )
            .unwrap();
        let (_, selected_undo) = expected
            .apply_block(
                selected,
                &[TxOutput {
                    value: 2,
                    locking_script: vec![0x51],
                }],
                &[],
                0,
            )
            .unwrap();
        let checkpoint = RecoveredChainstate {
            sequence: 1,
            height: 1,
            block_hash: selected,
            cumulative_subsidy_issued: 5,
            utxos: expected,
            undo_payload: selected_undo.serialize().unwrap(),
        };

        let result = recover_validated_chainstate(
            &store,
            &genesis,
            limits(),
            tx_limits(),
            &UtxoSet::new(),
            &checkpoint,
            |id, stored, transactions, _index, staged, parent| {
                if *id == invalid_sibling {
                    return Err("stored side branch failed consensus validation");
                }
                let (_, undo) = staged
                    .apply_block(*id, &transactions[0].outputs, &[], 0)
                    .unwrap();
                Ok::<_, &'static str>((
                    IndexedBlock {
                        hash: *id,
                        parent_hash: stored.header.previous_block_hash,
                        height: parent.map_or(0, |p| p.height + 1),
                        timestamp: stored.header.timestamp,
                        target: stored.header.target,
                        cumulative_subsidy_issued: parent
                            .map_or(0, |p| p.cumulative_subsidy_issued + 5),
                    },
                    undo,
                ))
            },
        );

        assert!(matches!(
            result,
            Err(BlockRecoveryError::Validation(
                "stored side branch failed consensus validation"
            ))
        ));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn missing_journal_checkpoint_fails_before_consensus_replay() {
        let path = directory();
        let store = BlockStore::open(path.join("blocks")).unwrap();
        let missing_journal = path.join("missing-chainstate.wal");

        let result = recover_validated_chainstate_from_journal(
            &store,
            &missing_journal,
            &[1; 32],
            limits(),
            tx_limits(),
            &UtxoSet::new(),
            |_, _, _, _, _, _| -> Result<(IndexedBlock, BlockUndo), &'static str> {
                panic!("consensus replay must not run without a journal checkpoint")
            },
        );

        assert!(matches!(
            result,
            Err(BlockRecoveryError::JournalCheckpointMissing)
        ));
        fs::remove_dir_all(path).unwrap();
    }
}

/// Fully staged result of replaying stored blocks from a trusted genesis prestate.
#[derive(Debug)]
pub struct RecoveredValidatedChainstate {
    /// Metadata for every fully validated stored branch, including side branches.
    pub index: BranchBlockIndex,
    /// The journal-selected active tip. Stored descendants not committed to the
    /// journal remain indexed but do not become active during startup recovery.
    pub active_tip: IndexedBlock,
    pub utxos: UtxoSet,
    pub tip_undo: BlockUndo,
}

/// Replay using the default aggregate block-store recovery budget.
pub fn recover_validated_chainstate<E, F>(
    store: &BlockStore,
    genesis_id: &[u8; 32],
    limits: BlockEncodingLimits,
    transaction_limits: TransactionEncodingLimits,
    initial_utxos: &UtxoSet,
    checkpoint: &RecoveredChainstate,
    validate_and_apply: F,
) -> Result<RecoveredValidatedChainstate, BlockRecoveryError<E>>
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
    recover_validated_chainstate_with_recovery_limits(
        store,
        genesis_id,
        limits,
        BlockStoreRecoveryLimits::default(),
        transaction_limits,
        initial_utxos,
        checkpoint,
        validate_and_apply,
    )
}

/// Replay every stored block into a private UTXO set and compare the result
/// with the durable journal checkpoint. The initial set must be the trusted
/// pre-genesis state; the callback must perform complete contextual consensus
/// validation and apply exactly one block transition to `staged_utxos`.
///
/// No partially replayed state escapes on validation failure. This does not
/// independently prove the genesis prestate or consensus rules: those are
/// supplied by the caller. The persisted checkpoint is accepted only when its
/// tip metadata, complete UTXO set, and tip undo record match the replay.
pub fn recover_validated_chainstate_with_recovery_limits<E, F>(
    store: &BlockStore,
    genesis_id: &[u8; 32],
    limits: BlockEncodingLimits,
    recovery_limits: BlockStoreRecoveryLimits,
    transaction_limits: TransactionEncodingLimits,
    initial_utxos: &UtxoSet,
    checkpoint: &RecoveredChainstate,
    mut validate_and_apply: F,
) -> Result<RecoveredValidatedChainstate, BlockRecoveryError<E>>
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
    use std::collections::BTreeMap;

    enum RecoveryEvent {
        Enter([u8; 32], Option<IndexedBlock>),
        Exit(BlockUndo),
    }

    let ordered =
        store.load_linked_blocks_from_genesis_with_limits(genesis_id, limits, recovery_limits)?;
    let mut blocks = BTreeMap::new();
    let mut children: BTreeMap<[u8; 32], Vec<[u8; 32]>> = BTreeMap::new();
    for (id, block) in ordered {
        children
            .entry(block.header.previous_block_hash)
            .or_default()
            .push(id);
        blocks.insert(id, block);
    }
    for ids in children.values_mut() {
        ids.sort_unstable();
    }

    let mut index = BranchBlockIndex::new();
    let mut staged_utxos = initial_utxos.clone();
    let mut checkpoint_state = None;
    let mut visited = 0usize;
    let mut events = vec![RecoveryEvent::Enter(*genesis_id, None)];

    // Depth-first traversal uses each block's undo when backtracking. This
    // keeps one mutable UTXO view instead of cloning the full set per fork,
    // and avoids recursive call-stack growth on long chains.
    while let Some(event) = events.pop() {
        match event {
            RecoveryEvent::Exit(undo) => staged_utxos
                .disconnect_transactions(&undo)
                .map_err(BlockRecoveryError::Disconnect)?,
            RecoveryEvent::Enter(block_id, parent) => {
                let block = blocks
                    .get(&block_id)
                    .ok_or(BlockRecoveryError::MetadataMismatch)?;
                if parent.is_none() && block.header.previous_block_hash != [0; 32] {
                    return Err(BlockRecoveryError::MetadataMismatch);
                }
                let transactions = block
                    .transactions
                    .iter()
                    .map(|bytes| {
                        Transaction::deserialize(bytes, transaction_limits)
                            .map_err(BlockRecoveryError::TransactionDecode)
                    })
                    .collect::<Result<Vec<_>, _>>()?;

                let (metadata, undo) = validate_and_apply(
                    &block_id,
                    block,
                    &transactions,
                    &index,
                    &mut staged_utxos,
                    parent.as_ref(),
                )
                .map_err(BlockRecoveryError::Validation)?;
                if metadata.hash != block_id
                    || metadata.parent_hash != block.header.previous_block_hash
                    || metadata.timestamp != block.header.timestamp
                    || metadata.target != block.header.target
                    || metadata.height != parent.map_or(0, |p| p.height.saturating_add(1))
                {
                    return Err(BlockRecoveryError::MetadataMismatch);
                }

                match parent {
                    None => index.insert_genesis(metadata)?,
                    Some(_) => index.insert_validated_child(metadata)?,
                }
                visited = visited.saturating_add(1);
                if metadata.hash == checkpoint.block_hash {
                    checkpoint_state = Some((staged_utxos.clone(), undo.clone(), metadata));
                }

                // Exit the current block after all its children have been
                // explored, restoring the exact parent-branch UTXO state.
                events.push(RecoveryEvent::Exit(undo));
                if let Some(child_ids) = children.get(&block_id) {
                    for child_id in child_ids.iter().rev() {
                        events.push(RecoveryEvent::Enter(*child_id, Some(metadata)));
                    }
                }
            }
        }
    }

    if visited != blocks.len() {
        return Err(BlockRecoveryError::MetadataMismatch);
    }
    let (recovered_utxos, tip_undo, tip) =
        checkpoint_state.ok_or(BlockRecoveryError::CheckpointMismatch)?;
    let undo_matches = if checkpoint.undo_payload.is_empty() {
        checkpoint.height == 0 && tip_undo == BlockUndo::default()
    } else {
        tip_undo
            == checkpoint
                .decode_undo()
                .map_err(|_| BlockRecoveryError::CheckpointMismatch)?
    };

    if tip.hash != checkpoint.block_hash
        || tip.height != checkpoint.height
        || tip.cumulative_subsidy_issued != checkpoint.cumulative_subsidy_issued
        || recovered_utxos != checkpoint.utxos
        || !undo_matches
    {
        return Err(BlockRecoveryError::CheckpointMismatch);
    }

    Ok(RecoveredValidatedChainstate {
        index,
        active_tip: tip,
        utxos: recovered_utxos,
        tip_undo,
    })
}

/// Load the journal checkpoint and replay with the default aggregate recovery budget.
pub fn recover_validated_chainstate_from_journal<E, F>(
    store: &BlockStore,
    journal_path: impl AsRef<Path>,
    genesis_id: &[u8; 32],
    limits: BlockEncodingLimits,
    transaction_limits: TransactionEncodingLimits,
    initial_utxos: &UtxoSet,
    validate_and_apply: F,
) -> Result<RecoveredValidatedChainstate, BlockRecoveryError<E>>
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
    recover_validated_chainstate_from_journal_with_recovery_limits(
        store,
        journal_path,
        genesis_id,
        limits,
        BlockStoreRecoveryLimits::default(),
        transaction_limits,
        initial_utxos,
        validate_and_apply,
    )
}

/// Load the latest durable journal checkpoint and verify it against a full,
/// consensus-gated replay from the caller's trusted pre-genesis UTXO state.
///
/// The journal reader may truncate an incomplete final frame as part of its
/// documented torn-tail recovery. Complete invalid records remain hard errors.
pub fn recover_validated_chainstate_from_journal_with_recovery_limits<E, F>(
    store: &BlockStore,
    journal_path: impl AsRef<Path>,
    genesis_id: &[u8; 32],
    limits: BlockEncodingLimits,
    recovery_limits: BlockStoreRecoveryLimits,
    transaction_limits: TransactionEncodingLimits,
    initial_utxos: &UtxoSet,
    validate_and_apply: F,
) -> Result<RecoveredValidatedChainstate, BlockRecoveryError<E>>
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
    // Lock order is block store, then journal. Block inserts and journal
    // transitions are excluded until the checkpoint has been fully replayed.
    let _store_lock = store.lock_exclusive()?;
    ChainstateJournal::with_recovered_mixed(journal_path, |checkpoint| {
        let checkpoint = checkpoint.ok_or(BlockRecoveryError::JournalCheckpointMissing)?;
        recover_validated_chainstate_with_recovery_limits(
            store,
            genesis_id,
            limits,
            recovery_limits,
            transaction_limits,
            initial_utxos,
            &checkpoint,
            validate_and_apply,
        )
    })?
}
