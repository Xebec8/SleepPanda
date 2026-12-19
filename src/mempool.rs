//! Bounded, active-chain-backed transaction pool for mining assembly.
//!
//! Transactions may spend outputs created by already-admitted ancestors. Each
//! admission validates against a private UTXO overlay reconstructed in dependency
//! order, so a failed admission never mutates the pool.

use std::cmp::Ordering;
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

/// Compare non-negative fee rates exactly without overflowing cross-products.
/// Both package sizes must be non-zero.
fn compare_fee_rates(
    left_fee: u128,
    left_size: usize,
    right_fee: u128,
    right_size: usize,
) -> Ordering {
    debug_assert!(left_size > 0);
    debug_assert!(right_size > 0);

    let (mut left_num, mut left_den) = (left_fee, left_size as u128);
    let (mut right_num, mut right_den) = (right_fee, right_size as u128);
    let mut reversed = false;

    loop {
        let left_quotient = left_num / left_den;
        let right_quotient = right_num / right_den;
        if left_quotient != right_quotient {
            let ordering = left_quotient.cmp(&right_quotient);
            return if reversed {
                ordering.reverse()
            } else {
                ordering
            };
        }

        let left_remainder = left_num % left_den;
        let right_remainder = right_num % right_den;
        match (left_remainder, right_remainder) {
            (0, 0) => return Ordering::Equal,
            (0, _) => {
                return if reversed {
                    Ordering::Greater
                } else {
                    Ordering::Less
                };
            }
            (_, 0) => {
                return if reversed {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            _ => {
                (left_num, left_den) = (left_den, left_remainder);
                (right_num, right_den) = (right_den, right_remainder);
                reversed = !reversed;
            }
        }
    }
}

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
    /// Return whether a canonical transaction ID is already in the pool.
    pub fn contains_transaction_id(&self, transaction_id: &[u8; 32]) -> bool {
        self.entries.contains_key(transaction_id)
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

    /// Select the highest-fee-rate ancestor packages that fit the byte budget.
    /// Every selected package is emitted in dependency order; already selected
    /// ancestors are excluded from later package scores and byte accounting.
    pub fn select(&self, max_bytes: usize) -> Vec<MempoolEntry> {
        let mut selected = Vec::new();
        let mut selected_ids = BTreeSet::new();
        let mut used = 0usize;

        loop {
            let mut best: Option<(u128, usize, [u8; 32], Vec<[u8; 32]>)> = None;

            for candidate in self.entries.keys() {
                if selected_ids.contains(candidate) {
                    continue;
                }

                // Collect this candidate and every unselected in-pool ancestor.
                let mut package = BTreeSet::new();
                let mut pending = vec![*candidate];
                while let Some(txid) = pending.pop() {
                    if selected_ids.contains(&txid) || !package.insert(txid) {
                        continue;
                    }
                    let Some(entry) = self.entries.get(&txid) else {
                        continue;
                    };
                    for input in &entry.transaction.inputs {
                        let parent = input.previous_output.transaction_id;
                        if self.entries.contains_key(&parent) && !selected_ids.contains(&parent) {
                            pending.push(parent);
                        }
                    }
                }

                let mut package_fee = 0u128;
                let mut package_size = 0usize;
                let mut valid = true;
                for txid in &package {
                    let entry = &self.entries[txid];
                    let Some(fee) = package_fee.checked_add(u128::from(entry.fee)) else {
                        valid = false;
                        break;
                    };
                    let Some(size) = package_size.checked_add(entry.encoded_size) else {
                        valid = false;
                        break;
                    };
                    package_fee = fee;
                    package_size = size;
                }
                if !valid || package_size == 0 {
                    continue;
                }
                let Some(next_used) = used.checked_add(package_size) else {
                    continue;
                };
                if next_used > max_bytes {
                    continue;
                }

                // Topologically order the package, breaking independent ties by txid.
                let mut remaining = package.clone();
                let mut ordered = Vec::with_capacity(package.len());
                while !remaining.is_empty() {
                    let ready = remaining.iter().find_map(|txid| {
                        let entry = &self.entries[txid];
                        let has_unemitted_parent = entry.transaction.inputs.iter().any(|input| {
                            let parent = input.previous_output.transaction_id;
                            package.contains(&parent) && remaining.contains(&parent)
                        });
                        (!has_unemitted_parent).then_some(*txid)
                    });
                    let Some(txid) = ready else {
                        valid = false;
                        break;
                    };
                    remaining.remove(&txid);
                    ordered.push(txid);
                }
                if !valid {
                    continue;
                }

                let replace = match &best {
                    None => true,
                    Some((best_fee, best_size, best_id, _)) => {
                        let ordering =
                            compare_fee_rates(package_fee, package_size, *best_fee, *best_size);
                        ordering == Ordering::Greater
                            || (ordering == Ordering::Equal && candidate < best_id)
                    }
                };
                if replace {
                    best = Some((package_fee, package_size, *candidate, ordered));
                }
            }

            let Some((_, package_size, _, package)) = best else {
                break;
            };
            used += package_size;
            for txid in package {
                if selected_ids.insert(txid) {
                    selected.push(self.entries[&txid].clone());
                }
            }
        }

        selected
    }

    /// Reconcile the pool after an ordinary active-chain block connection.
    ///
    /// Confirmed transactions are removed first, then all remaining entries are
    /// revalidated against the new chain tip. The returned IDs identify entries
    /// that could not be retained (for example, because their inputs were spent
    /// by the newly connected block or a dependent entry became invalid).
    /// Reconcile after a block connection using the block's transaction bodies.
    ///
    /// This derives transaction IDs using the active network's transaction
    /// encoding limits, avoiding a caller-supplied ID list that could omit or
    /// misidentify confirmed entries. The input should include every transaction
    /// in the connected block (including its coinbase transaction).
    pub fn reconcile_active_block_transactions(
        &mut self,
        chainstate: &NodeChainstate,
        confirmed_transactions: &[Transaction],
    ) -> Result<Vec<[u8; 32]>, TransactionHashError> {
        let limits = chainstate.validation_params().transaction_limits;
        let confirmed_ids = confirmed_transactions
            .iter()
            .map(|transaction| transaction_id(transaction, limits))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(self.reconcile_active_block(chainstate, &confirmed_ids))
    }

    pub fn reconcile_active_block(
        &mut self,
        chainstate: &NodeChainstate,
        confirmed_transaction_ids: &[[u8; 32]],
    ) -> Vec<[u8; 32]> {
        self.remove_confirmed(confirmed_transaction_ids);
        self.revalidate(chainstate)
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

#[cfg(test)]
mod fee_rate_comparison_tests {
    use super::compare_fee_rates;
    use std::cmp::Ordering;

    #[test]
    fn compares_fee_rates_without_cross_product_overflow() {
        let max_fee = u128::MAX;
        let max_size = usize::MAX;

        assert_eq!(
            compare_fee_rates(max_fee, max_size, max_fee - 1, max_size - 1),
            Ordering::Less
        );
        assert_eq!(
            compare_fee_rates(max_fee, max_size, max_fee - 1, max_size),
            Ordering::Greater
        );
        assert_eq!(
            compare_fee_rates(max_fee, max_size, max_fee, max_size),
            Ordering::Equal
        );
    }

    #[test]
    fn compares_integer_and_fractional_rates_exactly() {
        assert_eq!(compare_fee_rates(3, 1, 5, 2), Ordering::Greater);
        assert_eq!(compare_fee_rates(5, 2, 10, 4), Ordering::Equal);
        assert_eq!(compare_fee_rates(1, 3, 1, 2), Ordering::Less);
        assert_eq!(compare_fee_rates(0, 1, 0, 2), Ordering::Equal);
    }

    #[test]
    fn matches_cross_products_for_a_bounded_exhaustive_corpus() {
        for left_fee in 0u128..=20 {
            for left_size in 1usize..=12 {
                for right_fee in 0u128..=20 {
                    for right_size in 1usize..=12 {
                        let expected =
                            (left_fee * right_size as u128).cmp(&(right_fee * left_size as u128));
                        assert_eq!(
                            compare_fee_rates(left_fee, left_size, right_fee, right_size),
                            expected,
                            "fee rates {left_fee}/{left_size} and {right_fee}/{right_size}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod package_selection_tests {
    use super::{Mempool, MempoolEntry, MempoolLimits};
    use crate::transaction::{OutPoint, Transaction, TxInput, TxOutput};

    fn entry(id: u8, parent: Option<u8>, fee: u64, encoded_size: usize) -> MempoolEntry {
        let previous_output = parent
            .map(|parent_id| OutPoint {
                transaction_id: [parent_id; 32],
                output_index: 0,
            })
            .unwrap_or(OutPoint {
                transaction_id: [0xff; 32],
                output_index: 0,
            });
        MempoolEntry {
            transaction: Transaction {
                version: 1,
                inputs: vec![TxInput {
                    previous_output,
                    unlocking_data: vec![],
                    sequence: u32::MAX,
                }],
                outputs: vec![TxOutput {
                    value: 1,
                    locking_script: vec![0x51],
                }],
                lock_time: 0,
            },
            transaction_id: [id; 32],
            authentication_id: [id; 32],
            fee,
            encoded_size,
        }
    }

    fn entry_with_parents(id: u8, parents: &[u8], fee: u64, encoded_size: usize) -> MempoolEntry {
        let mut result = entry(id, None, fee, encoded_size);
        result.transaction.inputs = parents
            .iter()
            .map(|parent_id| TxInput {
                previous_output: OutPoint {
                    transaction_id: [*parent_id; 32],
                    output_index: 0,
                },
                unlocking_data: vec![],
                sequence: u32::MAX,
            })
            .collect();
        result
    }

    fn pool(entries: Vec<MempoolEntry>) -> Mempool {
        let mut pool = Mempool::new(MempoolLimits::new(10, 10_000)).unwrap();
        for entry in entries {
            pool.entries.insert(entry.transaction_id, entry);
        }
        pool
    }

    #[test]
    fn selects_child_only_with_its_ancestor_package() {
        let pool = pool(vec![
            entry(1, None, 1, 100),
            entry(2, Some(1), 100, 100),
            entry(3, None, 40, 100),
        ]);

        let selected = pool.select(200);
        let ids: Vec<u8> = selected
            .iter()
            .map(|entry| entry.transaction_id[0])
            .collect();

        // The parent+child package rate (101/200) beats the independent
        // transaction (40/100), and the child cannot be emitted by itself.
        assert_eq!(ids, vec![1, 2]);
    }

    #[test]
    fn shared_ancestor_is_counted_once_after_first_package_selection() {
        let pool = pool(vec![
            entry(1, None, 1, 100),
            entry(2, Some(1), 100, 100),
            entry(3, Some(1), 50, 100),
        ]);

        let selected = pool.select(300);
        let ids: Vec<u8> = selected
            .iter()
            .map(|entry| entry.transaction_id[0])
            .collect();

        // First select parent+high-fee child. The second child's package then
        // consists only of that child because its shared ancestor is selected.
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn skips_oversized_package_and_selects_smaller_fitting_transaction() {
        let pool = pool(vec![
            entry(1, None, 1, 100),
            entry(2, Some(1), 1_000, 100),
            entry(3, None, 10, 100),
        ]);

        let selected = pool.select(100);
        let ids: Vec<u8> = selected
            .iter()
            .map(|entry| entry.transaction_id[0])
            .collect();

        // The high-rate child requires a 200-byte package and cannot fit.
        // The selector must still consider and include the 100-byte entry.
        assert_eq!(ids, vec![3]);
    }

    #[test]
    fn selects_transitive_ancestor_chain_in_dependency_order() {
        let pool = pool(vec![
            entry(1, None, 1, 100),
            entry(2, Some(1), 2, 100),
            entry(3, Some(2), 1_000, 100),
            entry(4, None, 100, 100),
        ]);

        let selected = pool.select(300);
        let ids: Vec<u8> = selected
            .iter()
            .map(|entry| entry.transaction_id[0])
            .collect();

        // The child's package includes both ancestors, and they must be
        // emitted before the child even though its own fee dominates.
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn selects_all_independent_ancestors_before_multi_parent_child() {
        let pool = pool(vec![
            entry_with_parents(3, &[2, 1], 1_000, 100),
            entry(2, None, 2, 100),
            entry(1, None, 1, 100),
        ]);

        let selected = pool.select(300);
        let ids: Vec<u8> = selected
            .iter()
            .map(|entry| entry.transaction_id[0])
            .collect();

        // Both parents are required, and independent ancestors are emitted
        // deterministically by txid before the child.
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn excludes_previously_selected_parent_from_multi_parent_package() {
        let pool = pool(vec![
            entry_with_parents(3, &[1, 2], 1_000, 100),
            entry(2, None, 1, 100),
            entry(1, None, 10_000, 100),
        ]);

        let selected = pool.select(300);
        let ids: Vec<u8> = selected
            .iter()
            .map(|entry| entry.transaction_id[0])
            .collect();

        // The high-fee first parent is selected alone. The child's remaining
        // package then contains only the second parent and the child.
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn counts_shared_ancestor_once_in_multi_parent_package() {
        let pool = pool(vec![
            entry_with_parents(4, &[2, 3], 1_000, 100),
            entry_with_parents(3, &[1], 3, 100),
            entry_with_parents(2, &[1], 2, 100),
            entry(1, None, 1, 100),
        ]);

        let selected = pool.select(400);
        let ids: Vec<u8> = selected
            .iter()
            .map(|entry| entry.transaction_id[0])
            .collect();

        // Both branches share one root. The root is included and charged
        // once, then both parents precede the child.
        assert_eq!(ids, vec![1, 2, 3, 4]);
    }

    #[test]
    fn breaks_equal_package_fee_rate_ties_by_candidate_txid() {
        let pool = pool(vec![entry(2, None, 10, 100), entry(1, None, 10, 100)]);

        let selected = pool.select(100);
        let ids: Vec<u8> = selected
            .iter()
            .map(|entry| entry.transaction_id[0])
            .collect();

        assert_eq!(ids, vec![1]);
    }
}
