//! Bounded block-body response payload codec for peer-to-peer block sync.
//!
//! Each entry carries the requested block identifier and canonical serialized
//! block bytes. This codec enforces framing/resource bounds only; block
//! identifier derivation and consensus validation are higher-layer duties.

pub const MAX_BLOCKS_PER_RESPONSE: usize = 128;
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const ENTRY_PREFIX_BYTES: usize = 32 + 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlocksPayload {
    pub blocks: Vec<([u8; 32], Vec<u8>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlocksPayloadError {
    InvalidPayload,
    TooManyBlocks,
    PayloadTooLarge,
    EmptyBlock,
    LengthOverflow,
}

impl BlocksPayload {
    /// Encode count (u16 LE), then identifier (32 bytes), body length (u32 LE),
    /// and serialized body for each entry. Aggregate wire bytes are capped.
    pub fn encode(&self, max_response_bytes: usize) -> Result<Vec<u8>, BlocksPayloadError> {
        if self.blocks.is_empty() {
            return Err(BlocksPayloadError::InvalidPayload);
        }
        if self.blocks.len() > MAX_BLOCKS_PER_RESPONSE || self.blocks.len() > u16::MAX as usize {
            return Err(BlocksPayloadError::TooManyBlocks);
        }
        let mut out = Vec::new();
        out.extend_from_slice(&(self.blocks.len() as u16).to_le_bytes());
        for (id, body) in &self.blocks {
            if body.is_empty() {
                return Err(BlocksPayloadError::EmptyBlock);
            }
            let len = u32::try_from(body.len()).map_err(|_| BlocksPayloadError::LengthOverflow)?;
            let next = out
                .len()
                .checked_add(ENTRY_PREFIX_BYTES)
                .and_then(|n| n.checked_add(body.len()))
                .ok_or(BlocksPayloadError::LengthOverflow)?;
            if next > max_response_bytes {
                return Err(BlocksPayloadError::PayloadTooLarge);
            }
            out.extend_from_slice(id);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(body);
        }
        if out.len() > max_response_bytes {
            return Err(BlocksPayloadError::PayloadTooLarge);
        }
        Ok(out)
    }

    /// Decode exactly one response and reject trailing bytes or oversized bodies.
    pub fn decode(
        bytes: &[u8],
        max_response_bytes: usize,
        max_block_bytes: usize,
    ) -> Result<Self, BlocksPayloadError> {
        if bytes.len() > max_response_bytes {
            return Err(BlocksPayloadError::PayloadTooLarge);
        }
        if bytes.len() < 2 {
            return Err(BlocksPayloadError::InvalidPayload);
        }
        let count = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        if count == 0 {
            return Err(BlocksPayloadError::InvalidPayload);
        }
        if count > MAX_BLOCKS_PER_RESPONSE {
            return Err(BlocksPayloadError::TooManyBlocks);
        }
        if count > (bytes.len() - 2) / ENTRY_PREFIX_BYTES {
            return Err(BlocksPayloadError::InvalidPayload);
        }
        let mut cursor = 2usize;
        let mut blocks = Vec::with_capacity(count);
        for _ in 0..count {
            let id_end = cursor
                .checked_add(32)
                .ok_or(BlocksPayloadError::LengthOverflow)?;
            let len_end = id_end
                .checked_add(4)
                .ok_or(BlocksPayloadError::LengthOverflow)?;
            if len_end > bytes.len() {
                return Err(BlocksPayloadError::InvalidPayload);
            }
            let mut id = [0u8; 32];
            id.copy_from_slice(&bytes[cursor..id_end]);
            let body_len = u32::from_le_bytes(
                bytes[id_end..len_end]
                    .try_into()
                    .expect("fixed block-length slice"),
            ) as usize;
            if body_len == 0 {
                return Err(BlocksPayloadError::EmptyBlock);
            }
            if body_len > max_block_bytes {
                return Err(BlocksPayloadError::PayloadTooLarge);
            }
            cursor = len_end;
            let end = cursor
                .checked_add(body_len)
                .ok_or(BlocksPayloadError::LengthOverflow)?;
            if end > bytes.len() {
                return Err(BlocksPayloadError::InvalidPayload);
            }
            blocks.push((id, bytes[cursor..end].to_vec()));
            cursor = end;
        }
        if cursor != bytes.len() {
            return Err(BlocksPayloadError::InvalidPayload);
        }
        Ok(Self { blocks })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_round_trips_with_ids_and_body_order_preserved() {
        let payload = BlocksPayload {
            blocks: vec![([1; 32], vec![4, 5]), ([2; 32], vec![6])],
        };
        let bytes = payload.encode(128).unwrap();
        assert_eq!(BlocksPayload::decode(&bytes, 128, 16), Ok(payload));
    }

    #[test]
    fn rejects_empty_oversized_and_trailing_payloads() {
        assert_eq!(
            BlocksPayload { blocks: vec![] }.encode(128),
            Err(BlocksPayloadError::InvalidPayload)
        );
        let payload = BlocksPayload {
            blocks: vec![([1; 32], vec![1, 2, 3])],
        };
        assert_eq!(payload.encode(36), Err(BlocksPayloadError::PayloadTooLarge));
        let mut bytes = payload.encode(128).unwrap();
        bytes.push(0);
        assert_eq!(
            BlocksPayload::decode(&bytes, 128, 16),
            Err(BlocksPayloadError::InvalidPayload)
        );
        let bytes = payload.encode(128).unwrap();
        assert_eq!(
            BlocksPayload::decode(&bytes, 128, 2),
            Err(BlocksPayloadError::PayloadTooLarge)
        );
    }

    #[test]
    fn rejects_truncated_body_and_excessive_count() {
        let payload = BlocksPayload {
            blocks: vec![([1; 32], vec![7, 8])],
        };
        let mut bytes = payload.encode(128).unwrap();
        bytes.pop();
        assert_eq!(
            BlocksPayload::decode(&bytes, 128, 16),
            Err(BlocksPayloadError::InvalidPayload)
        );
        assert_eq!(
            BlocksPayload::decode(&129u16.to_le_bytes(), 128, 16),
            Err(BlocksPayloadError::TooManyBlocks)
        );
    }
}
