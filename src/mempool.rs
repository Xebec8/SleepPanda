//! Bounded, active-chain-backed transaction pool for mining assembly.
//!
//! Transactions may spend outputs created by already-admitted ancestors. Each
//! admission validates against a private UTXO overlay reconstructed in dependency
//! order, so a failed admission never mutates the pool.

use std::collections::{BTreeMap, BTreeSet};

use crate::block_transactions::COINBASE_NULL_OUTPOINT;
use crate::coinbase_maturity::{validate_coinbase_maturity, CoinbaseMaturityError};
use crate::node_chainstate::NodeChainstate;
use crate::spend_validation::{validate_input_authorizations, SpendAuthorizationError};
use crate::transaction::{OutPoint, Transaction};
use crate::transaction_hash::{
    authentication_id, transaction_id, TransactionEncodingLimits, TransactionHashError,
};
use crate::utxo::UtxoError;

/// Resource limits for the in-memory pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MempoolLimits {
    pub max_transactions: usize,
    pub max_total_bytes: usize,
}

impl MempoolLimits {
    pub const fn new(max_transactions: usize, max_total_bytes: usize) -> Self {
        Self {
            max_transactions,
            max_total_bytes,
        }
    }
}

/// A validated transaction and its chain-derived accounting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MempoolEntry {
    transaction: Transaction,
    transaction_id: [u8; 32],
    authentication_id: [u8; 32],
    fee: u64,
    encoded_size: usize,
}

impl MempoolEntry {
    pub fn transaction(&self) -> &Transaction {
        &self.transaction
    }
    pub fn transaction_id(&self) -> [u8; 32] {
        self.transaction_id
    }
    pub fn authentication_id(&self) -> [u8; 32] {
        self.authentication_id
    }
    pub fn fee(&self) -> u64 {
        self.fee
    }
    pub fn encoded_size(&self) -> usize {
        self.encoded_size
    }
}

/// Rejection reasons for transaction admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MempoolError {
    InvalidLimits,
    StaleChain,
    UnsupportedVersion(u32),
    EmptyInputs,
    EmptyOutputs,
    NonZeroLockTime,
    NonFinalSequence(usize),
    CoinbaseOutpoint(usize),
    ConflictingInput(OutPoint),
    DuplicateTransaction([u8; 32]),
    PoolFull,
    SizeOverflow,
    TransactionHash(TransactionHashError),
    Authorization(SpendAuthorizationError),
    CoinbaseMaturity(CoinbaseMaturityError),
    OriginMetadataUnknown(OutPoint),
    StateTransition(UtxoError),
}

impl From<TransactionHashError> for MempoolError {
    fn from(error: TransactionHashError) -> Self {
        Self::TransactionHash(error)
    }
}

/// Deterministic bounded pool. The BTreeMaps make iteration and eviction
/// independent of hash randomization; template ordering is explicitly sorted.
#[derive(Clone, Debug)]
pub struct Mempool {
    limits: MempoolLimits,
    entries: BTreeMap<[u8; 32], MempoolEntry>,
    spent: BTreeSet<OutPoint>,
    total_bytes: usize,
    active_tip: Option<[u8; 32]>,
}

impl Mempool {
    pub fn new(limits: MempoolLimits) -> Result<Self, MempoolError> {
        if limits.max_transactions == 0 || limits.max_total_bytes == 0 {
            return Err(MempoolError::InvalidLimits);
        }
        Ok(Self {
            limits,
            entries: BTreeMap::new(),
            spent: BTreeSet::new(),
            total_bytes: 0,
            active_tip: None,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }
    pub fn active_tip_hash(&self) -> Option<[u8; 32]> {
        self.active_tip
    }

    /// Remove transactions confirmed by the active chain and release the
    /// inputs they reserved. Unknown and duplicate transaction IDs are ignored.
    pub fn remove_confirmed(&mut self, transaction_ids: &[[u8; 32]]) {
        for txid in transaction_ids {
            if let Some(entry) = self.entries.remove(txid) {
                self.total_bytes -= entry.encoded_size;
                for input in &entry.transaction.inputs {
                    self.spent.remove(&input.previous_output);
                }
            }
        }
    }

    /// Empty the pool and clear its active-chain binding.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.spent.clear();
        self.total_bytes = 0;
        self.active_tip = None;
    }

    /// Validate against the current active chainstate and atomically admit.
    /// No caller-supplied fee, transaction ID, or UTXO data is trusted.
    pub fn admit(
        &mut self,
        chainstate: &NodeChainstate,
        transaction: Transaction,
    ) -> Result<[u8; 32], MempoolError> {
        let current_tip = chainstate.active_tip().hash;
        if self.active_tip.is_some_and(|tip| tip != current_tip) {
            return Err(MempoolError::StaleChain);
        }
        if transaction.version != 1 {
            return Err(MempoolError::UnsupportedVersion(transaction.version));
        }
        if transaction.inputs.is_empty() {
            return Err(MempoolError::EmptyInputs);
        }
        if transaction.outputs.is_empty() {
            return Err(MempoolError::EmptyOutputs);
        }
        if transaction.lock_time != 0 {
            return Err(MempoolError::NonZeroLockTime);
        }
        for (index, input) in transaction.inputs.iter().enumerate() {
            if input.sequence != u32::MAX {
                return Err(MempoolError::NonFinalSequence(index));
            }
            if input.previous_output == COINBASE_NULL_OUTPOINT {
                return Err(MempoolError::CoinbaseOutpoint(index));
            }
        }

        let mut seen_inputs = BTreeSet::new();
        for input in &transaction.inputs {
            if !seen_inputs.insert(input.previous_output) {
                return Err(MempoolError::StateTransition(UtxoError::DuplicateInput(
                    input.previous_output,
                )));
            }
        }

        let limits: TransactionEncodingLimits = chainstate.validation_params().transaction_limits;
        let txid = transaction_id(&transaction, limits)?;
        let authid = authentication_id(&transaction, limits)?;
        if self.entries.contains_key(&txid) {
            return Err(MempoolError::DuplicateTransaction(txid));
        }
        for input in &transaction.inputs {
            if self.spent.contains(&input.previous_output) {
                return Err(MempoolError::ConflictingInput(input.previous_output));
            }
        }
        let encoded_size = transaction
            .serialize_with_max_bytes(limits.max_encoded_bytes)
            .map_err(|_| {
                MempoolError::TransactionHash(TransactionHashError::EncodedTransactionTooLarge)
            })?
            .len();
        let next_count = self
            .entries
            .len()
            .checked_add(1)
            .ok_or(MempoolError::SizeOverflow)?;
        let next_bytes = self
            .total_bytes
            .checked_add(encoded_size)
            .ok_or(MempoolError::SizeOverflow)?;
        if next_count > self.limits.max_transactions || next_bytes > self.limits.max_total_bytes {
            return Err(MempoolError::PoolFull);
        }

        let parent_hash = chainstate.active_tip().hash;
        let candidate_height = chainstate
            .active_tip()
            .height
            .checked_add(1)
            .ok_or(MempoolError::SizeOverflow)?;
        let mut staged = self.staged_utxos(chainstate)?;
        for input in &transaction.inputs {
            let utxo = staged
                .get(&input.previous_output)
                .ok_or(MempoolError::StateTransition(UtxoError::MissingInput(
                    input.previous_output,
                )))?;
            if !utxo.origin_metadata_known {
                return Err(MempoolError::OriginMetadataUnknown(input.previous_output));
            }
            if let Some(origin) = utxo.coinbase_origin {
                validate_coinbase_maturity(
                    chainstate.index(),
                    &origin.block_hash,
                    &parent_hash,
                    candidate_height,
                )
                .map_err(MempoolError::CoinbaseMaturity)?;
            }
        }
        validate_input_authorizations(&transaction, &staged, chainstate.network_id())
            .map_err(MempoolError::Authorization)?;
        let fee = staged
            .apply_transaction(&transaction, txid)
            .map_err(MempoolError::StateTransition)?;

        for input in &transaction.inputs {
            self.spent.insert(input.previous_output);
        }
        self.total_bytes = next_bytes;
        self.active_tip = Some(current_tip);
        self.entries.insert(
            txid,
            MempoolEntry {
                transaction,
                transaction_id: txid,
                authentication_id: authid,
                fee,
                encoded_size,
            },
        );
        Ok(txid)
    }

    /// Reconstruct the active-chain UTXO view with every admitted ancestor applied.
    /// Entries are applied only when all their inputs are currently resolvable.
    fn staged_utxos(
        &self,
        chainstate: &NodeChainstate,
    ) -> Result<crate::utxo::UtxoSet, MempoolError> {
        let mut staged = chainstate.utxos().clone();
        let mut pending: BTreeMap<[u8; 32], &MempoolEntry> = self
            .entries
            .iter()
            .map(|(id, entry)| (*id, entry))
            .collect();
        while !pending.is_empty() {
            let ready = pending.iter().find_map(|(id, entry)| {
                entry
                    .transaction
                    .inputs
                    .iter()
                    .all(|input| staged.get(&input.previous_output).is_some())
                    .then_some(*id)
            });
            let Some(txid) = ready else {
                let outpoint = pending
                    .values()
                    .flat_map(|entry| entry.transaction.inputs.iter())
                    .find(|input| staged.get(&input.previous_output).is_none())
                    .map(|input| input.previous_output);
                return Err(outpoint
                    .map(|point| MempoolError::StateTransition(UtxoError::MissingInput(point)))
                    .unwrap_or(MempoolError::PoolFull));
            };
            let entry = pending.remove(&txid).expect("ready entry exists");
            validate_input_authorizations(&entry.transaction, &staged, chainstate.network_id())
                .map_err(MempoolError::Authorization)?;
            staged
                .apply_transaction(&entry.transaction, txid)
                .map_err(MempoolError::StateTransition)?;
        }
        Ok(staged)
    }

    /// Return fee-rate-descending, deterministic transactions fitting the
    /// caller's byte budget. Ties are broken by canonical transaction ID.
    pub fn select(&self, max_bytes: usize) -> Vec<MempoolEntry> {
        let mut remaining: BTreeMap<[u8; 32], MempoolEntry> = self.entries.clone();
        let mut ordered = Vec::new();
        while !remaining.is_empty() {
            let mut ready: Vec<[u8; 32]> = remaining
                .iter()
                .filter_map(|(txid, entry)| {
                    let has_unemitted_parent =
                        entry.transaction.inputs.iter().any(|input| {
                            remaining.contains_key(&input.previous_output.transaction_id)
                        });
                    (!has_unemitted_parent).then_some(*txid)
                })
                .collect();
            if ready.is_empty() {
                break;
            }
            ready.sort_by(|a, b| {
                let left = &remaining[a];
                let right = &remaining[b];
                let lhs = u128::from(left.fee) * right.encoded_size as u128;
                let rhs = u128::from(right.fee) * left.encoded_size as u128;
                rhs.cmp(&lhs).then_with(|| a.cmp(b))
            });
            for txid in ready {
                if let Some(entry) = remaining.remove(&txid) {
                    ordered.push(entry);
                }
            }
        }
        let mut selected = Vec::new();
        let mut selected_ids = BTreeSet::new();
        let mut used = 0usize;
        for entry in ordered {
            let parents_selected = entry.transaction.inputs.iter().all(|input| {
                !self
                    .entries
                    .contains_key(&input.previous_output.transaction_id)
                    || selected_ids.contains(&input.previous_output.transaction_id)
            });
            if !parents_selected {
                continue;
            }
            if let Some(next) = used.checked_add(entry.encoded_size) {
                if next <= max_bytes {
                    used = next;
                    selected_ids.insert(entry.transaction_id);
                    selected.push(entry);
                }
            }
        }
        selected
    }

    pub fn revalidate(&mut self, chainstate: &NodeChainstate) -> Vec<[u8; 32]> {
        let candidates: Vec<Transaction> = self
            .entries
            .values()
            .map(|entry| entry.transaction.clone())
            .collect();
        let mut refreshed = Self {
            limits: self.limits,
            entries: BTreeMap::new(),
            spent: BTreeSet::new(),
            total_bytes: 0,
            active_tip: Some(chainstate.active_tip().hash),
        };
        let mut pending = candidates;
        let mut dropped = Vec::new();
        loop {
            let mut retry = Vec::new();
            let mut progress = false;
            for transaction in pending {
                match refreshed.admit(chainstate, transaction.clone()) {
                    Ok(_) => progress = true,
                    Err(_) => retry.push(transaction),
                }
            }
            if !progress {
                for transaction in retry {
                    if let Ok(txid) = transaction_id(
                        &transaction,
                        chainstate.validation_params().transaction_limits,
                    ) {
                        dropped.push(txid);
                    }
                }
                break;
            }
            pending = retry;
        }
        dropped.sort();
        *self = refreshed;
        dropped
    }

    pub fn reconcile_reorganization(
        &mut self,
        chainstate: &NodeChainstate,
        disconnected_transactions: impl IntoIterator<Item = Transaction>,
    ) -> Vec<[u8; 32]> {
        let mut refreshed = Self {
            limits: self.limits,
            entries: BTreeMap::new(),
            spent: BTreeSet::new(),
            total_bytes: 0,
            active_tip: Some(chainstate.active_tip().hash),
        };
        let candidates = self
            .entries
            .values()
            .map(|entry| entry.transaction.clone())
            .chain(disconnected_transactions);
        let mut seen = BTreeSet::new();
        let mut pending = Vec::new();
        for transaction in candidates {
            if let Ok(txid) = transaction_id(
                &transaction,
                chainstate.validation_params().transaction_limits,
            ) {
                if seen.insert(txid) {
                    pending.push((txid, transaction));
                }
            }
        }
        let mut dropped = Vec::new();
        loop {
            let mut retry = Vec::new();
            let mut progress = false;
            for (txid, transaction) in pending {
                match refreshed.admit(chainstate, transaction.clone()) {
                    Ok(_) => progress = true,
                    Err(_) => retry.push((txid, transaction)),
                }
            }
            if !progress {
                dropped.extend(retry.into_iter().map(|(txid, _)| txid));
                break;
            }
            pending = retry;
        }
        dropped.sort();
        *self = refreshed;
        dropped
    }
}
