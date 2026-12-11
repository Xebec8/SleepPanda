//! Branch-aware enforcement primitive for the v1 coinbase maturity rule.
//!
//! The caller must obtain each spent output's creation block identifier from
//! trusted UTXO metadata. This helper verifies that origin against the exact
//! candidate-parent branch and applies the 100-block rule. It does not infer
//! coinbase status from transaction bytes or peer data.

use crate::block_index::{BlockIndexError, BranchBlockIndex};

pub const COINBASE_MATURITY: u64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoinbaseMaturityError {
    UnknownCandidateParent,
    OriginMetadataUnknown,
    UnknownOriginBlock,
    OriginNotOnCandidateBranch,
    CandidateHeightMismatch,
    HeightOverflow,
    Immature {
        creation_height: u64,
        candidate_height: u64,
        spendable_height: u64,
    },
    BlockIndex(BlockIndexError),
}

impl From<BlockIndexError> for CoinbaseMaturityError {
    fn from(error: BlockIndexError) -> Self {
        match error {
            BlockIndexError::UnknownParent => Self::UnknownOriginBlock,
            other => Self::BlockIndex(other),
        }
    }
}

/// Validate a known coinbase origin for a candidate extending parent_hash.
///
/// candidate_height must be exactly one greater than the indexed parent.
/// The origin must be an ancestor of that parent on its exact branch. A
/// creation block on a competing fork is rejected even if it has the same
/// height. The output is spendable at creation_height + COINBASE_MATURITY.
pub fn validate_coinbase_maturity(
    index: &BranchBlockIndex,
    origin_block_hash: &[u8; 32],
    parent_hash: &[u8; 32],
    candidate_height: u64,
) -> Result<(), CoinbaseMaturityError> {
    let parent = index
        .get(parent_hash)
        .ok_or(CoinbaseMaturityError::UnknownCandidateParent)?;
    let expected_height = parent
        .height
        .checked_add(1)
        .ok_or(CoinbaseMaturityError::HeightOverflow)?;
    if candidate_height != expected_height {
        return Err(CoinbaseMaturityError::CandidateHeightMismatch);
    }

    let origin = index
        .get(origin_block_hash)
        .ok_or(CoinbaseMaturityError::UnknownOriginBlock)?;
    if origin.height > parent.height {
        return Err(CoinbaseMaturityError::OriginNotOnCandidateBranch);
    }
    let branch_ancestor = index
        .ancestor_at_height(parent_hash, origin.height)
        .map_err(CoinbaseMaturityError::from)?;
    if branch_ancestor.hash != *origin_block_hash {
        return Err(CoinbaseMaturityError::OriginNotOnCandidateBranch);
    }

    let spendable_height = origin
        .height
        .checked_add(COINBASE_MATURITY)
        .ok_or(CoinbaseMaturityError::HeightOverflow)?;
    if candidate_height < spendable_height {
        return Err(CoinbaseMaturityError::Immature {
            creation_height: origin.height,
            candidate_height,
            spendable_height,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_index::IndexedBlock;

    fn block(hash: u8, parent: u8, height: u64) -> IndexedBlock {
        IndexedBlock {
            hash: [hash; 32],
            parent_hash: if height == 0 { [0; 32] } else { [parent; 32] },
            height,
            timestamp: height * 60,
            target: [0x7f; 32],
            cumulative_subsidy_issued: 0,
        }
    }

    fn linear_index() -> BranchBlockIndex {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0)).unwrap();
        for height in 1..=105 {
            index
                .insert_validated_child(block((height + 1) as u8, height as u8, height))
                .unwrap();
        }
        index
    }

    #[test]
    fn coinbase_becomes_spendable_at_exact_maturity_height() {
        let index = linear_index();
        assert_eq!(
            validate_coinbase_maturity(&index, &[2; 32], &[101; 32], 101),
            Ok(())
        );
        assert_eq!(
            validate_coinbase_maturity(&index, &[2; 32], &[102; 32], 102),
            Ok(())
        );
    }

    #[test]
    fn rejects_spend_one_block_before_maturity() {
        let index = linear_index();
        assert_eq!(
            validate_coinbase_maturity(&index, &[2; 32], &[100; 32], 100),
            Err(CoinbaseMaturityError::Immature {
                creation_height: 1,
                candidate_height: 100,
                spendable_height: 101,
            })
        );
    }

    #[test]
    fn rejects_origin_from_competing_fork() {
        let mut index = BranchBlockIndex::new();
        index.insert_genesis(block(1, 0, 0)).unwrap();
        index.insert_validated_child(block(2, 1, 1)).unwrap();
        index.insert_validated_child(block(3, 1, 1)).unwrap();
        index.insert_validated_child(block(4, 2, 2)).unwrap();
        assert_eq!(
            validate_coinbase_maturity(&index, &[3; 32], &[4; 32], 3),
            Err(CoinbaseMaturityError::OriginNotOnCandidateBranch)
        );
    }

    #[test]
    fn rejects_candidate_height_not_matching_parent() {
        let index = linear_index();
        assert_eq!(
            validate_coinbase_maturity(&index, &[2; 32], &[100; 32], 102),
            Err(CoinbaseMaturityError::CandidateHeightMismatch)
        );
    }

    #[test]
    fn rejects_unknown_origin_and_parent() {
        let index = linear_index();
        assert_eq!(
            validate_coinbase_maturity(&index, &[250; 32], &[101; 32], 101),
            Err(CoinbaseMaturityError::UnknownOriginBlock)
        );
        assert_eq!(
            validate_coinbase_maturity(&index, &[2; 32], &[250; 32], 102),
            Err(CoinbaseMaturityError::UnknownCandidateParent)
        );
    }
}
