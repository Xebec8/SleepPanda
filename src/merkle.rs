//! Transaction Merkle-root calculation for the approved SleepPanda v1 rules.
//!
//! Leaves are raw 32-byte TxIds in block order. Internal nodes are
//! SHA256("SleepPanda/MerkleNode/v1\\0" || left || right). An odd final
//! node is duplicated. A one-transaction block uses its TxId directly.

use sha2::{Digest, Sha256};

/// Domain separator for v1 internal Merkle nodes, including the terminating NUL.
pub const MERKLE_NODE_DOMAIN: &[u8] = b"SleepPanda/MerkleNode/v1\\0";

/// Errors returned while calculating a transaction Merkle root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MerkleError {
    /// A valid block must contain at least one transaction.
    EmptyTransactionList,
}

fn parent_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(MERKLE_NODE_DOMAIN);
    hasher.update(left);
    hasher.update(right);
    hasher.finalize().into()
}

/// Calculate the v1 Merkle root from transaction IDs in block order.
///
/// Transaction IDs are already-hashed 32-byte leaves and are not hashed again.
/// The function rejects an empty list; a one-element list returns that leaf
/// unchanged.
pub fn transaction_merkle_root(txids: &[[u8; 32]]) -> Result<[u8; 32], MerkleError> {
    if txids.is_empty() {
        return Err(MerkleError::EmptyTransactionList);
    }

    let mut level = txids.to_vec();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            let left = &pair[0];
            let right = pair.get(1).unwrap_or(left);
            next.push(parent_hash(left, right));
        }
        level = next;
    }

    Ok(level[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(value: u8) -> [u8; 32] {
        let mut bytes = [0u8; 32];
        bytes[31] = value;
        bytes
    }

    #[test]
    fn rejects_empty_transaction_list() {
        assert_eq!(
            transaction_merkle_root(&[]),
            Err(MerkleError::EmptyTransactionList)
        );
    }

    #[test]
    fn one_transaction_uses_raw_txid_as_root() {
        assert_eq!(transaction_merkle_root(&[leaf(1)]), Ok(leaf(1)));
    }

    #[test]
    fn two_transaction_known_answer_vector() {
        assert_eq!(
            transaction_merkle_root(&[leaf(1), leaf(2)]),
            Ok([
                0x84, 0x0f, 0xee, 0x91, 0x99, 0xd1, 0x1e, 0x6c, 0xe0, 0x8a, 0x3c, 0xf8, 0x49,
                0x93, 0xaf, 0x06, 0x53, 0x09, 0xb4, 0xe4, 0x66, 0xea, 0x27, 0x8d, 0x1d, 0x7e,
                0x60, 0x82, 0x83, 0xf0, 0x60, 0x3c,
            ])
        );
    }

    #[test]
    fn three_transaction_known_answer_vector_duplicates_odd_leaf() {
        assert_eq!(
            transaction_merkle_root(&[leaf(1), leaf(2), leaf(3)]),
            Ok([
                0xd9, 0x32, 0x69, 0x16, 0x00, 0x6b, 0x02, 0x2e, 0x5d, 0xc6, 0x5e, 0x4b, 0x4b,
                0x71, 0x0a, 0xab, 0x4f, 0x21, 0xfd, 0x9e, 0x7a, 0xfb, 0xe6, 0x38, 0xb6, 0x14,
                0x83, 0x78, 0xb8, 0xe7, 0xb1, 0xc0,
            ])
        );
    }

    #[test]
    fn order_of_transaction_ids_changes_root() {
        assert_ne!(
            transaction_merkle_root(&[leaf(1), leaf(2)]),
            transaction_merkle_root(&[leaf(2), leaf(1)])
        );
    }
}
