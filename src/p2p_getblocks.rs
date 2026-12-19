//! Bounded wire codec for block-body request identifiers.
//!
//! This codec only serializes requested block IDs. Serving and admitting bodies
//! must enforce independent byte budgets and consensus validation.

/// Maximum number of block identifiers accepted in one request.
pub const MAX_WIRE_BLOCK_REQUESTS: usize = 1_000;
const ID_BYTES: usize = 32;
const COUNT_BYTES: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GetBlocksPayload {
    pub block_ids: Vec<[u8; 32]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GetBlocksPayloadError {
    InvalidPayload,
    TooManyBlockIds,
}

impl GetBlocksPayload {
    /// Encode a non-empty, bounded list without duplicate identifiers.
    pub fn encode(&self) -> Result<Vec<u8>, GetBlocksPayloadError> {
        if self.block_ids.is_empty()
            || self.block_ids.len() > MAX_WIRE_BLOCK_REQUESTS
            || self
                .block_ids
                .iter()
                .enumerate()
                .any(|(i, id)| self.block_ids[..i].contains(id))
        {
            return Err(GetBlocksPayloadError::InvalidPayload);
        }
        let mut out = Vec::with_capacity(COUNT_BYTES + self.block_ids.len() * ID_BYTES);
        out.extend_from_slice(&(self.block_ids.len() as u16).to_le_bytes());
        for id in &self.block_ids {
            out.extend_from_slice(id);
        }
        Ok(out)
    }

    /// Decode exactly the count-prefixed identifier vector.
    pub fn decode(bytes: &[u8]) -> Result<Self, GetBlocksPayloadError> {
        if bytes.len() < COUNT_BYTES {
            return Err(GetBlocksPayloadError::InvalidPayload);
        }
        let count = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        if count == 0 {
            return Err(GetBlocksPayloadError::InvalidPayload);
        }
        if count > MAX_WIRE_BLOCK_REQUESTS {
            return Err(GetBlocksPayloadError::TooManyBlockIds);
        }
        let expected = COUNT_BYTES
            .checked_add(
                count
                    .checked_mul(ID_BYTES)
                    .ok_or(GetBlocksPayloadError::InvalidPayload)?,
            )
            .ok_or(GetBlocksPayloadError::InvalidPayload)?;
        if bytes.len() != expected {
            return Err(GetBlocksPayloadError::InvalidPayload);
        }

        let mut block_ids = Vec::with_capacity(count);
        for chunk in bytes[COUNT_BYTES..].chunks_exact(ID_BYTES) {
            let mut id = [0u8; ID_BYTES];
            id.copy_from_slice(chunk);
            if block_ids.contains(&id) {
                return Err(GetBlocksPayloadError::InvalidPayload);
            }
            block_ids.push(id);
        }
        Ok(Self { block_ids })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_round_trip_in_order() {
        let request = GetBlocksPayload {
            block_ids: vec![[1; 32], [2; 32], [3; 32]],
        };
        assert_eq!(
            GetBlocksPayload::decode(&request.encode().unwrap()),
            Ok(request)
        );
    }

    #[test]
    fn rejects_empty_duplicate_truncated_and_trailing_payloads() {
        let empty = GetBlocksPayload { block_ids: vec![] };
        assert_eq!(empty.encode(), Err(GetBlocksPayloadError::InvalidPayload));
        let duplicate = GetBlocksPayload {
            block_ids: vec![[7; 32], [7; 32]],
        };
        assert_eq!(
            duplicate.encode(),
            Err(GetBlocksPayloadError::InvalidPayload)
        );

        let mut duplicate_wire = 2u16.to_le_bytes().to_vec();
        duplicate_wire.extend_from_slice(&[7; 32]);
        duplicate_wire.extend_from_slice(&[7; 32]);
        assert_eq!(
            GetBlocksPayload::decode(&duplicate_wire),
            Err(GetBlocksPayloadError::InvalidPayload)
        );
        assert_eq!(
            GetBlocksPayload::decode(&[1, 0, 1]),
            Err(GetBlocksPayloadError::InvalidPayload)
        );

        let mut trailing = 1u16.to_le_bytes().to_vec();
        trailing.extend_from_slice(&[8; 32]);
        trailing.push(0);
        assert_eq!(
            GetBlocksPayload::decode(&trailing),
            Err(GetBlocksPayloadError::InvalidPayload)
        );
    }

    #[test]
    fn rejects_count_above_wire_limit() {
        let bytes = (MAX_WIRE_BLOCK_REQUESTS as u16 + 1).to_le_bytes();
        assert_eq!(
            GetBlocksPayload::decode(&bytes),
            Err(GetBlocksPayloadError::TooManyBlockIds)
        );
    }
}
