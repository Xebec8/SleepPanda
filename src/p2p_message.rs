use std::collections::BTreeSet;

//! Versioned peer-to-peer message envelopes.
//!
//! This layer identifies messages and bounds their opaque payloads. Individual
//! payload codecs and all consensus validation belong to higher layers.

/// Current wire protocol version.
pub const PEER_PROTOCOL_VERSION: u16 = 1;
/// Fixed envelope header: little-endian version followed by one message ID.
pub const MESSAGE_HEADER_BYTES: usize = 3;
pub const MAX_WIRE_LOCATOR_ENTRIES: usize = 101;
pub const MAX_WIRE_HEADERS: usize = 2_000;
pub const MAX_WIRE_TRANSACTION_INVENTORY_ENTRIES: usize = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PeerMessageKind {
    Version = 1,
    Verack = 2,
    GetHeaders = 3,
    Headers = 4,
    GetBlocks = 5,
    Blocks = 6,
    Ping = 7,
    Pong = 8,
    Transaction = 9,
    Inventory = 10,
    GetData = 11,
}

impl TryFrom<u8> for PeerMessageKind {
    type Error = PeerMessageError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Version),
            2 => Ok(Self::Verack),
            3 => Ok(Self::GetHeaders),
            4 => Ok(Self::Headers),
            5 => Ok(Self::GetBlocks),
            6 => Ok(Self::Blocks),
            7 => Ok(Self::Ping),
            8 => Ok(Self::Pong),
            9 => Ok(Self::Transaction),
            10 => Ok(Self::Inventory),
            11 => Ok(Self::GetData),
            _ => Err(PeerMessageError::UnknownMessageKind),
        }
    }
}

/// An envelope with an opaque, message-specific payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerMessage {
    pub kind: PeerMessageKind,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerMessageError {
    InvalidHeader,
    UnsupportedVersion,
    UnknownMessageKind,
    PayloadTooLarge,
    ZeroPayloadLimit,
    InvalidSyncPayload,
    SyncPayloadTooLarge,
    InvalidBlockRequestPayload,
    TooManyBlockRequestIds,
    InvalidBlocksPayload,
    BlocksPayloadTooLarge,
    InvalidTransactionPayload,
    TransactionPayloadTooLarge,
    InvalidTransactionInventory,
    TransactionInventoryTooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerMessageLimits {
    pub protocol_version: u16,
    pub max_payload_bytes: usize,
}

impl Default for PeerMessageLimits {
    fn default() -> Self {
        Self {
            protocol_version: PEER_PROTOCOL_VERSION,
            max_payload_bytes: crate::p2p_transport::DEFAULT_MAX_FRAME_BYTES - MESSAGE_HEADER_BYTES,
        }
    }
}

impl PeerMessageLimits {
    pub fn new(protocol_version: u16, max_payload_bytes: usize) -> Result<Self, PeerMessageError> {
        if max_payload_bytes == 0 {
            return Err(PeerMessageError::ZeroPayloadLimit);
        }
        Ok(Self {
            protocol_version,
            max_payload_bytes,
        })
    }

    /// Encode a message envelope. Framing is added by p2p_transport.
    pub fn encode(&self, message: &PeerMessage) -> Result<Vec<u8>, PeerMessageError> {
        if self.max_payload_bytes == 0 {
            return Err(PeerMessageError::ZeroPayloadLimit);
        }
        if message.payload.len() > self.max_payload_bytes {
            return Err(PeerMessageError::PayloadTooLarge);
        }

        let mut bytes = Vec::with_capacity(MESSAGE_HEADER_BYTES + message.payload.len());
        bytes.extend_from_slice(&self.protocol_version.to_le_bytes());
        bytes.push(message.kind as u8);
        bytes.extend_from_slice(&message.payload);
        Ok(bytes)
    }

    /// Decode exactly one envelope payload (the outer frame is already removed).
    pub fn decode(&self, bytes: &[u8]) -> Result<PeerMessage, PeerMessageError> {
        if self.max_payload_bytes == 0 {
            return Err(PeerMessageError::ZeroPayloadLimit);
        }
        if bytes.len() < MESSAGE_HEADER_BYTES {
            return Err(PeerMessageError::InvalidHeader);
        }

        let version = u16::from_le_bytes([bytes[0], bytes[1]]);
        if version != self.protocol_version {
            return Err(PeerMessageError::UnsupportedVersion);
        }

        let payload = &bytes[MESSAGE_HEADER_BYTES..];
        if payload.len() > self.max_payload_bytes {
            return Err(PeerMessageError::PayloadTooLarge);
        }

        Ok(PeerMessage {
            kind: PeerMessageKind::try_from(bytes[2])?,
            payload: payload.to_vec(),
        })
    }
}

/// Bounded wire request for a contiguous header batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GetHeadersPayload {
    pub locator: Vec<[u8; 32]>,
    pub max_headers: u16,
}

/// Canonically encoded block-header response; consensus checks are higher-layer work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadersPayload {
    pub headers: Vec<crate::header::BlockHeader>,
}

/// Bounded list of transaction identifiers used by inventory announcements
/// and GetData requests. The two message kinds share this canonical codec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransactionInventoryPayload {
    pub transaction_ids: Vec<[u8; 32]>,
}

impl TransactionInventoryPayload {
    pub fn encode(&self) -> Result<Vec<u8>, PeerMessageError> {
        if self.transaction_ids.is_empty()
            || self.transaction_ids.len() > MAX_WIRE_TRANSACTION_INVENTORY_ENTRIES
        {
            return Err(PeerMessageError::InvalidTransactionInventory);
        }
        let unique: BTreeSet<[u8; 32]> = self.transaction_ids.iter().copied().collect();
        if unique.len() != self.transaction_ids.len() {
            return Err(PeerMessageError::InvalidTransactionInventory);
        }
        let mut out = Vec::with_capacity(4 + self.transaction_ids.len() * 32);
        out.extend_from_slice(&(self.transaction_ids.len() as u32).to_le_bytes());
        for id in &self.transaction_ids {
            out.extend_from_slice(id);
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, PeerMessageError> {
        if bytes.len() < 4 {
            return Err(PeerMessageError::InvalidTransactionInventory);
        }
        let count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        if count > MAX_WIRE_TRANSACTION_INVENTORY_ENTRIES {
            return Err(PeerMessageError::TransactionInventoryTooLarge);
        }
        if count == 0 || bytes.len() != 4 + count * 32 {
            return Err(PeerMessageError::InvalidTransactionInventory);
        }
        let mut transaction_ids = Vec::with_capacity(count);
        for chunk in bytes[4..].chunks_exact(32) {
            let mut id = [0u8; 32];
            id.copy_from_slice(chunk);
            transaction_ids.push(id);
        }
        let unique: BTreeSet<[u8; 32]> = transaction_ids.iter().copied().collect();
        if unique.len() != transaction_ids.len() {
            return Err(PeerMessageError::InvalidTransactionInventory);
        }
        Ok(Self { transaction_ids })
    }
}

impl GetHeadersPayload {
    pub fn encode(&self) -> Result<Vec<u8>, PeerMessageError> {
        if self.locator.is_empty()
            || self.locator.len() > MAX_WIRE_LOCATOR_ENTRIES
            || self.max_headers == 0
            || self.max_headers as usize > MAX_WIRE_HEADERS
            || self
                .locator
                .iter()
                .enumerate()
                .any(|(position, hash)| self.locator[..position].contains(hash))
        {
            return Err(PeerMessageError::InvalidSyncPayload);
        }
        let mut out = Vec::with_capacity(4 + self.locator.len() * 32);
        out.extend_from_slice(&(self.locator.len() as u16).to_le_bytes());
        for hash in &self.locator {
            out.extend_from_slice(hash);
        }
        out.extend_from_slice(&self.max_headers.to_le_bytes());
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, PeerMessageError> {
        if bytes.len() < 4 {
            return Err(PeerMessageError::InvalidSyncPayload);
        }
        let count = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        if count == 0 || count > MAX_WIRE_LOCATOR_ENTRIES || bytes.len() != 4 + count * 32 {
            return Err(PeerMessageError::InvalidSyncPayload);
        }
        let mut locator = Vec::with_capacity(count);
        for chunk in bytes[2..2 + count * 32].chunks_exact(32) {
            let mut hash = [0u8; 32];
            hash.copy_from_slice(chunk);
            locator.push(hash);
        }
        if locator
            .iter()
            .enumerate()
            .any(|(position, hash)| locator[..position].contains(hash))
        {
            return Err(PeerMessageError::InvalidSyncPayload);
        }
        let offset = 2 + count * 32;
        let max_headers = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
        if max_headers == 0 || max_headers as usize > MAX_WIRE_HEADERS {
            return Err(PeerMessageError::InvalidSyncPayload);
        }
        Ok(Self {
            locator,
            max_headers,
        })
    }
}

impl PeerMessage {
    /// Advertise transaction identifiers without sending transaction bodies.
    pub fn inventory(payload: &TransactionInventoryPayload) -> Result<Self, PeerMessageError> {
        Ok(Self {
            kind: PeerMessageKind::Inventory,
            payload: payload.encode()?,
        })
    }

    /// Request transaction bodies for previously advertised identifiers.
    pub fn get_data(payload: &TransactionInventoryPayload) -> Result<Self, PeerMessageError> {
        Ok(Self {
            kind: PeerMessageKind::GetData,
            payload: payload.encode()?,
        })
    }

    pub fn decode_inventory(&self) -> Result<TransactionInventoryPayload, PeerMessageError> {
        if self.kind != PeerMessageKind::Inventory {
            return Err(PeerMessageError::InvalidTransactionInventory);
        }
        TransactionInventoryPayload::decode(&self.payload)
    }

    pub fn decode_get_data(&self) -> Result<TransactionInventoryPayload, PeerMessageError> {
        if self.kind != PeerMessageKind::GetData {
            return Err(PeerMessageError::InvalidTransactionInventory);
        }
        TransactionInventoryPayload::decode(&self.payload)
    }

    /// Construct a transaction announcement carrying one canonical full
    /// transaction encoding. The caller supplies the protocol byte budget.
    pub fn transaction(
        transaction: &crate::transaction::Transaction,
        max_transaction_bytes: usize,
    ) -> Result<Self, PeerMessageError> {
        let payload = transaction
            .serialize_with_max_bytes(max_transaction_bytes)
            .map_err(|error| match error {
                crate::transaction::TransactionError::EncodedTransactionTooLarge => {
                    PeerMessageError::TransactionPayloadTooLarge
                }
                _ => PeerMessageError::InvalidTransactionPayload,
            })?;
        Ok(Self {
            kind: PeerMessageKind::Transaction,
            payload,
        })
    }

    /// Decode a transaction announcement with the caller's canonical limits.
    /// Contextual validity remains the mempool's responsibility.
    pub fn decode_transaction(
        &self,
        limits: crate::transaction_hash::TransactionEncodingLimits,
    ) -> Result<crate::transaction::Transaction, PeerMessageError> {
        if self.kind != PeerMessageKind::Transaction {
            return Err(PeerMessageError::InvalidTransactionPayload);
        }
        crate::transaction::Transaction::deserialize(&self.payload, limits).map_err(|error| {
            match error {
                crate::transaction::TransactionError::EncodedTransactionTooLarge => {
                    PeerMessageError::TransactionPayloadTooLarge
                }
                _ => PeerMessageError::InvalidTransactionPayload,
            }
        })
    }
}

impl PeerMessage {
    /// Construct a GetBlocks envelope from the typed, bounded request codec.
    pub fn get_blocks(
        request: &crate::p2p_getblocks::GetBlocksPayload,
    ) -> Result<Self, PeerMessageError> {
        let payload = request.encode().map_err(|error| match error {
            crate::p2p_getblocks::GetBlocksPayloadError::InvalidPayload => {
                PeerMessageError::InvalidBlockRequestPayload
            }
            crate::p2p_getblocks::GetBlocksPayloadError::TooManyBlockIds => {
                PeerMessageError::TooManyBlockRequestIds
            }
        })?;
        Ok(Self {
            kind: PeerMessageKind::GetBlocks,
            payload,
        })
    }

    /// Decode a GetBlocks envelope into a typed request, rejecting other kinds.
    pub fn decode_get_blocks(
        &self,
    ) -> Result<crate::p2p_getblocks::GetBlocksPayload, PeerMessageError> {
        if self.kind != PeerMessageKind::GetBlocks {
            return Err(PeerMessageError::InvalidBlockRequestPayload);
        }
        crate::p2p_getblocks::GetBlocksPayload::decode(&self.payload).map_err(|error| match error {
            crate::p2p_getblocks::GetBlocksPayloadError::InvalidPayload => {
                PeerMessageError::InvalidBlockRequestPayload
            }
            crate::p2p_getblocks::GetBlocksPayloadError::TooManyBlockIds => {
                PeerMessageError::TooManyBlockRequestIds
            }
        })
    }
}

impl PeerMessage {
    /// Construct a Blocks envelope from a bounded typed body response.
    pub fn blocks(
        response: &crate::p2p_blocks::BlocksPayload,
        max_response_bytes: usize,
    ) -> Result<Self, PeerMessageError> {
        let payload = response
            .encode(max_response_bytes)
            .map_err(|error| match error {
                crate::p2p_blocks::BlocksPayloadError::TooManyBlocks => {
                    PeerMessageError::BlocksPayloadTooLarge
                }
                crate::p2p_blocks::BlocksPayloadError::PayloadTooLarge => {
                    PeerMessageError::BlocksPayloadTooLarge
                }
                _ => PeerMessageError::InvalidBlocksPayload,
            })?;
        Ok(Self {
            kind: PeerMessageKind::Blocks,
            payload,
        })
    }

    /// Decode a Blocks envelope into typed block IDs and serialized bodies.
    pub fn decode_blocks(
        &self,
        max_response_bytes: usize,
        max_block_bytes: usize,
    ) -> Result<crate::p2p_blocks::BlocksPayload, PeerMessageError> {
        if self.kind != PeerMessageKind::Blocks {
            return Err(PeerMessageError::InvalidBlocksPayload);
        }
        crate::p2p_blocks::BlocksPayload::decode(&self.payload, max_response_bytes, max_block_bytes)
            .map_err(|error| match error {
                crate::p2p_blocks::BlocksPayloadError::TooManyBlocks
                | crate::p2p_blocks::BlocksPayloadError::PayloadTooLarge => {
                    PeerMessageError::BlocksPayloadTooLarge
                }
                _ => PeerMessageError::InvalidBlocksPayload,
            })
    }
}

impl HeadersPayload {
    /// Validate a decoded response against the request anchor and sync batch
    /// rules, returning the next locator on success.
    ///
    /// The identifier callback must compute the protocol's canonical block
    /// identifier. This checks structural linkage only; proof of work,
    /// difficulty, timestamps, and all other consensus rules remain separate.
    pub fn validate_against<F>(
        &self,
        locator_tip: &[u8; 32],
        limits: &crate::block_sync::HeaderSyncLimits,
        header_id: F,
    ) -> Result<[u8; 32], crate::block_sync::HeaderBatchError>
    where
        F: Fn(&crate::header::BlockHeader) -> [u8; 32],
    {
        limits.next_locator(locator_tip, &self.headers, header_id)
    }

    pub fn encode(&self) -> Result<Vec<u8>, PeerMessageError> {
        if self.headers.len() > MAX_WIRE_HEADERS {
            return Err(PeerMessageError::SyncPayloadTooLarge);
        }
        let mut out = Vec::with_capacity(2 + self.headers.len() * crate::header::BLOCK_HEADER_SIZE);
        out.extend_from_slice(&(self.headers.len() as u16).to_le_bytes());
        for header in &self.headers {
            out.extend_from_slice(&header.serialize());
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, PeerMessageError> {
        if bytes.len() < 2 {
            return Err(PeerMessageError::InvalidSyncPayload);
        }
        let count = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        if count > MAX_WIRE_HEADERS {
            return Err(PeerMessageError::SyncPayloadTooLarge);
        }
        let expected = 2usize
            .checked_add(
                count
                    .checked_mul(crate::header::BLOCK_HEADER_SIZE)
                    .ok_or(PeerMessageError::InvalidSyncPayload)?,
            )
            .ok_or(PeerMessageError::InvalidSyncPayload)?;
        if bytes.len() != expected {
            return Err(PeerMessageError::InvalidSyncPayload);
        }
        let mut headers = Vec::with_capacity(count);
        for chunk in bytes[2..].chunks_exact(crate::header::BLOCK_HEADER_SIZE) {
            headers.push(
                crate::header::BlockHeader::deserialize(chunk)
                    .map_err(|_| PeerMessageError::InvalidSyncPayload)?,
            );
        }
        Ok(Self { headers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_envelope_round_trips_each_field() {
        let limits = PeerMessageLimits::new(1, 32).unwrap();
        let message = PeerMessage {
            kind: PeerMessageKind::GetHeaders,
            payload: vec![1, 2, 3, 4],
        };
        let encoded = limits.encode(&message).unwrap();
        assert_eq!(&encoded[..3], &[1, 0, PeerMessageKind::GetHeaders as u8]);
        assert_eq!(limits.decode(&encoded), Ok(message));
    }

    #[test]
    fn rejects_short_headers_and_unknown_message_ids() {
        let limits = PeerMessageLimits::default();
        assert_eq!(limits.decode(&[1, 0]), Err(PeerMessageError::InvalidHeader));
        assert_eq!(
            limits.decode(&[1, 0, 255]),
            Err(PeerMessageError::UnknownMessageKind)
        );
    }

    #[test]
    fn rejects_unsupported_versions_and_oversized_payloads() {
        let limits = PeerMessageLimits::new(1, 2).unwrap();
        assert_eq!(
            limits.decode(&[2, 0, PeerMessageKind::Ping as u8]),
            Err(PeerMessageError::UnsupportedVersion)
        );
        let message = PeerMessage {
            kind: PeerMessageKind::Ping,
            payload: vec![1, 2, 3],
        };
        assert_eq!(
            limits.encode(&message),
            Err(PeerMessageError::PayloadTooLarge)
        );
        assert_eq!(
            limits.decode(&[1, 0, PeerMessageKind::Ping as u8, 1, 2, 3]),
            Err(PeerMessageError::PayloadTooLarge)
        );
    }

    #[test]
    fn getheaders_payload_round_trips_and_rejects_invalid_locator() {
        let payload = GetHeadersPayload {
            locator: vec![[1; 32], [2; 32]],
            max_headers: 128,
        };
        assert_eq!(
            GetHeadersPayload::decode(&payload.encode().unwrap()),
            Ok(payload)
        );
        assert_eq!(
            GetHeadersPayload::decode(&[0, 0, 1, 0]),
            Err(PeerMessageError::InvalidSyncPayload)
        );
    }

    #[test]
    fn getheaders_rejects_duplicate_locator_hashes_on_encode_and_decode() {
        let payload = GetHeadersPayload {
            locator: vec![[4; 32], [4; 32]],
            max_headers: 8,
        };
        assert_eq!(payload.encode(), Err(PeerMessageError::InvalidSyncPayload));
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&[4; 32]);
        bytes.extend_from_slice(&[4; 32]);
        bytes.extend_from_slice(&8u16.to_le_bytes());
        assert_eq!(
            GetHeadersPayload::decode(&bytes),
            Err(PeerMessageError::InvalidSyncPayload)
        );
    }

    #[test]
    fn headers_payload_round_trips_canonical_headers() {
        let header = crate::header::BlockHeader {
            version: 1,
            previous_block_hash: [2; 32],
            transaction_merkle_root: [3; 32],
            timestamp: 4,
            target: [5; 32],
            nonce: 6,
        };
        let payload = HeadersPayload {
            headers: vec![header],
        };
        assert_eq!(
            HeadersPayload::decode(&payload.encode().unwrap()),
            Ok(payload)
        );
        assert_eq!(
            HeadersPayload::decode(&[1, 0]),
            Err(PeerMessageError::InvalidSyncPayload)
        );
    }

    #[test]
    fn decoded_headers_validate_contiguous_linkage_before_advancing_locator() {
        let anchor = [1; 32];
        let first = crate::header::BlockHeader {
            version: 1,
            previous_block_hash: anchor,
            transaction_merkle_root: [7; 32],
            timestamp: 4,
            target: [5; 32],
            nonce: 6,
        };
        let first_id = [7; 32];
        let second = crate::header::BlockHeader {
            version: 1,
            previous_block_hash: first_id,
            transaction_merkle_root: [11; 32],
            timestamp: 9,
            target: [5; 32],
            nonce: 10,
        };
        let payload = HeadersPayload {
            headers: vec![first, second],
        };
        let next = payload
            .validate_against(
                &anchor,
                &crate::block_sync::HeaderSyncLimits::new(2).unwrap(),
                |header| header.transaction_merkle_root,
            )
            .unwrap();
        assert_eq!(next, [11; 32]);

        let mut malformed = payload.clone();
        malformed.headers[1].previous_block_hash = [99; 32];
        assert_eq!(
            malformed.validate_against(
                &anchor,
                &crate::block_sync::HeaderSyncLimits::new(2).unwrap(),
                |header| header.transaction_merkle_root,
            ),
            Err(crate::block_sync::HeaderBatchError::HeadersAreNotContiguous)
        );
    }

    #[test]
    fn blocks_message_envelope_round_trips_typed_response() {
        let response = crate::p2p_blocks::BlocksPayload {
            blocks: vec![([9; 32], vec![1, 2, 3])],
        };
        let message = PeerMessage::blocks(&response, 128).unwrap();
        assert_eq!(message.kind, PeerMessageKind::Blocks);
        assert_eq!(message.decode_blocks(128, 16), Ok(response));
        let wrong_kind = PeerMessage {
            kind: PeerMessageKind::Ping,
            payload: message.payload,
        };
        assert_eq!(
            wrong_kind.decode_blocks(128, 16),
            Err(PeerMessageError::InvalidBlocksPayload)
        );
    }

    #[test]
    fn transaction_inventory_and_getdata_round_trip_with_bounds_and_deduplication() {
        let payload = TransactionInventoryPayload {
            transaction_ids: vec![[1; 32], [2; 32]],
        };
        let inventory = PeerMessage::inventory(&payload).unwrap();
        assert_eq!(inventory.kind, PeerMessageKind::Inventory);
        assert_eq!(inventory.decode_inventory(), Ok(payload.clone()));
        let get_data = PeerMessage::get_data(&payload).unwrap();
        assert_eq!(get_data.kind, PeerMessageKind::GetData);
        assert_eq!(get_data.decode_get_data(), Ok(payload));

        let duplicate = TransactionInventoryPayload {
            transaction_ids: vec![[3; 32], [3; 32]],
        };
        assert_eq!(
            duplicate.encode(),
            Err(PeerMessageError::InvalidTransactionInventory)
        );
        assert_eq!(
            TransactionInventoryPayload::decode(&[0, 0, 0, 0]),
            Err(PeerMessageError::InvalidTransactionInventory)
        );
        let wrong_kind = PeerMessage {
            kind: PeerMessageKind::Ping,
            payload: vec![1, 0, 0, 0],
        };
        assert_eq!(
            wrong_kind.decode_get_data(),
            Err(PeerMessageError::InvalidTransactionInventory)
        );
    }

    #[test]
    fn transaction_inventory_rejects_trailing_bytes_and_excessive_count() {
        let mut trailing = vec![1, 0, 0, 0];
        trailing.extend_from_slice(&[7; 32]);
        trailing.push(0);
        assert_eq!(
            TransactionInventoryPayload::decode(&trailing),
            Err(PeerMessageError::InvalidTransactionInventory)
        );
        assert_eq!(
            TransactionInventoryPayload::decode(
                &(MAX_WIRE_TRANSACTION_INVENTORY_ENTRIES as u32 + 1).to_le_bytes()
            ),
            Err(PeerMessageError::TransactionInventoryTooLarge)
        );
    }

    #[test]
    fn transaction_message_round_trips_and_enforces_encoding_limits() {
        let transaction = crate::transaction::Transaction {
            version: 1,
            inputs: vec![crate::transaction::TxInput {
                previous_output: crate::transaction::OutPoint {
                    transaction_id: [3; 32],
                    output_index: 2,
                },
                unlocking_data: vec![4, 5],
                sequence: u32::MAX,
            }],
            outputs: vec![crate::transaction::TxOutput {
                value: 42,
                locking_script: vec![6, 7],
            }],
            lock_time: 0,
        };
        let limits = crate::transaction_hash::TransactionEncodingLimits {
            max_encoded_bytes: 256,
            max_inputs: 4,
            max_outputs: 4,
            max_locking_script_bytes: 32,
            max_unlocking_data_bytes: 32,
        };
        let message = PeerMessage::transaction(&transaction, 256).unwrap();
        assert_eq!(message.kind, PeerMessageKind::Transaction);
        assert_eq!(message.decode_transaction(limits), Ok(transaction));
        assert_eq!(
            PeerMessage::transaction(
                &crate::transaction::Transaction {
                    version: 1,
                    inputs: vec![],
                    outputs: vec![],
                    lock_time: 0,
                },
                1,
            ),
            Err(PeerMessageError::TransactionPayloadTooLarge)
        );
    }

    #[test]
    fn rejects_zero_payload_limit() {
        assert_eq!(
            PeerMessageLimits::new(1, 0),
            Err(PeerMessageError::ZeroPayloadLimit)
        );
    }
}
