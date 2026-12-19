//! Bounded GetBlocks serving bridge between typed peer requests and block storage.
//!
//! This builds transport-ready response payloads from stored serialized block
//! bodies. It performs no consensus admission and never fabricates missing data.

use crate::block_store::{BlockStore, BlockStoreIoError};
use crate::p2p_blocks::{
    BlocksPayload, BlocksPayloadError, ENTRY_PREFIX_BYTES, MAX_BLOCKS_PER_RESPONSE,
};
use crate::p2p_getblocks::GetBlocksPayload;

#[derive(Debug)]
pub enum GetBlocksServeError {
    Store(BlockStoreIoError),
    InvalidLimits,
    FirstBlockExceedsResponseBudget,
    LengthOverflow,
    Payload(BlocksPayloadError),
}

impl From<BlockStoreIoError> for GetBlocksServeError {
    fn from(error: BlockStoreIoError) -> Self {
        Self::Store(error)
    }
}
impl From<BlocksPayloadError> for GetBlocksServeError {
    fn from(error: BlocksPayloadError) -> Self {
        Self::Payload(error)
    }
}

/// Retrieve request IDs in their original order, greedily fitting entries
/// under the aggregate response budget. Stops at the first body that would
/// overflow once at least one entry is included. A too-large first body is
/// surfaced as an error rather than an empty reply.
pub fn serve_getblocks(
    store: &BlockStore,
    request: &GetBlocksPayload,
    max_block_bytes: usize,
    max_response_bytes: usize,
) -> Result<BlocksPayload, GetBlocksServeError> {
    if max_block_bytes == 0 || max_response_bytes < 2 + ENTRY_PREFIX_BYTES {
        return Err(GetBlocksServeError::InvalidLimits);
    }
    if request.block_ids.is_empty() {
        return Err(GetBlocksServeError::InvalidLimits);
    }
    let mut blocks = Vec::new();
    let mut total = 2usize;
    for id in &request.block_ids {
        if blocks.len() >= MAX_BLOCKS_PER_RESPONSE {
            break;
        }
        let body = store.get(id, max_block_bytes)?;
        let next = total
            .checked_add(ENTRY_PREFIX_BYTES)
            .and_then(|n| n.checked_add(body.len()))
            .ok_or(GetBlocksServeError::LengthOverflow)?;
        if next > max_response_bytes {
            if blocks.is_empty() {
                return Err(GetBlocksServeError::FirstBlockExceedsResponseBudget);
            }
            break;
        }
        total = next;
        blocks.push((*id, body));
    }
    if blocks.is_empty() {
        return Err(GetBlocksServeError::InvalidLimits);
    }
    let response = BlocksPayload { blocks };
    // Defense in depth: confirm this service's budget and the wire codec agree.
    response.encode(max_response_bytes)?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "sleep-panda-p2p-serve-{}-{stamp}",
            std::process::id()
        ))
    }

    #[test]
    fn serves_requested_order_and_caps_batch() {
        let dir = temp_dir();
        let store = BlockStore::open(&dir).unwrap();
        let first = [1; 32];
        let second = [2; 32];
        let third = [3; 32];
        store.put(&first, &[0xaa; 10], 100).unwrap();
        store.put(&second, &[0xbb; 10], 100).unwrap();
        store.put(&third, &[0xcc; 10], 100).unwrap();

        let request = GetBlocksPayload {
            block_ids: vec![second, first, third],
        };
        let result = serve_getblocks(
            &store,
            &request,
            100,
            2 + ENTRY_PREFIX_BYTES + 10 + ENTRY_PREFIX_BYTES + 10,
        )
        .unwrap();
        assert_eq!(
            result.blocks,
            vec![(second, vec![0xbb; 10]), (first, vec![0xaa; 10])]
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_first_body_that_cannot_fit_budget() {
        let dir = temp_dir();
        let store = BlockStore::open(&dir).unwrap();
        let id = [4; 32];
        store.put(&id, &[0xcc; 10], 100).unwrap();
        let request = GetBlocksPayload {
            block_ids: vec![id],
        };
        assert!(matches!(
            serve_getblocks(&store, &request, 100, 2 + ENTRY_PREFIX_BYTES + 9),
            Err(GetBlocksServeError::FirstBlockExceedsResponseBudget)
        ));
        fs::remove_dir_all(dir).unwrap();
    }
}
