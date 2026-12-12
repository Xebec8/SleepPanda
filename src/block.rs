//! Canonical block envelope encoding for SleepPanda.
//!
//! A block is the fixed-width version-1 header followed by a little-endian
//! transaction count and length-prefixed canonical transaction byte strings.
//! This layer enforces framing and caller-supplied resource limits; consensus
//! validation and transaction parsing remain separate responsibilities.

use crate::header::{BlockHeader, HeaderDecodeError, BLOCK_HEADER_SIZE};

/// Resource limits applied while encoding or decoding a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockEncodingLimits {
    pub max_block_bytes: usize,
    pub max_transactions: usize,
    pub max_transaction_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub header: BlockHeader,
    /// Canonically serialized transaction payloads, in block order.
    pub transactions: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockEncodingError {
    InvalidLimits,
    EmptyTransactionList,
    TooManyTransactions,
    EmptyTransaction,
    TransactionTooLarge,
    BlockTooLarge,
    Truncated,
    TrailingBytes,
    LengthOverflow,
    InvalidHeader,
}

impl From<HeaderDecodeError> for BlockEncodingError {
    fn from(_: HeaderDecodeError) -> Self {
        Self::InvalidHeader
    }
}

impl Block {
    /// Encode the block using fixed-width header and u32 little-endian lengths.
    pub fn serialize(&self, limits: BlockEncodingLimits) -> Result<Vec<u8>, BlockEncodingError> {
        validate_limits(limits)?;
        if self.transactions.is_empty() {
            return Err(BlockEncodingError::EmptyTransactionList);
        }
        if self.transactions.len() > limits.max_transactions {
            return Err(BlockEncodingError::TooManyTransactions);
        }
        let count = u32::try_from(self.transactions.len())
            .map_err(|_| BlockEncodingError::LengthOverflow)?;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&self.header.serialize());
        bytes.extend_from_slice(&count.to_le_bytes());
        for transaction in &self.transactions {
            if transaction.is_empty() {
                return Err(BlockEncodingError::EmptyTransaction);
            }
            if transaction.len() > limits.max_transaction_bytes {
                return Err(BlockEncodingError::TransactionTooLarge);
            }
            let length =
                u32::try_from(transaction.len()).map_err(|_| BlockEncodingError::LengthOverflow)?;
            let new_len = bytes
                .len()
                .checked_add(4)
                .and_then(|n| n.checked_add(transaction.len()))
                .ok_or(BlockEncodingError::LengthOverflow)?;
            if new_len > limits.max_block_bytes {
                return Err(BlockEncodingError::BlockTooLarge);
            }
            bytes.extend_from_slice(&length.to_le_bytes());
            bytes.extend_from_slice(transaction);
        }
        if bytes.len() > limits.max_block_bytes {
            return Err(BlockEncodingError::BlockTooLarge);
        }
        Ok(bytes)
    }

    /// Decode exactly one block, rejecting truncated or trailing data.
    pub fn deserialize(
        bytes: &[u8],
        limits: BlockEncodingLimits,
    ) -> Result<Self, BlockEncodingError> {
        validate_limits(limits)?;
        if bytes.len() > limits.max_block_bytes {
            return Err(BlockEncodingError::BlockTooLarge);
        }
        if bytes.len() < BLOCK_HEADER_SIZE + 4 {
            return Err(BlockEncodingError::Truncated);
        }
        let header = BlockHeader::deserialize(&bytes[..BLOCK_HEADER_SIZE])?;
        let count = u32::from_le_bytes(
            bytes[BLOCK_HEADER_SIZE..BLOCK_HEADER_SIZE + 4]
                .try_into()
                .expect("fixed transaction-count slice"),
        ) as usize;
        if count == 0 {
            return Err(BlockEncodingError::EmptyTransactionList);
        }
        if count > limits.max_transactions {
            return Err(BlockEncodingError::TooManyTransactions);
        }
        let mut cursor = BLOCK_HEADER_SIZE + 4;
        // Every transaction needs at least a four-byte length and one payload
        // byte. Reject impossible counts before reserving attacker-sized memory.
        if count > (bytes.len() - cursor) / 5 {
            return Err(BlockEncodingError::Truncated);
        }
        let mut transactions = Vec::with_capacity(count);
        for _ in 0..count {
            let length_end = cursor
                .checked_add(4)
                .ok_or(BlockEncodingError::LengthOverflow)?;
            if length_end > bytes.len() {
                return Err(BlockEncodingError::Truncated);
            }
            let length = u32::from_le_bytes(
                bytes[cursor..length_end]
                    .try_into()
                    .expect("fixed transaction-length slice"),
            ) as usize;
            cursor = length_end;
            if length == 0 {
                return Err(BlockEncodingError::EmptyTransaction);
            }
            if length > limits.max_transaction_bytes {
                return Err(BlockEncodingError::TransactionTooLarge);
            }
            let end = cursor
                .checked_add(length)
                .ok_or(BlockEncodingError::LengthOverflow)?;
            if end > bytes.len() {
                return Err(BlockEncodingError::Truncated);
            }
            transactions.push(bytes[cursor..end].to_vec());
            cursor = end;
        }
        if cursor != bytes.len() {
            return Err(BlockEncodingError::TrailingBytes);
        }
        Ok(Self {
            header,
            transactions,
        })
    }
}

fn validate_limits(limits: BlockEncodingLimits) -> Result<(), BlockEncodingError> {
    if limits.max_block_bytes < BLOCK_HEADER_SIZE + 4
        || limits.max_transactions == 0
        || limits.max_transaction_bytes == 0
    {
        return Err(BlockEncodingError::InvalidLimits);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> BlockEncodingLimits {
        BlockEncodingLimits {
            max_block_bytes: 4096,
            max_transactions: 8,
            max_transaction_bytes: 1024,
        }
    }

    fn sample() -> Block {
        Block {
            header: BlockHeader {
                version: 1,
                previous_block_hash: [0x11; 32],
                transaction_merkle_root: [0x22; 32],
                timestamp: 1_700_000_000,
                target: [0x33; 32],
                nonce: 42,
            },
            transactions: vec![vec![0x01, 0x02], vec![0xaa, 0xbb, 0xcc]],
        }
    }

    #[test]
    fn block_encoding_round_trips_exactly() {
        let block = sample();
        let encoded = block.serialize(limits()).unwrap();
        assert_eq!(Block::deserialize(&encoded, limits()), Ok(block));
    }

    #[test]
    fn transaction_order_and_lengths_are_explicit() {
        let encoded = sample().serialize(limits()).unwrap();
        assert_eq!(
            &encoded[BLOCK_HEADER_SIZE..BLOCK_HEADER_SIZE + 4],
            &2u32.to_le_bytes()
        );
        assert_eq!(
            &encoded[BLOCK_HEADER_SIZE + 4..BLOCK_HEADER_SIZE + 8],
            &2u32.to_le_bytes()
        );
        assert_eq!(
            &encoded[BLOCK_HEADER_SIZE + 8..BLOCK_HEADER_SIZE + 10],
            &[1, 2]
        );
    }

    #[test]
    fn rejects_truncated_and_trailing_data() {
        let encoded = sample().serialize(limits()).unwrap();
        assert_eq!(
            Block::deserialize(&encoded[..encoded.len() - 1], limits()),
            Err(BlockEncodingError::Truncated)
        );
        let mut trailing = encoded;
        trailing.push(0);
        assert_eq!(
            Block::deserialize(&trailing, limits()),
            Err(BlockEncodingError::TrailingBytes)
        );
    }

    #[test]
    fn rejects_empty_list_and_empty_transaction() {
        let mut block = sample();
        block.transactions.clear();
        assert_eq!(
            block.serialize(limits()),
            Err(BlockEncodingError::EmptyTransactionList)
        );
        block.transactions.push(vec![]);
        assert_eq!(
            block.serialize(limits()),
            Err(BlockEncodingError::EmptyTransaction)
        );
    }

    #[test]
    fn enforces_transaction_count_and_byte_limits() {
        let block = sample();
        let mut small = limits();
        small.max_transactions = 1;
        assert_eq!(
            block.serialize(small),
            Err(BlockEncodingError::TooManyTransactions)
        );
        small = limits();
        small.max_transaction_bytes = 2;
        assert_eq!(
            block.serialize(small),
            Err(BlockEncodingError::TransactionTooLarge)
        );
        small = limits();
        small.max_block_bytes = BLOCK_HEADER_SIZE + 4;
        assert_eq!(
            block.serialize(small),
            Err(BlockEncodingError::BlockTooLarge)
        );
    }

    #[test]
    fn rejects_impossible_transaction_count_before_allocating() {
        let block = sample();
        let mut encoded = block.header.serialize().to_vec();
        encoded.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut generous = limits();
        generous.max_transactions = u32::MAX as usize;

        assert_eq!(
            Block::deserialize(&encoded, generous),
            Err(BlockEncodingError::Truncated)
        );
    }

    #[test]
    fn rejects_invalid_limits() {
        let mut invalid = limits();
        invalid.max_transactions = 0;
        assert_eq!(
            sample().serialize(invalid),
            Err(BlockEncodingError::InvalidLimits)
        );
    }
}
