//! Consensus-gated reconstruction of the in-memory block index from disk.
//!
//! The supplied validator is responsible for full network consensus checks.
//! This module enforces that validation output matches the stored block and
//! that records are inserted in parent-before-child order.

use crate::block::BlockEncodingLimits;
use crate::block_index::{BlockIndexError, BranchBlockIndex, IndexedBlock};
use crate::block_store::{BlockStore, BlockStoreIoError};

#[derive(Debug)]
pub enum BlockRecoveryError<E> {
    Store(BlockStoreIoError),
    Index(BlockIndexError),
    Validation(E),
    MetadataMismatch,
}
impl<E> From<BlockStoreIoError> for BlockRecoveryError<E> {
    fn from(error: BlockStoreIoError) -> Self { Self::Store(error) }
}
impl<E> From<BlockIndexError> for BlockRecoveryError<E> {
    fn from(error: BlockIndexError) -> Self { Self::Index(error) }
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
    mut validate: F,
) -> Result<BranchBlockIndex, BlockRecoveryError<E>>
where
    F: FnMut(&[u8; 32], &crate::block::Block, Option<&IndexedBlock>) -> Result<IndexedBlock, E>,
{
    let ordered = store.load_linked_blocks_from_genesis(genesis_id, limits)?;
    let mut index = BranchBlockIndex::new();
    for (block_id, block) in &ordered {
        let parent = if block_id == genesis_id {
            if block.header.previous_block_hash != [0; 32] {
                return Err(BlockRecoveryError::MetadataMismatch);
            }
            None
        } else {
            Some(index.get(&block.header.previous_block_hash)
                .ok_or(BlockRecoveryError::MetadataMismatch)?)
        };
        let metadata = validate(block_id, block, parent).map_err(BlockRecoveryError::Validation)?;
        if metadata.hash != *block_id || metadata.parent_hash != block.header.previous_block_hash {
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
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn directory() -> PathBuf {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("spnd-recovery-{}-{stamp}", std::process::id()))
    }
    fn block(parent: [u8; 32], marker: u8) -> Block {
        Block {
            header: BlockHeader {
                version: 1, previous_block_hash: parent,
                transaction_merkle_root: [marker; 32],
                timestamp: 1_700_000_000 + u64::from(marker),
                target: [0x33; 32], nonce: u64::from(marker),
            },
            transactions: vec![vec![marker]],
        }
    }
    fn limits() -> BlockEncodingLimits {
        BlockEncodingLimits { max_block_bytes: 4096, max_transactions: 2, max_transaction_bytes: 1024 }
    }

    #[test]
    fn rebuilds_index_only_after_validator_accepts_parent_ordered_blocks() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        let child = [2; 32];
        store.put_block(&child, &block(genesis, 2), limits()).unwrap();
        store.put_block(&genesis, &block([0; 32], 1), limits()).unwrap();
        let index = recover_validated_block_index(&store, &genesis, limits(), |id, block, parent| {
            let (height, subsidy) = match parent {
                None => (0, 0),
                Some(parent) => (parent.height + 1, parent.cumulative_subsidy_issued + 5),
            };
            Ok::<_, &'static str>(IndexedBlock {
                hash: *id, parent_hash: block.header.previous_block_hash, height,
                timestamp: block.header.timestamp, target: block.header.target,
                cumulative_subsidy_issued: subsidy,
            })
        }).unwrap();
        assert_eq!(index.get(&genesis).unwrap().height, 0);
        assert_eq!(index.get(&child).unwrap().height, 1);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn validator_rejection_prevents_index_reconstruction() {
        let path = directory();
        let store = BlockStore::open(&path).unwrap();
        let genesis = [1; 32];
        store.put_block(&genesis, &block([0; 32], 1), limits()).unwrap();
        let result = recover_validated_block_index(&store, &genesis, limits(), |_, _, _| {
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
        store.put_block(&genesis, &block([0; 32], 1), limits()).unwrap();
        let result = recover_validated_block_index(&store, &genesis, limits(), |_, block, _| {
            Ok::<_, &'static str>(IndexedBlock {
                hash: [9; 32], parent_hash: block.header.previous_block_hash, height: 0,
                timestamp: block.header.timestamp, target: block.header.target,
                cumulative_subsidy_issued: 0,
            })
        });
        assert!(matches!(result, Err(BlockRecoveryError::MetadataMismatch)));
        fs::remove_dir_all(path).unwrap();
    }
}
