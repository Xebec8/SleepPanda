//! Deterministic in-memory UTXO state transition prototype.
//!
//! This module only manages output existence and value conservation. Callers
//! MUST validate transaction structure, signatures/locking scripts, maturity,
//! lock-time rules, and chain context before applying a transaction. The
//! transaction identifier is supplied by the caller because SleepPanda's
//! transaction-ID hash has not yet been finalized. This is not persistent
//! storage and does not implement block-level rollback or reorganization.

use std::collections::{BTreeMap, BTreeSet};

use crate::reward::{validate_reward_claim, RewardError};
use crate::transaction::{OutPoint, Transaction, TransactionError, TxOutput};

/// An output currently available to be spent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Utxo {
    pub output: TxOutput,
    /// Present only for outputs created by a coinbase transaction in a known block.
    pub coinbase_origin: Option<CoinbaseOrigin>,
    /// False when legacy state lacks enough information to classify this output safely.
    pub origin_metadata_known: bool,
}

/// Trusted creation location for a coinbase output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoinbaseOrigin {
    pub block_hash: [u8; 32],
    pub height: u64,
}

/// Undo data for one successfully applied transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransactionUndo {
    spent: Vec<(OutPoint, Utxo)>,
    created: Vec<OutPoint>,
}

/// Undo data for an ordered batch of non-coinbase transactions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockUndo {
    transactions: Vec<TransactionUndo>,
    coinbase_created: Vec<OutPoint>,
}

/// Deterministic set of unspent transaction outputs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UtxoSet {
    entries: BTreeMap<OutPoint, Utxo>,
}

/// Errors from applying a non-coinbase transaction to the UTXO set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UtxoError {
    EmptyInputs,
    EmptyOutputs,
    TooManyOutputs,
    DuplicateInput(OutPoint),
    MissingInput(OutPoint),
    OutputAlreadyExists(OutPoint),
    Value(TransactionError),
    TotalValueOverflow,
    UndoMismatch(OutPoint),
    Reward(RewardError),
}

impl From<RewardError> for UtxoError {
    fn from(error: RewardError) -> Self {
        Self::Reward(error)
    }
}

impl From<TransactionError> for UtxoError {
    fn from(error: TransactionError) -> Self {
        Self::Value(error)
    }
}

impl UtxoSet {
    /// Iterate over the deterministic snapshot records for the persistence layer.
    pub(crate) fn snapshot_entries(&self) -> impl Iterator<Item = (&OutPoint, &Utxo)> {
        self.entries.iter()
    }

    /// Create an empty UTXO set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of currently unspent outputs.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the set contains no outputs.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up an unspent output.
    pub fn get(&self, outpoint: &OutPoint) -> Option<&Utxo> {
        self.entries.get(outpoint)
    }

    /// Sum all unspent values with overflow detection.
    pub fn total_value(&self) -> Result<u64, UtxoError> {
        self.entries.values().try_fold(0u64, |sum, utxo| {
            sum.checked_add(utxo.output.value)
                .ok_or(UtxoError::TotalValueOverflow)
        })
    }

    /// Insert a trusted initial-chain or block-created output.
    ///
    /// This low-level operation does not prove that the output was authorized
    /// by a valid block. Consensus/block validation must precede its use.
    pub fn insert_trusted(
        &mut self,
        outpoint: OutPoint,
        output: TxOutput,
    ) -> Result<(), UtxoError> {
        if self.entries.contains_key(&outpoint) {
            return Err(UtxoError::OutputAlreadyExists(outpoint));
        }
        self.entries.insert(
            outpoint,
            Utxo {
                output,
                coinbase_origin: None,
                origin_metadata_known: true,
            },
        );
        Ok(())
    }

    /// Insert a trusted output while preserving its validated coinbase origin.
    pub fn insert_trusted_with_coinbase_origin(
        &mut self,
        outpoint: OutPoint,
        output: TxOutput,
        origin: CoinbaseOrigin,
    ) -> Result<(), UtxoError> {
        if self.entries.contains_key(&outpoint) {
            return Err(UtxoError::OutputAlreadyExists(outpoint));
        }
        self.entries.insert(
            outpoint,
            Utxo {
                output,
                coinbase_origin: Some(origin),
                origin_metadata_known: true,
            },
        );
        Ok(())
    }

    /// Insert a legacy output whose creation type cannot be determined.
    pub(crate) fn insert_legacy_unknown_origin(
        &mut self,
        outpoint: OutPoint,
        output: TxOutput,
    ) -> Result<(), UtxoError> {
        if self.entries.contains_key(&outpoint) {
            return Err(UtxoError::OutputAlreadyExists(outpoint));
        }
        self.entries.insert(
            outpoint,
            Utxo {
                output,
                coinbase_origin: None,
                origin_metadata_known: false,
            },
        );
        Ok(())
    }

    /// Atomically consume inputs and create outputs for a non-coinbase tx.
    ///
    /// Returns the fee. Use `apply_transaction_with_undo` when a caller needs
    /// to support disconnecting this transaction later.
    pub fn apply_transaction(
        &mut self,
        transaction: &Transaction,
        transaction_id: [u8; 32],
    ) -> Result<u64, UtxoError> {
        self.apply_transaction_with_undo(transaction, transaction_id)
            .map(|(fee, _undo)| fee)
    }

    /// Apply one non-coinbase transaction and return the exact undo record.
    ///
    /// The supplied transaction_id must be the canonical identifier computed
    /// by the caller. Script/signature, maturity, lock-time, transaction-ID,
    /// and chain-context validation remain the caller's responsibility.
    pub fn apply_transaction_with_undo(
        &mut self,
        transaction: &Transaction,
        transaction_id: [u8; 32],
    ) -> Result<(u64, TransactionUndo), UtxoError> {
        if transaction.inputs.is_empty() {
            return Err(UtxoError::EmptyInputs);
        }
        if transaction.outputs.is_empty() {
            return Err(UtxoError::EmptyOutputs);
        }
        u32::try_from(transaction.outputs.len()).map_err(|_| UtxoError::TooManyOutputs)?;

        let mut seen = BTreeSet::new();
        let mut input_values = Vec::with_capacity(transaction.inputs.len());
        let mut spent = Vec::with_capacity(transaction.inputs.len());
        for input in &transaction.inputs {
            let outpoint = input.previous_output;
            if !seen.insert(outpoint) {
                return Err(UtxoError::DuplicateInput(outpoint));
            }
            let utxo = self
                .entries
                .get(&outpoint)
                .cloned()
                .ok_or(UtxoError::MissingInput(outpoint))?;
            input_values.push(utxo.output.value);
            spent.push((outpoint, utxo));
        }

        let fee = transaction.fee_from_input_values(&input_values)?;

        let mut created = Vec::with_capacity(transaction.outputs.len());
        for index in 0..transaction.outputs.len() {
            let outpoint = OutPoint {
                transaction_id,
                output_index: index as u32,
            };
            if self.entries.contains_key(&outpoint) {
                return Err(UtxoError::OutputAlreadyExists(outpoint));
            }
            created.push(outpoint);
        }

        // Stage all changes before replacing the live state.
        let mut staged = self.entries.clone();
        for (outpoint, _) in &spent {
            staged.remove(outpoint);
        }
        for (outpoint, output) in created.iter().copied().zip(&transaction.outputs) {
            staged.insert(
                outpoint,
                Utxo {
                    output: output.clone(),
                    coinbase_origin: None,
                    origin_metadata_known: true,
                },
            );
        }
        self.entries = staged;

        Ok((fee, TransactionUndo { spent, created }))
    }

    /// Apply an ordered sequence of non-coinbase transactions atomically.
    ///
    /// Transactions later in the slice may spend outputs created by earlier
    /// transactions in the same batch. On any failure, the original UTXO set
    /// remains unchanged. Coinbase outputs are intentionally not included;
    /// block reward validation/creation must be handled by the block layer.
    pub fn apply_transactions(
        &mut self,
        transactions: &[(&Transaction, [u8; 32])],
    ) -> Result<(u64, BlockUndo), UtxoError> {
        let mut staged = self.clone();
        let mut total_fees = 0u64;
        let mut undo = BlockUndo::default();

        for (transaction, transaction_id) in transactions {
            let (fee, transaction_undo) =
                staged.apply_transaction_with_undo(transaction, *transaction_id)?;
            total_fees = total_fees
                .checked_add(fee)
                .ok_or(UtxoError::TotalValueOverflow)?;
            undo.transactions.push(transaction_undo);
        }

        *self = staged;
        Ok((total_fees, undo))
    }

    /// Atomically connect a block's non-coinbase transactions and coinbase outputs.
    ///
    /// Ordinary transactions are applied first, so they cannot spend outputs
    /// created by this block's coinbase transaction. Coinbase outputs are
    /// inserted only after all ordinary transactions have been processed.
    /// Their total value must not exceed the next subsidy plus valid fees.
    /// The caller supplies the canonical coinbase transaction ID and the
    /// cumulative subsidy issued before this block.
    ///
    /// This is a state-transition primitive, not full block validation.
    /// Scripts/signatures, transaction IDs, header/merkle validity, coinbase
    /// structure, maturity, and chain context remain caller responsibilities.
    pub fn apply_block(
        &mut self,
        coinbase_transaction_id: [u8; 32],
        coinbase_outputs: &[TxOutput],
        transactions: &[(&Transaction, [u8; 32])],
        subsidy_issued_before_block: u128,
    ) -> Result<(u64, BlockUndo), UtxoError> {
        if coinbase_outputs.is_empty() {
            return Err(UtxoError::EmptyOutputs);
        }
        u32::try_from(coinbase_outputs.len()).map_err(|_| UtxoError::TooManyOutputs)?;

        let mut staged = self.clone();
        let (total_fees, mut undo) = staged.apply_transactions(transactions)?;
        let claimed_reward = coinbase_outputs.iter().try_fold(0u128, |sum, output| {
            sum.checked_add(u128::from(output.value))
                .ok_or(UtxoError::TotalValueOverflow)
        })?;
        validate_reward_claim(
            subsidy_issued_before_block,
            u128::from(total_fees),
            claimed_reward,
        )?;

        let mut coinbase_created = Vec::with_capacity(coinbase_outputs.len());
        for (index, output) in coinbase_outputs.iter().enumerate() {
            let outpoint = OutPoint {
                transaction_id: coinbase_transaction_id,
                output_index: index as u32,
            };
            if staged.entries.contains_key(&outpoint) {
                return Err(UtxoError::OutputAlreadyExists(outpoint));
            }
            // OP_RETURN outputs remain committed in the transaction but
            // are provably unspendable and must not enter the UTXO set.
            if output.locking_script.first() == Some(&0x6a) {
                continue;
            }
            coinbase_created.push(outpoint);
            staged.entries.insert(
                outpoint,
                Utxo {
                    output: output.clone(),
                    coinbase_origin: None,
                    origin_metadata_known: false,
                },
            );
        }
        undo.coinbase_created = coinbase_created;
        *self = staged;
        Ok((total_fees, undo))
    }

    /// Connect a block and tag its coinbase outputs with trusted origin metadata.
    ///
    /// This wraps the existing atomic block transition. Metadata is attached
    /// only after the transition succeeds, and is preserved by UTXO cloning
    /// and undo records. The block hash and height must come from the caller's
    /// already-validated candidate block context.
    pub fn apply_block_with_context(
        &mut self,
        coinbase_transaction_id: [u8; 32],
        coinbase_outputs: &[TxOutput],
        transactions: &[(&Transaction, [u8; 32])],
        subsidy_issued_before_block: u128,
        block_hash: [u8; 32],
        block_height: u64,
    ) -> Result<(u64, BlockUndo), UtxoError> {
        let (fees, undo) = self.apply_block(
            coinbase_transaction_id,
            coinbase_outputs,
            transactions,
            subsidy_issued_before_block,
        )?;
        for outpoint in &undo.coinbase_created {
            let utxo = self
                .entries
                .get_mut(outpoint)
                .ok_or(UtxoError::UndoMismatch(*outpoint))?;
            utxo.coinbase_origin = Some(CoinbaseOrigin {
                block_hash,
                height: block_height,
            });
            utxo.origin_metadata_known = true;
        }
        Ok((fees, undo))
    }

    /// Disconnect a batch in reverse transaction order using its undo data.
    ///
    /// The operation is atomic: inconsistent undo data leaves the live set
    /// unchanged. The caller must ensure this undo record belongs to the
    /// current active tip and is applied exactly once.
    pub fn disconnect_transactions(&mut self, undo: &BlockUndo) -> Result<(), UtxoError> {
        let mut staged = self.clone();

        for transaction_undo in undo.transactions.iter().rev() {
            for outpoint in &transaction_undo.created {
                if !staged.entries.contains_key(outpoint) {
                    return Err(UtxoError::UndoMismatch(*outpoint));
                }
            }
            for (outpoint, _) in &transaction_undo.spent {
                if staged.entries.contains_key(outpoint) {
                    return Err(UtxoError::UndoMismatch(*outpoint));
                }
            }

            for outpoint in &transaction_undo.created {
                staged.entries.remove(outpoint);
            }
            for (outpoint, utxo) in &transaction_undo.spent {
                staged.entries.insert(*outpoint, utxo.clone());
            }
        }

        // Coinbase outputs are removed after ordinary transactions unwind.
        for outpoint in &undo.coinbase_created {
            if !staged.entries.contains_key(outpoint) {
                return Err(UtxoError::UndoMismatch(*outpoint));
            }
        }
        for outpoint in &undo.coinbase_created {
            staged.entries.remove(outpoint);
        }

        *self = staged;
        Ok(())
    }
}

const UNDO_MAGIC: &[u8; 8] = b"SPNDUND1";
const UNDO_VERSION: u32 = 2;
const MAX_UNDO_RECORDS: usize = 1_000_000;
const MAX_UNDO_SCRIPT_BYTES: usize = 1_048_576;
const MAX_UNDO_SERIALIZED_BYTES: usize = 64 * 1024 * 1024;

/// Errors while encoding or decoding persistent block undo records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoCodecError {
    InvalidMagic,
    UnsupportedVersion(u32),
    Truncated,
    TrailingBytes,
    TooManyRecords,
    ScriptTooLarge,
    LengthOverflow,
    InvalidOriginTag,
}

impl BlockUndo {
    /// Number of ordinary transactions represented by this undo record.
    pub fn transaction_count(&self) -> usize {
        self.transactions.len()
    }

    /// Number of coinbase outputs created by the connected block.
    pub fn coinbase_output_count(&self) -> usize {
        self.coinbase_created.len()
    }

    /// Encode deterministic, versioned undo data for durable chainstate storage.
    pub fn serialize(&self) -> Result<Vec<u8>, UndoCodecError> {
        let tx_count =
            u32::try_from(self.transactions.len()).map_err(|_| UndoCodecError::TooManyRecords)?;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(UNDO_MAGIC);
        bytes.extend_from_slice(&UNDO_VERSION.to_le_bytes());
        bytes.extend_from_slice(&tx_count.to_le_bytes());

        let mut record_count = 0usize;
        for transaction in &self.transactions {
            record_count = record_count
                .checked_add(transaction.spent.len())
                .and_then(|count| count.checked_add(transaction.created.len()))
                .ok_or(UndoCodecError::LengthOverflow)?;
            if record_count > MAX_UNDO_RECORDS {
                return Err(UndoCodecError::TooManyRecords);
            }
            write_undo_outpoints_and_spent(&mut bytes, &transaction.spent, &transaction.created)?;
            if bytes.len() > MAX_UNDO_SERIALIZED_BYTES {
                return Err(UndoCodecError::LengthOverflow);
            }
        }
        record_count = record_count
            .checked_add(self.coinbase_created.len())
            .ok_or(UndoCodecError::LengthOverflow)?;
        if record_count > MAX_UNDO_RECORDS {
            return Err(UndoCodecError::TooManyRecords);
        }
        write_undo_outpoints(&mut bytes, &self.coinbase_created)?;
        if bytes.len() > MAX_UNDO_SERIALIZED_BYTES {
            return Err(UndoCodecError::LengthOverflow);
        }
        Ok(bytes)
    }

    /// Decode a versioned undo record, rejecting malformed or oversized input.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, UndoCodecError> {
        if bytes.len() > MAX_UNDO_SERIALIZED_BYTES {
            return Err(UndoCodecError::LengthOverflow);
        }
        let mut cursor = 0usize;
        if undo_take(bytes, &mut cursor, 8)? != UNDO_MAGIC {
            return Err(UndoCodecError::InvalidMagic);
        }
        let version = undo_read_u32(bytes, &mut cursor)?;
        if version != 1 && version != UNDO_VERSION {
            return Err(UndoCodecError::UnsupportedVersion(version));
        }
        let tx_count = undo_read_u32(bytes, &mut cursor)? as usize;
        if tx_count > MAX_UNDO_RECORDS || tx_count > bytes.len().saturating_sub(cursor) / 8 {
            return Err(UndoCodecError::TooManyRecords);
        }
        let mut transactions = Vec::with_capacity(tx_count);
        let mut record_count = 0usize;
        for _ in 0..tx_count {
            let spent_count = undo_read_u32(bytes, &mut cursor)? as usize;
            record_count = record_count
                .checked_add(spent_count)
                .ok_or(UndoCodecError::LengthOverflow)?;
            if record_count > MAX_UNDO_RECORDS
                || spent_count > bytes.len().saturating_sub(cursor) / 48
            {
                return Err(UndoCodecError::TooManyRecords);
            }
            let mut spent = Vec::with_capacity(spent_count);
            for _ in 0..spent_count {
                let outpoint = undo_read_outpoint(bytes, &mut cursor)?;
                let value = undo_read_u64(bytes, &mut cursor)?;
                let script_len = undo_read_u32(bytes, &mut cursor)? as usize;
                if script_len > MAX_UNDO_SCRIPT_BYTES {
                    return Err(UndoCodecError::ScriptTooLarge);
                }
                let script = undo_take(bytes, &mut cursor, script_len)?.to_vec();
                let (coinbase_origin, origin_metadata_known) = if version == 1 {
                    (None, false)
                } else {
                    match undo_read_u8(bytes, &mut cursor)? {
                        0 => (None, true),
                        1 => {
                            let block_hash = undo_take(bytes, &mut cursor, 32)?
                                .try_into()
                                .map_err(|_| UndoCodecError::Truncated)?;
                            let height = undo_read_u64(bytes, &mut cursor)?;
                            (Some(CoinbaseOrigin { block_hash, height }), true)
                        }
                        2 => (None, false),
                        _ => return Err(UndoCodecError::InvalidOriginTag),
                    }
                };
                spent.push((
                    outpoint,
                    Utxo {
                        output: TxOutput {
                            value,
                            locking_script: script,
                        },
                        coinbase_origin,
                        origin_metadata_known,
                    },
                ));
            }
            let created_count = undo_read_u32(bytes, &mut cursor)? as usize;
            record_count = record_count
                .checked_add(created_count)
                .ok_or(UndoCodecError::LengthOverflow)?;
            if record_count > MAX_UNDO_RECORDS
                || created_count > bytes.len().saturating_sub(cursor) / 36
            {
                return Err(UndoCodecError::TooManyRecords);
            }
            let mut created = Vec::with_capacity(created_count);
            for _ in 0..created_count {
                created.push(undo_read_outpoint(bytes, &mut cursor)?);
            }
            transactions.push(TransactionUndo { spent, created });
        }
        let coinbase_count = undo_read_u32(bytes, &mut cursor)? as usize;
        record_count = record_count
            .checked_add(coinbase_count)
            .ok_or(UndoCodecError::LengthOverflow)?;
        if record_count > MAX_UNDO_RECORDS
            || coinbase_count > bytes.len().saturating_sub(cursor) / 36
        {
            return Err(UndoCodecError::TooManyRecords);
        }
        let mut coinbase_created = Vec::with_capacity(coinbase_count);
        for _ in 0..coinbase_count {
            coinbase_created.push(undo_read_outpoint(bytes, &mut cursor)?);
        }
        if cursor != bytes.len() {
            return Err(UndoCodecError::TrailingBytes);
        }
        Ok(Self {
            transactions,
            coinbase_created,
        })
    }
}

fn write_undo_outpoints_and_spent(
    bytes: &mut Vec<u8>,
    spent: &[(OutPoint, Utxo)],
    created: &[OutPoint],
) -> Result<(), UndoCodecError> {
    bytes.extend_from_slice(
        &u32::try_from(spent.len())
            .map_err(|_| UndoCodecError::TooManyRecords)?
            .to_le_bytes(),
    );
    for (outpoint, utxo) in spent {
        let script = &utxo.output.locking_script;
        if script.len() > MAX_UNDO_SCRIPT_BYTES {
            return Err(UndoCodecError::ScriptTooLarge);
        }
        let origin_bytes = if utxo.coinbase_origin.is_some() {
            41usize
        } else {
            1usize
        };
        let additional = 48usize
            .checked_add(script.len())
            .and_then(|length| length.checked_add(origin_bytes))
            .ok_or(UndoCodecError::LengthOverflow)?;
        if bytes.len().saturating_add(additional) > MAX_UNDO_SERIALIZED_BYTES {
            return Err(UndoCodecError::LengthOverflow);
        }
        let script_len = u32::try_from(script.len()).map_err(|_| UndoCodecError::ScriptTooLarge)?;
        write_undo_outpoint(bytes, *outpoint);
        bytes.extend_from_slice(&utxo.output.value.to_le_bytes());
        bytes.extend_from_slice(&script_len.to_le_bytes());
        bytes.extend_from_slice(script);
        match (utxo.origin_metadata_known, utxo.coinbase_origin) {
            (false, _) => bytes.push(2),
            (true, None) => bytes.push(0),
            (true, Some(origin)) => {
                bytes.push(1);
                bytes.extend_from_slice(&origin.block_hash);
                bytes.extend_from_slice(&origin.height.to_le_bytes());
            }
        }
    }
    write_undo_outpoints(bytes, created)
}

fn write_undo_outpoints(bytes: &mut Vec<u8>, outpoints: &[OutPoint]) -> Result<(), UndoCodecError> {
    let additional = outpoints
        .len()
        .checked_mul(36)
        .and_then(|length| length.checked_add(4))
        .ok_or(UndoCodecError::LengthOverflow)?;
    if bytes.len().saturating_add(additional) > MAX_UNDO_SERIALIZED_BYTES {
        return Err(UndoCodecError::LengthOverflow);
    }
    bytes.extend_from_slice(
        &u32::try_from(outpoints.len())
            .map_err(|_| UndoCodecError::TooManyRecords)?
            .to_le_bytes(),
    );
    for outpoint in outpoints {
        write_undo_outpoint(bytes, *outpoint);
    }
    Ok(())
}

fn write_undo_outpoint(bytes: &mut Vec<u8>, outpoint: OutPoint) {
    bytes.extend_from_slice(&outpoint.transaction_id);
    bytes.extend_from_slice(&outpoint.output_index.to_le_bytes());
}

fn undo_take<'a>(
    bytes: &'a [u8],
    cursor: &mut usize,
    count: usize,
) -> Result<&'a [u8], UndoCodecError> {
    let end = cursor
        .checked_add(count)
        .ok_or(UndoCodecError::LengthOverflow)?;
    let value = bytes.get(*cursor..end).ok_or(UndoCodecError::Truncated)?;
    *cursor = end;
    Ok(value)
}

fn undo_read_u8(bytes: &[u8], cursor: &mut usize) -> Result<u8, UndoCodecError> {
    Ok(undo_take(bytes, cursor, 1)?[0])
}

fn undo_read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, UndoCodecError> {
    Ok(u32::from_le_bytes(
        undo_take(bytes, cursor, 4)?
            .try_into()
            .map_err(|_| UndoCodecError::Truncated)?,
    ))
}

fn undo_read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, UndoCodecError> {
    Ok(u64::from_le_bytes(
        undo_take(bytes, cursor, 8)?
            .try_into()
            .map_err(|_| UndoCodecError::Truncated)?,
    ))
}

fn undo_read_outpoint(bytes: &[u8], cursor: &mut usize) -> Result<OutPoint, UndoCodecError> {
    let transaction_id = undo_take(bytes, cursor, 32)?
        .try_into()
        .map_err(|_| UndoCodecError::Truncated)?;
    let output_index = undo_read_u32(bytes, cursor)?;
    Ok(OutPoint {
        transaction_id,
        output_index,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::TxInput;

    fn outpoint(byte: u8, index: u32) -> OutPoint {
        OutPoint {
            transaction_id: [byte; 32],
            output_index: index,
        }
    }

    fn spend(inputs: Vec<OutPoint>, outputs: Vec<TxOutput>) -> Transaction {
        Transaction {
            version: 1,
            inputs: inputs
                .into_iter()
                .map(|previous_output| TxInput {
                    previous_output,
                    unlocking_data: vec![],
                    sequence: u32::MAX,
                })
                .collect(),
            outputs,
            lock_time: 0,
        }
    }

    fn output(value: u64) -> TxOutput {
        TxOutput {
            value,
            locking_script: vec![0x51],
        }
    }

    fn funded_set() -> (UtxoSet, OutPoint) {
        let point = outpoint(1, 0);
        let mut set = UtxoSet::new();
        set.insert_trusted(point, output(100)).unwrap();
        (set, point)
    }

    #[test]
    fn applies_spend_and_creates_new_outputs() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![output(70), output(20)]);
        assert_eq!(set.apply_transaction(&tx, [2; 32]), Ok(10));
        assert!(set.get(&input).is_none());
        assert_eq!(set.get(&outpoint(2, 0)).unwrap().output.value, 70);
        assert_eq!(set.get(&outpoint(2, 1)).unwrap().output.value, 20);
        assert_eq!(set.total_value(), Ok(90));
    }

    #[test]
    fn rejects_double_spend_of_already_consumed_output() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![output(90)]);
        assert_eq!(set.apply_transaction(&tx, [2; 32]), Ok(10));
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [3; 32]),
            Err(UtxoError::MissingInput(input))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_duplicate_input_within_transaction() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input, input], vec![output(100)]);
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::DuplicateInput(input))
        );
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn rejects_missing_second_input_without_partial_spend() {
        let (mut set, input) = funded_set();
        let missing = outpoint(9, 0);
        let tx = spend(vec![input, missing], vec![output(100)]);
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::MissingInput(missing))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_outputs_exceeding_inputs_without_mutation() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![output(101)]);
        let before = set.clone();
        assert!(matches!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::Value(
                TransactionError::OutputsExceedInputs { .. }
            ))
        ));
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_output_collision_without_mutation() {
        let (mut set, input) = funded_set();
        set.insert_trusted(outpoint(2, 0), output(5)).unwrap();
        let tx = spend(vec![input], vec![output(90)]);
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::OutputAlreadyExists(outpoint(2, 0)))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_coinbase_shaped_empty_input_transaction() {
        let (mut set, _) = funded_set();
        let tx = spend(vec![], vec![output(50)]);
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::EmptyInputs)
        );
        assert_eq!(set, before);
    }

    #[test]
    fn rejects_empty_outputs() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![]);
        let before = set.clone();
        assert_eq!(
            set.apply_transaction(&tx, [2; 32]),
            Err(UtxoError::EmptyOutputs)
        );
        assert_eq!(set, before);
    }

    #[test]
    fn trusted_insert_rejects_existing_outpoint() {
        let (mut set, input) = funded_set();
        assert_eq!(
            set.insert_trusted(input, output(1)),
            Err(UtxoError::OutputAlreadyExists(input))
        );
    }
    #[test]
    fn transaction_undo_restores_exact_previous_state() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let tx = spend(vec![input], vec![output(75)]);
        let (fee, undo) = set.apply_transaction_with_undo(&tx, [2; 32]).unwrap();
        assert_eq!(fee, 25);
        assert_ne!(set, before);
        set.disconnect_transactions(&BlockUndo {
            transactions: vec![undo],
            coinbase_created: vec![],
        })
        .unwrap();
        assert_eq!(set, before);
    }

    #[test]
    fn batch_can_spend_output_created_earlier_in_same_batch() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let first = spend(vec![input], vec![output(90)]);
        let second = spend(vec![outpoint(2, 0)], vec![output(80)]);
        let (fees, undo) = set
            .apply_transactions(&[(&first, [2; 32]), (&second, [3; 32])])
            .unwrap();
        assert_eq!(fees, 20);
        assert_eq!(set.get(&outpoint(3, 0)).unwrap().output.value, 80);
        set.disconnect_transactions(&undo).unwrap();
        assert_eq!(set, before);
    }

    #[test]
    fn failed_batch_does_not_mutate_state() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let valid = spend(vec![input], vec![output(90)]);
        let invalid = spend(vec![outpoint(99, 0)], vec![output(1)]);
        assert_eq!(
            set.apply_transactions(&[(&valid, [2; 32]), (&invalid, [3; 32])]),
            Err(UtxoError::MissingInput(outpoint(99, 0)))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn coinbase_op_return_commitment_is_not_added_to_utxos() {
        let coinbase_id = [0x44; 32];
        let coinbase_outputs = vec![
            output(50),
            TxOutput {
                value: 0,
                locking_script: vec![0x6a, 0x18, 1, 2, 3],
            },
        ];
        let mut set = UtxoSet::new();
        set.apply_block(coinbase_id, &coinbase_outputs, &[], 0)
            .unwrap();

        assert!(set.get(&outpoint(0x44, 0)).is_some());
        assert!(set.get(&outpoint(0x44, 1)).is_none());
    }

    #[test]
    fn block_connects_transactions_and_coinbase_then_disconnects_exactly() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let tx = spend(vec![input], vec![output(90)]);
        let coinbase_outputs = vec![output(5 * 100_000_000 + 10)];
        let (fees, undo) = set
            .apply_block([4; 32], &coinbase_outputs, &[(&tx, [2; 32])], 0)
            .unwrap();
        assert_eq!(fees, 10);
        assert_eq!(set.get(&outpoint(4, 0)).unwrap().output.value, 500_000_010);
        set.disconnect_transactions(&undo).unwrap();
        assert_eq!(set, before);
    }

    #[test]
    fn block_rejects_overclaimed_coinbase_without_mutation() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let tx = spend(vec![input], vec![output(90)]);
        let error = set.apply_block([4; 32], &[output(5_000_000_011)], &[(&tx, [2; 32])], 0);
        assert!(matches!(
            error,
            Err(UtxoError::Reward(RewardError::RewardExceedsMaximum { .. }))
        ));
        assert_eq!(set, before);
    }

    #[test]
    fn block_coinbase_outputs_cannot_be_spent_in_same_block() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let tx = spend(vec![outpoint(4, 0)], vec![output(1)]);
        let result = set.apply_block([4; 32], &[output(5 * 100_000_000)], &[(&tx, [2; 32])], 0);
        assert_eq!(result, Err(UtxoError::MissingInput(outpoint(4, 0))));
        assert_eq!(set, before);
        assert!(set.get(&input).is_some());
    }

    #[test]
    fn block_rejects_coinbase_outpoint_collision_without_mutation() {
        let (mut set, input) = funded_set();
        set.insert_trusted(outpoint(4, 0), output(1)).unwrap();
        let before = set.clone();
        let tx = spend(vec![input], vec![output(90)]);
        assert_eq!(
            set.apply_block([4; 32], &[output(5 * 100_000_000)], &[(&tx, [2; 32])], 0),
            Err(UtxoError::OutputAlreadyExists(outpoint(4, 0)))
        );
        assert_eq!(set, before);
    }

    #[test]
    fn block_undo_roundtrips_and_disconnects_after_decode() {
        let (mut set, input) = funded_set();
        let before = set.clone();
        let tx = spend(vec![input], vec![output(90)]);
        let (_, undo) = set
            .apply_block([4; 32], &[output(5 * 100_000_000)], &[(&tx, [2; 32])], 0)
            .unwrap();
        let encoded = undo.serialize().unwrap();
        let decoded = BlockUndo::deserialize(&encoded).unwrap();
        assert_eq!(decoded, undo);
        set.disconnect_transactions(&decoded).unwrap();
        assert_eq!(set, before);
    }

    #[test]
    fn contextual_block_connect_tags_coinbase_outputs() {
        let (mut set, _) = funded_set();
        let origin_hash = [0x44; 32];
        let (_, undo) = set
            .apply_block_with_context([4; 32], &[output(500_000_000)], &[], 0, origin_hash, 123)
            .unwrap();
        let origin = set.get(&outpoint(4, 0)).unwrap().coinbase_origin;
        assert_eq!(
            origin,
            Some(CoinbaseOrigin {
                block_hash: origin_hash,
                height: 123
            })
        );
        set.disconnect_transactions(&undo).unwrap();
        assert!(set.get(&outpoint(4, 0)).is_none());
    }

    #[test]
    fn undo_codec_preserves_coinbase_origin_of_spent_outputs() {
        let (mut set, _) = funded_set();
        set.apply_block_with_context([4; 32], &[output(100)], &[], 0, [0x44; 32], 7)
            .unwrap();
        let coinbase_point = outpoint(4, 0);
        let tx = spend(vec![coinbase_point], vec![output(90)]);
        let (_, undo) = set.apply_transaction_with_undo(&tx, [5; 32]).unwrap();
        let decoded = BlockUndo {
            transactions: vec![undo],
            coinbase_created: vec![],
        }
        .serialize()
        .and_then(|bytes| BlockUndo::deserialize(&bytes))
        .unwrap();
        set.disconnect_transactions(&decoded).unwrap();
        assert_eq!(
            set.get(&coinbase_point).unwrap().coinbase_origin,
            Some(CoinbaseOrigin {
                block_hash: [0x44; 32],
                height: 7
            })
        );
    }

    #[test]
    fn block_undo_decoder_rejects_truncated_and_trailing_data() {
        let undo = BlockUndo::default();
        let encoded = undo.serialize().unwrap();
        assert_eq!(
            BlockUndo::deserialize(&encoded[..encoded.len() - 1]),
            Err(UndoCodecError::Truncated)
        );
        let mut trailing = encoded;
        trailing.push(0);
        assert_eq!(
            BlockUndo::deserialize(&trailing),
            Err(UndoCodecError::TrailingBytes)
        );
    }

    #[test]
    fn invalid_undo_does_not_mutate_state() {
        let (mut set, input) = funded_set();
        let tx = spend(vec![input], vec![output(90)]);
        let (_, undo) = set.apply_transaction_with_undo(&tx, [2; 32]).unwrap();
        let before = set.clone();
        let mut invalid = undo;
        invalid.created[0] = outpoint(88, 0);
        assert_eq!(
            set.disconnect_transactions(&BlockUndo {
                transactions: vec![invalid],
                coinbase_created: vec![]
            }),
            Err(UtxoError::UndoMismatch(outpoint(88, 0)))
        );
        assert_eq!(set, before);
    }
}
