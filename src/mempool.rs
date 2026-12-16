//! Bounded, active-chain-backed transaction pool for mining assembly.
//!
//! This first version deliberately admits only transactions whose inputs are
//! present in the active chain UTXO set. Unconfirmed-parent packages are not
//! supported. Fees are derived by applying each transaction to a private UTXO
//! clone after structure, encoding, signature, and coinbase-maturity checks.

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
        let mut staged = chainstate.utxos().clone();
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

    /// Return fee-rate-descending, deterministic transactions fitting the
    /// caller's byte budget. Ties are broken by canonical transaction ID.
    pub fn select(&self, max_bytes: usize) -> Vec<MempoolEntry> {
        let mut entries: Vec<MempoolEntry> = self.entries.values().cloned().collect();
        entries.sort_by(|a, b| {
            let left = u128::from(a.fee) * b.encoded_size as u128;
            let right = u128::from(b.fee) * a.encoded_size as u128;
            right
                .cmp(&left)
                .then_with(|| a.transaction_id.cmp(&b.transaction_id))
        });
        let mut selected = Vec::new();
        let mut used = 0usize;
        for entry in entries {
            if let Some(next) = used.checked_add(entry.encoded_size) {
                if next <= max_bytes {
                    used = next;
                    selected.push(entry);
                }
            }
        }
        selected
    }

    /// Revalidate every entry against the latest active chain state.
    ///
    /// Transactions that were confirmed, became invalid, or conflict with the
    /// new UTXO set are dropped. Remaining transactions are re-admitted through
    /// the normal validation path, which refreshes their derived fees and binds
    /// the pool to the new active tip. The returned IDs are in deterministic
    /// transaction-ID order. Unconfirmed-parent packages remain unsupported.
    pub fn revalidate(&mut self, chainstate: &NodeChainstate) -> Vec<[u8; 32]> {
        let mut refreshed = Self {
            limits: self.limits,
            entries: BTreeMap::new(),
            spent: BTreeSet::new(),
            total_bytes: 0,
            active_tip: None,
        };
        // Bind even an empty refreshed pool to the new chain tip. Otherwise
        // removing the final stale/confirmed entry would leave the pool
        // unbound and allow callers to mistake it for a fresh pool.
        refreshed.active_tip = Some(chainstate.active_tip().hash);
        let mut dropped = Vec::new();

        for entry in self.entries.values() {
            let txid = entry.transaction_id;
            if refreshed
                .admit(chainstate, entry.transaction.clone())
                .is_err()
            {
                dropped.push(txid);
            }
        }

        *self = refreshed;
        dropped
    }

    /// Rebuild the pool after a successful chain reorganization.
    /// Existing entries are reconsidered first, followed by non-coinbase
    /// transactions from disconnected blocks in caller-provided block order.
    /// Every candidate is validated against the new active UTXO set. Packages
    /// with unconfirmed parents remain unsupported.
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
        let mut dropped = Vec::new();
        let mut seen = BTreeSet::new();
        let candidates = self
            .entries
            .values()
            .map(|entry| entry.transaction.clone())
            .chain(disconnected_transactions);

        for transaction in candidates {
            let txid = match transaction_id(
                &transaction,
                chainstate.validation_params().transaction_limits,
            ) {
                Ok(txid) => txid,
                Err(_) => continue,
            };
            if !seen.insert(txid) {
                continue;
            }
            if refreshed.admit(chainstate, transaction).is_err() {
                dropped.push(txid);
            }
        }
        *self = refreshed;
        dropped
    }

    /// Remove entries included in a connected block. Other entries are retained
    /// for now; callers should rebuild/revalidate the pool after chain changes.
    pub fn remove_confirmed(&mut self, confirmed: &[[u8; 32]]) {
        for txid in confirmed {
            if let Some(entry) = self.entries.remove(txid) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.encoded_size);
                for input in &entry.transaction.inputs {
                    self.spent.remove(&input.previous_output);
                }
            }
        }
    }

    /// Clear the pool after a reorganization or when its chain snapshot is stale.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.spent.clear();
        self.total_bytes = 0;
        self.active_tip = None;
    }
}
