//! Exact validator for the checked-in regtest genesis trust anchor.
//!
//! This is intentionally limited to the draft regtest vector. It does not
//! authorize mainnet/testnet startup or promote the regtest manifest to an
//! approved production network profile.

use sha2::{Digest, Sha256};

use crate::block::Block;
use crate::block_index::IndexedBlock;
use crate::pow::Hash256;
use crate::pow_engine::PowEngine;
use crate::transaction::Transaction;
use crate::transaction_hash::{
    serialize_full_transaction, transaction_id, TransactionEncodingLimits,
};
use crate::utxo::{BlockUndo, UtxoSet};

const REGTEST_SIGNING_ID: [u8; 16] = [
    0xc0, 0x35, 0x07, 0xae, 0xfe, 0xa2, 0x29, 0xae, 0x79, 0x18, 0x48, 0x03, 0xd2, 0x4a, 0xd8, 0xfa,
];
const GENESIS_KEY_DOMAIN: &[u8] = b"SleepPanda/RandomX/genesis-key/v1\0";
const EXPECTED_GENESIS_KEY: Hash256 = [
    0xc7, 0x1f, 0x37, 0x91, 0x5f, 0x50, 0x15, 0x30, 0xf3, 0xb0, 0x6a, 0x35, 0x05, 0x2e, 0x4a, 0xf7,
    0x5f, 0xbc, 0x51, 0xc4, 0xd7, 0xda, 0x7f, 0x8f, 0x03, 0x90, 0xf2, 0xf3, 0x24, 0xbf, 0xbf, 0x29,
];
const EXPECTED_TXID: Hash256 = [
    0x82, 0x50, 0x66, 0x7e, 0xe4, 0x38, 0x6f, 0x8f, 0xda, 0xb1, 0xc4, 0xae, 0xb2, 0x04, 0x2b, 0xca,
    0xe0, 0x3a, 0x76, 0x83, 0x4c, 0x5f, 0xc5, 0x1d, 0x85, 0x8b, 0x6a, 0x81, 0x2a, 0x5a, 0xed, 0x3e,
];
const EXPECTED_BLOCK_ID: Hash256 = [
    0xf8, 0x4c, 0x3a, 0x44, 0xf4, 0x7d, 0x14, 0xc8, 0xe1, 0x59, 0xfe, 0xd3, 0xd4, 0x2f, 0xe4, 0x86,
    0xec, 0x9e, 0xa3, 0xd9, 0xe4, 0x02, 0x6e, 0x67, 0x87, 0x54, 0x43, 0xbb, 0x1d, 0x67, 0xff, 0x3b,
];
const GENESIS_TIMESTAMP: u64 = 1_798_761_602;
const GENESIS_TX_HEX: &str = "01000000010000000000000000000000000000000000000000000000000000000000000000000000ffffffff00000000ffffffff010000000000000000000000010000006a00000000";

#[derive(Debug, PartialEq, Eq)]
pub enum RegtestGenesisError<E> {
    WrongBlockId,
    WrongHeader,
    WrongTransactionCount,
    WrongGenesisTransaction,
    WrongTransactionId,
    NonEmptyGenesisUtxoSet,
    PowEngine(E),
}

fn decode_hex(input: &str) -> Vec<u8> {
    input
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let digit = |b: u8| match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                _ => panic!("invalid internal genesis hex constant"),
            };
            digit(pair[0]) * 16 + digit(pair[1])
        })
        .collect()
}

/// Validate the exact regtest genesis block and return its trusted index record.
///
/// The engine must implement the approved RandomX v2.0.1 behavior. This function
/// checks the exact transaction bytes, header fields, key derivation and digest.
/// It never accepts a caller-provided genesis ID without independently recomputing it.
pub fn validate_regtest_genesis<E: PowEngine>(
    supplied_id: &[u8; 32],
    block: &Block,
    transactions: &[Transaction],
    staged_utxos: &mut UtxoSet,
    engine: &E,
) -> Result<(IndexedBlock, BlockUndo), RegtestGenesisError<E::Error>> {
    if !staged_utxos.is_empty() {
        return Err(RegtestGenesisError::NonEmptyGenesisUtxoSet);
    }
    if block.transactions.len() != 1 || transactions.len() != 1 {
        return Err(RegtestGenesisError::WrongTransactionCount);
    }
    let expected_tx = decode_hex(GENESIS_TX_HEX);
    if block.transactions[0] != expected_tx {
        return Err(RegtestGenesisError::WrongGenesisTransaction);
    }
    let limits = TransactionEncodingLimits {
        max_encoded_bytes: 256,
        max_inputs: 1,
        max_outputs: 1,
        max_locking_script_bytes: 1,
        max_unlocking_data_bytes: 1,
    };
    let full_encoding = serialize_full_transaction(&transactions[0], limits)
        .map_err(|_| RegtestGenesisError::WrongGenesisTransaction)?;
    if full_encoding != expected_tx {
        return Err(RegtestGenesisError::WrongGenesisTransaction);
    }
    let txid = transaction_id(&transactions[0], limits)
        .map_err(|_| RegtestGenesisError::WrongTransactionId)?;
    if txid != EXPECTED_TXID {
        return Err(RegtestGenesisError::WrongTransactionId);
    }

    let header = &block.header;
    if header.version != 1
        || header.previous_block_hash != [0; 32]
        || header.transaction_merkle_root != EXPECTED_TXID
        || header.timestamp != GENESIS_TIMESTAMP
        || header.target != [0xff; 32]
        || header.nonce != 0
    {
        return Err(RegtestGenesisError::WrongHeader);
    }

    let derived_key: Hash256 =
        Sha256::digest([GENESIS_KEY_DOMAIN, REGTEST_SIGNING_ID.as_slice()].concat()).into();
    if derived_key != EXPECTED_GENESIS_KEY {
        return Err(RegtestGenesisError::WrongHeader);
    }
    let digest = engine
        .hash(&derived_key, &header.serialize())
        .map_err(RegtestGenesisError::PowEngine)?;
    if digest != EXPECTED_BLOCK_ID || supplied_id != &EXPECTED_BLOCK_ID {
        return Err(RegtestGenesisError::WrongBlockId);
    }

    Ok((
        IndexedBlock {
            hash: EXPECTED_BLOCK_ID,
            parent_hash: [0; 32],
            height: 0,
            timestamp: GENESIS_TIMESTAMP,
            target: [0xff; 32],
            cumulative_subsidy_issued: 0,
        },
        BlockUndo::default(),
    ))
}


/// Errors while opening an approved Regtest chainstate with the pinned genesis validator.
#[derive(Debug)]
pub enum ApprovedRegtestChainstateRecoveryError {
    Profile(crate::network_profile_limits::ApprovedProfileResourceLimitError),
    RandomX(crate::randomx::RandomXError),
    Recovery(
        crate::node_chainstate::ApprovedProfileChainstateRecoveryError<
            crate::node_chainstate::RecoveryConsensusError<
                RegtestGenesisError<crate::randomx::RandomXError>,
            >,
        >,
    ),
}

/// Recover an approved Regtest profile using its network-derived RandomX key,
/// an empty pre-genesis UTXO set, and the exact checked-in Regtest genesis
/// validator. This intentionally cannot be used for other networks.
pub fn recover_approved_regtest_chainstate(
    block_store: crate::block_store::BlockStore,
    journal_path: impl AsRef<std::path::Path>,
    config: crate::node_chainstate::NodeChainstateConfig,
    profile_json: &[u8],
    adjusted_time: u64,
) -> Result<crate::node_chainstate::NodeChainstate, ApprovedRegtestChainstateRecoveryError> {
    let profile =
        crate::network_profile_limits::approved_profile_runtime_config_from_json(profile_json)
            .map_err(ApprovedRegtestChainstateRecoveryError::Profile)?;
    let genesis_key: Hash256 = Sha256::digest(
        [GENESIS_KEY_DOMAIN, profile.network_id.as_slice()].concat(),
    )
    .into();
    let engine = crate::randomx::RandomXEngine::new(&genesis_key)
        .map_err(ApprovedRegtestChainstateRecoveryError::RandomX)?;

    crate::node_chainstate::NodeChainstate::recover_with_approved_profile_consensus(
        block_store,
        journal_path,
        config,
        profile_json,
        &UtxoSet::new(),
        &engine,
        adjusted_time,
        |id, block, transactions, staged_utxos| {
            validate_regtest_genesis(id, block, transactions, staged_utxos, &engine)
        },
    )
    .map_err(ApprovedRegtestChainstateRecoveryError::Recovery)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockEncodingLimits;
    use crate::block_store::{BlockStore, BlockStoreRecoveryLimits};
    use crate::block_validation::BlockValidationParams;
    use crate::chainstate_transition::ChainTip;
    use crate::header::BlockHeader;
    use crate::node_chainstate::{NodeChainstate, NodeChainstateConfig};
    use crate::transaction::{OutPoint, TxInput, TxOutput};
    use crate::transaction_hash::TransactionEncodingLimits;
    use crate::utxo_store::ChainstateJournal;
    use std::time::{SystemTime, UNIX_EPOCH};

    // Lightweight test double for rejection-path tests only. The exact-vector
    // test below deliberately uses the real pinned RandomX implementation.
    struct ExpectedVectorEngine;
    impl PowEngine for ExpectedVectorEngine {
        type Error = ();
        fn hash(&self, key: &[u8], input: &[u8]) -> Result<Hash256, Self::Error> {
            assert_eq!(key, EXPECTED_GENESIS_KEY);
            assert_eq!(input.len(), 116);
            assert_eq!(u32::from_le_bytes(input[0..4].try_into().unwrap()), 1);
            Ok(EXPECTED_BLOCK_ID)
        }
    }

    fn fixture() -> (Block, Vec<Transaction>) {
        let tx = Transaction {
            version: 1,
            inputs: vec![TxInput {
                previous_output: OutPoint {
                    transaction_id: [0; 32],
                    output_index: u32::MAX,
                },
                unlocking_data: vec![],
                sequence: u32::MAX,
            }],
            outputs: vec![TxOutput {
                value: 0,
                locking_script: vec![0x6a],
            }],
            lock_time: 0,
        };
        let block = Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: [0; 32],
                transaction_merkle_root: EXPECTED_TXID,
                timestamp: GENESIS_TIMESTAMP,
                target: [0xff; 32],
                nonce: 0,
            },
            transactions: vec![decode_hex(GENESIS_TX_HEX)],
        };
        (block, vec![tx])
    }

    #[test]
    fn validates_exact_regtest_genesis_vector() {
        let (block, txs) = fixture();
        let engine = crate::randomx::RandomXEngine::new(&EXPECTED_GENESIS_KEY)
            .expect("initialize pinned RandomX light-mode engine");
        let (indexed, undo) = validate_regtest_genesis(
            &EXPECTED_BLOCK_ID,
            &block,
            &txs,
            &mut UtxoSet::new(),
            &engine,
        )
        .unwrap();
        assert_eq!(indexed.hash, EXPECTED_BLOCK_ID);
        assert_eq!(indexed.height, 0);
        assert_eq!(undo, BlockUndo::default());
    }

    #[test]
    fn rejects_a_different_genesis_timestamp_before_hashing() {
        let (mut block, txs) = fixture();
        block.header.timestamp += 1;
        let result = validate_regtest_genesis(
            &EXPECTED_BLOCK_ID,
            &block,
            &txs,
            &mut UtxoSet::new(),
            &ExpectedVectorEngine,
        );
        assert_eq!(result, Err(RegtestGenesisError::WrongHeader));
    }

    #[test]
    fn rejects_a_different_genesis_id() {
        let (block, txs) = fixture();
        let result = validate_regtest_genesis(
            &[1; 32],
            &block,
            &txs,
            &mut UtxoSet::new(),
            &ExpectedVectorEngine,
        );
        assert_eq!(result, Err(RegtestGenesisError::WrongBlockId));
    }

    #[test]
    fn exact_genesis_validator_is_used_by_chainstate_recovery() {
        let root = std::env::temp_dir().join(format!(
            "spnd-regtest-genesis-recovery-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = BlockStore::open(root.join("blocks")).unwrap();
        let journal = root.join("chainstate.wal");
        let (block, _) = fixture();
        let engine = crate::randomx::RandomXEngine::new(&EXPECTED_GENESIS_KEY).unwrap();
        store
            .put_block(
                &EXPECTED_BLOCK_ID,
                &block,
                BlockEncodingLimits {
                    max_block_bytes: 1_000_000,
                    max_transactions: 10,
                    max_transaction_bytes: 100_000,
                },
            )
            .unwrap();
        ChainstateJournal::initialize_v2_checkpoint(
            &journal,
            ChainTip {
                height: 0,
                hash: EXPECTED_BLOCK_ID,
                cumulative_subsidy_issued: 0,
            },
            &UtxoSet::new(),
        )
        .unwrap();

        let recovered = NodeChainstate::recover_with_consensus(
            store,
            &journal,
            NodeChainstateConfig {
                genesis_block_hash: EXPECTED_BLOCK_ID,
                validation: BlockValidationParams {
                    network_pow_limit: [0xff; 32],
                    max_coinbase_transaction_bytes: 100_000,
                    retarget_interval: 2_016,
                    target_timespan_seconds: 120_960,
                    max_timespan_factor: 4,
                    transaction_limits: TransactionEncodingLimits {
                        max_encoded_bytes: 100_000,
                        max_inputs: 100,
                        max_outputs: 100,
                        max_locking_script_bytes: 10_000,
                        max_unlocking_data_bytes: 10_000,
                    },
                },
                network_id: [0x52; crate::signing::NETWORK_ID_LENGTH],
                block_limits: BlockEncodingLimits {
                    max_block_bytes: 1_000_000,
                    max_transactions: 10,
                    max_transaction_bytes: 100_000,
                },
                block_store_recovery_limits: BlockStoreRecoveryLimits::default(),
            },
            &UtxoSet::new(),
            &engine,
            GENESIS_TIMESTAMP,
            |id, block, transactions, utxos| {
                validate_regtest_genesis(id, block, transactions, utxos, &engine)
                    .map_err(|error| format!("{error:?}"))
            },
        )
        .unwrap();

        assert_eq!(recovered.active_tip().hash, EXPECTED_BLOCK_ID);
        assert_eq!(recovered.active_tip().height, 0);
        assert!(recovered.utxos().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_nonempty_pre_genesis_utxo_state() {
        let (block, txs) = fixture();
        let mut utxos = UtxoSet::new();
        utxos
            .insert_trusted(
                crate::transaction::OutPoint {
                    transaction_id: [9; 32],
                    output_index: 0,
                },
                crate::transaction::TxOutput {
                    value: 1,
                    locking_script: vec![0x51],
                },
            )
            .unwrap();
        let result = validate_regtest_genesis(
            &EXPECTED_BLOCK_ID,
            &block,
            &txs,
            &mut utxos,
            &ExpectedVectorEngine,
        );
        assert_eq!(result, Err(RegtestGenesisError::NonEmptyGenesisUtxoSet));
    }
}

/// A recovered Regtest chainstate that retains exclusive ownership of its
/// data directory for as long as the state is in use.
pub struct LockedApprovedRegtestChainstate {
    _data_dir_lock: crate::node_data_dir::NodeDataDirLock,
    pub chainstate: crate::node_chainstate::NodeChainstate,
}

impl LockedApprovedRegtestChainstate {
    /// Transfer the lock and recovered state into a longer-lived process supervisor.
    ///
    /// The caller must retain the returned lock for as long as it owns or accesses
    /// the chainstate; dropping it early would permit a second process to open the
    /// same data directory concurrently.
    pub fn into_parts(
        self,
    ) -> (crate::node_data_dir::NodeDataDirLock, crate::node_chainstate::NodeChainstate) {
        (self._data_dir_lock, self.chainstate)
    }
}

/// Failures while acquiring the process-lifetime lock and recovering Regtest state.
#[derive(Debug)]
pub enum LockedRegtestRecoveryError {
    DataDirectory(std::io::Error),
    NotRegtestProfile,
    ProfileConfig(crate::node_chainstate::NodeChainstateProfileConfigError),
    BlockStore(crate::block_store::BlockStoreIoError),
    Recovery(ApprovedRegtestChainstateRecoveryError),
    RandomX(crate::randomx::RandomXError),
    ProfileRecovery(
        crate::approved_profile_recovery::LockedApprovedProfileRecoveryError<
            RegtestGenesisError<crate::randomx::RandomXError>,
        >,
    ),
}

/// Acquire the data-directory lock and recover existing Regtest chainstate.
///
/// The directory and its `blocks` subdirectory must already exist. The
/// profile must be approved and match both independently supplied trust
/// anchors. The returned value retains the lock; dropping it releases the
/// directory for another process. No network sockets are opened here.
pub fn recover_locked_approved_regtest_chainstate(
    data_directory: impl AsRef<std::path::Path>,
    profile_json: &[u8],
    trusted_network_id: [u8; crate::signing::NETWORK_ID_LENGTH],
    trusted_genesis_block_hash: [u8; 32],
    adjusted_time: u64,
    recovery_limits: crate::block_store::BlockStoreRecoveryLimits,
) -> Result<LockedApprovedRegtestChainstate, LockedRegtestRecoveryError> {
    let profile =
        crate::network_profile_limits::approved_profile_runtime_config_from_json(profile_json)
            .map_err(|error| LockedRegtestRecoveryError::ProfileConfig(
                crate::node_chainstate::NodeChainstateProfileConfigError::Profile(error),
            ))?;
    if profile.network_id != REGTEST_SIGNING_ID {
        return Err(LockedRegtestRecoveryError::NotRegtestProfile);
    }

    // Keep this convenience wrapper Regtest-only, but route its storage and
    // replay lifecycle through the shared approved-profile recovery boundary.
    let genesis_key: Hash256 = Sha256::digest(
        [GENESIS_KEY_DOMAIN, profile.network_id.as_slice()].concat(),
    )
    .into();
    let engine = crate::randomx::RandomXEngine::new(&genesis_key)
        .map_err(LockedRegtestRecoveryError::RandomX)?;
    let recovered = crate::approved_profile_recovery::recover_locked_approved_profile_chainstate(
        data_directory,
        profile_json,
        trusted_network_id,
        trusted_genesis_block_hash,
        adjusted_time,
        recovery_limits,
        &UtxoSet::new(),
        &engine,
        |id, block, transactions, staged_utxos| {
            validate_regtest_genesis(id, block, transactions, staged_utxos, &engine)
        },
    )
    .map_err(LockedRegtestRecoveryError::ProfileRecovery)?;
    let (lock, chainstate) = recovered.into_parts();

    Ok(LockedApprovedRegtestChainstate {
        _data_dir_lock: lock,
        chainstate,
    })
}
