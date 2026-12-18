//! Branch-aware index of blocks accepted by the full block validator.
//!
//! This module does not validate block headers, proof of work, transactions,
//! timestamps, or fork choice. Its caller must invoke `insert_validated_child`
//! only after full contextual block validation has succeeded. The index keeps
//! metadata by block identifier so ancestry queries always follow the requested
//! parent branch rather than looking up a height on a global active chain.

use std::collections::{HashMap, HashSet};

use crate::randomx_schedule::key_block_height;

/// Metadata for a block already accepted by the caller's full validator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexedBlock {
    pub hash: [u8; 32],
    pub parent_hash: [u8; 32],
    pub height: u64,
    pub timestamp: u64,
    /// Target committed by this block header, in canonical big-endian bytes.
    pub target: [u8; 32],
    pub cumulative_subsidy_issued: u128,
}

/// Errors from inserting records or resolving branch ancestry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockIndexError {
    ZeroBlockHash,
    DuplicateBlock,
    UnknownParent,
    InvalidGenesis,
    HeightMismatch,
    HeightOverflow,
    CandidateHeightMismatch,
    RequestedHeightAboveTip,
    MissingAncestor,
    NonMonotonicTimestamps,
    CommonBlockNotOnBranch,
}

/// Timestamp observations taken from one exact parent branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimestampSpan {
    pub start_height: u64,
    pub start_timestamp: u64,
    pub end_height: u64,
    pub end_timestamp: u64,
    pub elapsed_seconds: u64,
}

/// In-memory metadata index retaining competing validated branches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchBlockIndex {
    blocks: HashMap<[u8; 32], IndexedBlock>,
    genesis_hash: Option<[u8; 32]>,
}

impl BranchBlockIndex {
    /// Create an empty index. Exactly one genesis record may be registered.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the configured genesis block after its parameters have been
    /// independently checked against the network's frozen genesis definition.
    pub fn insert_genesis(&mut self, genesis: IndexedBlock) -> Result<(), BlockIndexError> {
        if genesis.hash == [0; 32] {
            return Err(BlockIndexError::ZeroBlockHash);
        }
        if genesis.height != 0 || genesis.parent_hash != [0; 32] {
            return Err(BlockIndexError::InvalidGenesis);
        }
        if self.genesis_hash.is_some() || !self.blocks.is_empty() {
            return Err(BlockIndexError::InvalidGenesis);
        }
        self.blocks.insert(genesis.hash, genesis);
        self.genesis_hash = Some(genesis.hash);
        Ok(())
    }

    /// Index a block only after full contextual validation has accepted it.
    ///
    /// This method checks index linkage and height consistency, but it is not a
    /// substitute for consensus validation. Competing children of one parent
    /// are retained so branch ancestry can be queried independently.
    pub fn insert_validated_child(&mut self, block: IndexedBlock) -> Result<(), BlockIndexError> {
        if block.hash == [0; 32] {
            return Err(BlockIndexError::ZeroBlockHash);
        }
        if self.blocks.contains_key(&block.hash) {
            return Err(BlockIndexError::DuplicateBlock);
        }
        let parent = self
            .blocks
            .get(&block.parent_hash)
            .ok_or(BlockIndexError::UnknownParent)?;
        let expected_height = parent
            .height
            .checked_add(1)
            .ok_or(BlockIndexError::HeightOverflow)?;
        if block.height != expected_height {
            return Err(BlockIndexError::HeightMismatch);
        }
        self.blocks.insert(block.hash, block);
        Ok(())
    }

    /// Build a compact block locator for synchronization against a remote peer.
    /// Walks the selected tip's exact ancestry newest-first, initially stepping
    /// one block at a time and exponentially increasing after ten entries.
    /// Genesis is always included for a common synchronization anchor.
    pub fn block_locator(&self, tip_hash: &[u8; 32]) -> Result<Vec<[u8; 32]>, BlockIndexError> {
        let tip = self
            .blocks
            .get(tip_hash)
            .ok_or(BlockIndexError::UnknownParent)?;
        let mut locator = Vec::new();
        let mut height = tip.height;
        let mut step = 1u64;

        loop {
            locator.push(self.ancestor_at_height(tip_hash, height)?.hash);
            if height == 0 {
                break;
            }
            if locator.len() > 10 {
                step = step.checked_mul(2).unwrap_or(u64::MAX);
            }
            height = height.saturating_sub(step);
        }
        Ok(locator)
    }

    /// Find the highest block on `tip_hash`'s ancestry that appears in a peer locator.
    /// Locator order is not trusted for fork choice; this walks our selected branch
    /// from its tip downward and therefore returns the highest local match.
    pub fn find_common_block(
        &self,
        tip_hash: &[u8; 32],
        peer_locator: &[[u8; 32]],
    ) -> Result<Option<IndexedBlock>, BlockIndexError> {
        let tip = self
            .blocks
            .get(tip_hash)
            .ok_or(BlockIndexError::UnknownParent)?;
        let locator: HashSet<[u8; 32]> = peer_locator.iter().copied().collect();
        let mut height = tip.height;
        loop {
            let block = self.ancestor_at_height(tip_hash, height)?;
            if locator.contains(&block.hash) {
                return Ok(Some(*block));
            }
            if height == 0 {
                return Ok(None);
            }
            height -= 1;
        }
    }

    /// Return up to `max_count` hashes after `common_hash` on the exact branch
    /// ending at `tip_hash`, in oldest-first order for sequential block serving.
    /// The common block must be an ancestor of the requested tip.
    pub fn block_hashes_after(
        &self,
        common_hash: &[u8; 32],
        tip_hash: &[u8; 32],
        max_count: usize,
    ) -> Result<Vec<[u8; 32]>, BlockIndexError> {
        let common = self
            .blocks
            .get(common_hash)
            .ok_or(BlockIndexError::UnknownParent)?;
        let tip = self
            .blocks
            .get(tip_hash)
            .ok_or(BlockIndexError::UnknownParent)?;
        if common.height > tip.height
            || self.ancestor_at_height(tip_hash, common.height)?.hash != *common_hash
        {
            return Err(BlockIndexError::CommonBlockNotOnBranch);
        }
        let count = (tip.height - common.height).min(max_count as u64);
        // Avoid forming `common.height + 1` when the common block is already
        // at the maximum representable height (or when the requested count is
        // zero). The inclusive range would otherwise overflow before iterating.
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut hashes = Vec::with_capacity(count as usize);
        for height in (common.height + 1)..=(common.height + count) {
            hashes.push(self.ancestor_at_height(tip_hash, height)?.hash);
        }
        Ok(hashes)
    }

    /// Return every indexed leaf block in deterministic hash order.
    ///
    /// A leaf is a validated block with no indexed child. The result includes
    /// the active tip and all competing side-branch tips; callers apply fork
    /// choice separately using cumulative chain work.
    pub fn leaf_hashes(&self) -> Vec<[u8; 32]> {
        let parents: HashSet<[u8; 32]> = self
            .blocks
            .values()
            .map(|block| block.parent_hash)
            .collect();
        let mut leaves: Vec<[u8; 32]> = self
            .blocks
            .keys()
            .filter(|hash| !parents.contains(*hash))
            .copied()
            .collect();
        leaves.sort_unstable();
        leaves
    }

    /// Return indexed metadata by exact block identifier.
    pub fn get(&self, hash: &[u8; 32]) -> Option<&IndexedBlock> {
        self.blocks.get(hash)
    }

    /// Resolve an ancestor by walking from the specified tip's parent links.
    ///
    /// This is intentionally branch-specific. It never consults a global
    /// height-to-hash mapping or assumes that the highest-work tip is selected.
    pub fn ancestor_at_height(
        &self,
        tip_hash: &[u8; 32],
        requested_height: u64,
    ) -> Result<&IndexedBlock, BlockIndexError> {
        let mut current = self
            .blocks
            .get(tip_hash)
            .ok_or(BlockIndexError::UnknownParent)?;

        if requested_height > current.height {
            return Err(BlockIndexError::RequestedHeightAboveTip);
        }

        while current.height > requested_height {
            current = self
                .blocks
                .get(&current.parent_hash)
                .ok_or(BlockIndexError::MissingAncestor)?;
        }
        Ok(current)
    }

    /// Return the timestamp span between two heights on one exact branch.
    ///
    /// This deliberately does not decide which heights a consensus retarget
    /// should sample. The caller supplies the start height after the network's
    /// retarget boundary semantics have been frozen.
    pub fn timestamp_span(
        &self,
        tip_hash: &[u8; 32],
        start_height: u64,
    ) -> Result<TimestampSpan, BlockIndexError> {
        let end = self
            .blocks
            .get(tip_hash)
            .ok_or(BlockIndexError::UnknownParent)?;
        let start = self.ancestor_at_height(tip_hash, start_height)?;

        // Validate every adjacent timestamp on the selected branch, not only
        // the endpoints: an intermediate block may move backwards while the
        // total span remains positive.
        let mut child = end;
        while child.height > start_height {
            let parent = self
                .blocks
                .get(&child.parent_hash)
                .ok_or(BlockIndexError::MissingAncestor)?;
            if child.timestamp < parent.timestamp {
                return Err(BlockIndexError::NonMonotonicTimestamps);
            }
            child = parent;
        }

        let elapsed_seconds = end
            .timestamp
            .checked_sub(start.timestamp)
            .ok_or(BlockIndexError::NonMonotonicTimestamps)?;

        Ok(TimestampSpan {
            start_height,
            start_timestamp: start.timestamp,
            end_height: end.height,
            end_timestamp: end.timestamp,
            elapsed_seconds,
        })
    }

    /// Resolve the RandomX key-block identifier for a candidate extending the
    /// exact supplied parent branch.
    pub fn randomx_key_block_hash_for_candidate(
        &self,
        parent_hash: &[u8; 32],
        candidate_height: u64,
    ) -> Result<[u8; 32], BlockIndexError> {
        let parent = self
            .blocks
            .get(parent_hash)
            .ok_or(BlockIndexError::UnknownParent)?;
        let expected_candidate_height = parent
            .height
            .checked_add(1)
            .ok_or(BlockIndexError::HeightOverflow)?;
        if candidate_height != expected_candidate_height {
            return Err(BlockIndexError::CandidateHeightMismatch);
        }

        let key_height = key_block_height(candidate_height);
        let key_block = self.ancestor_at_height(parent_hash, key_height)?;
        Ok(key_block.hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(
        hash_byte: u8,
        parent_byte: u8,
        height: u64,
        timestamp: u64,
        subsidy: u128,
    ) -> IndexedBlock {
        IndexedBlock {
            hash: [hash_byte; 32],
            parent_hash: if height == 0 {
                [0; 32]
            } else {
                [parent_byte; 32]
            },
            height,
            timestamp,
            target: [0x7f; 32],
            cumulative_subsidy_issued: subsidy,
        }
    }

    fn forked_index() -> BranchBlockIndex {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0, 1_000, 0)).unwrap();
        index
            .insert_validated_child(block(2, 1, 1, 1_060, 5))
            .unwrap();
        index
            .insert_validated_child(block(3, 2, 2, 1_120, 10))
            .unwrap();
        index
            .insert_validated_child(block(4, 2, 2, 1_125, 10))
            .unwrap();
        index
            .insert_validated_child(block(5, 3, 3, 1_180, 15))
            .unwrap();
        index
            .insert_validated_child(block(6, 4, 3, 1_185, 15))
            .unwrap();
        index
    }

    #[test]
    fn block_locator_walks_exact_fork_ancestry_and_includes_genesis() {
        let index = forked_index();
        assert_eq!(
            index.block_locator(&[5; 32]).unwrap(),
            vec![[5; 32], [3; 32], [2; 32], [1; 32]]
        );
        assert_eq!(
            index.block_locator(&[6; 32]).unwrap(),
            vec![[6; 32], [4; 32], [2; 32], [1; 32]]
        );
        assert_eq!(
            index.block_locator(&[99; 32]),
            Err(BlockIndexError::UnknownParent)
        );
    }

    #[test]
    fn leaf_hashes_include_active_and_competing_branch_tips_in_hash_order() {
        let index = forked_index();
        assert_eq!(index.leaf_hashes(), vec![[5; 32], [6; 32]]);
    }

    #[test]
    fn common_block_is_highest_match_on_local_tip_branch() {
        let index = forked_index();
        assert_eq!(
            index
                .find_common_block(&[5; 32], &[[2; 32], [4; 32], [1; 32]])
                .unwrap()
                .unwrap()
                .hash,
            [2; 32]
        );
        assert_eq!(index.find_common_block(&[5; 32], &[[4; 32]]).unwrap(), None);
        assert_eq!(
            index.find_common_block(&[5; 32], &[[99; 32]]).unwrap(),
            None
        );
    }

    #[test]
    fn block_hashes_after_common_are_bounded_ordered_and_branch_specific() {
        let index = forked_index();
        assert_eq!(
            index.block_hashes_after(&[2; 32], &[5; 32], 10).unwrap(),
            vec![[3; 32], [5; 32]]
        );
        assert_eq!(
            index.block_hashes_after(&[2; 32], &[5; 32], 1).unwrap(),
            vec![[3; 32]]
        );
        assert_eq!(
            index.block_hashes_after(&[2; 32], &[6; 32], 10).unwrap(),
            vec![[4; 32], [6; 32]]
        );
        assert_eq!(
            index.block_hashes_after(&[3; 32], &[6; 32], 10),
            Err(BlockIndexError::CommonBlockNotOnBranch)
        );
        assert_eq!(
            index.block_hashes_after(&[2; 32], &[5; 32], 0).unwrap(),
            Vec::<[u8; 32]>::new()
        );
    }

    #[test]
    fn extending_a_branch_removes_only_its_parent_from_leaf_set() {
        let mut index = forked_index();
        index
            .insert_validated_child(block(7, 5, 4, 1_240, 20))
            .unwrap();
        assert_eq!(index.leaf_hashes(), vec![[6; 32], [7; 32]]);
    }

    #[test]
    fn ancestry_follows_the_requested_branch_at_shared_height() {
        let index = forked_index();
        assert_eq!(index.ancestor_at_height(&[5; 32], 2).unwrap().hash, [3; 32]);
        assert_eq!(index.ancestor_at_height(&[6; 32], 2).unwrap().hash, [4; 32]);
    }

    #[test]
    fn lookup_returns_exact_tip_and_genesis_ancestors() {
        let index = forked_index();
        assert_eq!(index.ancestor_at_height(&[5; 32], 3).unwrap().hash, [5; 32]);
        assert_eq!(index.ancestor_at_height(&[6; 32], 0).unwrap().hash, [1; 32]);
    }

    #[test]
    fn rejects_unknown_parent_and_inconsistent_height() {
        let mut index = forked_index();
        assert_eq!(
            index.insert_validated_child(block(7, 99, 4, 1_240, 20)),
            Err(BlockIndexError::UnknownParent)
        );
        assert_eq!(
            index.insert_validated_child(block(7, 5, 5, 1_240, 20)),
            Err(BlockIndexError::HeightMismatch)
        );
    }

    #[test]
    fn rejects_duplicate_and_zero_hashes() {
        let mut index = forked_index();
        assert_eq!(
            index.insert_validated_child(block(5, 3, 3, 1_180, 15)),
            Err(BlockIndexError::DuplicateBlock)
        );
        assert_eq!(
            index.insert_validated_child(block(0, 5, 4, 1_240, 20)),
            Err(BlockIndexError::ZeroBlockHash)
        );
    }

    #[test]
    fn rejects_invalid_genesis_and_second_genesis() {
        let mut index = BranchBlockIndex::new();
        assert_eq!(
            index.insert_genesis(block(1, 0, 1, 1_000, 0)),
            Err(BlockIndexError::InvalidGenesis)
        );
        index.insert_genesis(block(1, 0, 0, 1_000, 0)).unwrap();
        assert_eq!(
            index.insert_genesis(block(9, 0, 0, 1_000, 0)),
            Err(BlockIndexError::InvalidGenesis)
        );
    }

    #[test]
    fn rejects_height_above_tip_and_unknown_tip() {
        let index = forked_index();
        assert_eq!(
            index.ancestor_at_height(&[5; 32], 4),
            Err(BlockIndexError::RequestedHeightAboveTip)
        );
        assert_eq!(
            index.ancestor_at_height(&[99; 32], 0),
            Err(BlockIndexError::UnknownParent)
        );
    }

    #[test]
    fn timestamp_span_uses_the_requested_fork_ancestry() {
        let index = forked_index();
        assert_eq!(
            index.timestamp_span(&[5; 32], 2).unwrap(),
            TimestampSpan {
                start_height: 2,
                start_timestamp: 1_120,
                end_height: 3,
                end_timestamp: 1_180,
                elapsed_seconds: 60,
            }
        );
        assert_eq!(
            index.timestamp_span(&[6; 32], 2).unwrap(),
            TimestampSpan {
                start_height: 2,
                start_timestamp: 1_125,
                end_height: 3,
                end_timestamp: 1_185,
                elapsed_seconds: 60,
            }
        );
    }

    #[test]
    fn timestamp_span_rejects_start_height_above_tip() {
        let index = forked_index();
        assert_eq!(
            index.timestamp_span(&[5; 32], 4),
            Err(BlockIndexError::RequestedHeightAboveTip)
        );
    }

    #[test]
    fn timestamp_span_rejects_non_monotonic_observations() {
        let mut index = forked_index();
        index
            .insert_validated_child(block(7, 5, 4, 1_170, 20))
            .unwrap();
        assert_eq!(
            index.timestamp_span(&[7; 32], 2),
            Err(BlockIndexError::NonMonotonicTimestamps)
        );
    }

    #[test]
    fn randomx_key_ancestor_is_resolved_on_the_parent_branch() {
        let index = forked_index();
        // Candidate height 4 still uses the genesis key under the proposed
        // delayed-epoch schedule, but lookup must still be parent-branch based.
        assert_eq!(
            index
                .randomx_key_block_hash_for_candidate(&[5; 32], 4)
                .unwrap(),
            [1; 32]
        );
        assert_eq!(
            index.randomx_key_block_hash_for_candidate(&[6; 32], 5),
            Err(BlockIndexError::CandidateHeightMismatch)
        );
    }
}
