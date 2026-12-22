//! Convert reviewed network-profile resource ceilings into runtime limits.
//!
//! This module deliberately handles resource ceilings only. It does not load,
//! authenticate, or approve a network profile; callers must obtain these
//! values from a separately validated profile before constructing a node.

use crate::block::{BlockEncodingError, BlockEncodingLimits};
use crate::block_validation::BlockValidationParams;
use crate::header::BLOCK_HEADER_SIZE;
use crate::transaction_hash::TransactionEncodingLimits;

/// Resource ceilings represented by the network profile (unsigned integers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileResourceLimits {
    pub max_block_bytes: u64,
    pub max_transaction_bytes: u64,
    pub max_transactions_per_block: u64,
    pub max_inputs_per_transaction: u64,
    pub max_outputs_per_transaction: u64,
    pub max_coinbase_transaction_bytes: u64,
    pub max_locking_script_bytes: u64,
    pub max_unlocking_data_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileResourceLimitError {
    ValueDoesNotFitPlatform,
    ZeroLimit,
    CoinbaseExceedsTransactionLimit,
    ComponentLimitExceedsTransactionLimit,
    BlockCannotContainMaximumTransaction,
}

impl ProfileResourceLimits {
    /// Build bounded block and transaction encoders without changing consensus
    /// parameters such as the PoW limit or difficulty schedule.
    pub fn runtime_limits(
        self,
    ) -> Result<(BlockEncodingLimits, TransactionEncodingLimits), ProfileResourceLimitError> {
        let to_usize = |value: u64| {
            usize::try_from(value)
                .map_err(|_| ProfileResourceLimitError::ValueDoesNotFitPlatform)
        };
        let block_bytes = to_usize(self.max_block_bytes)?;
        let transaction_bytes = to_usize(self.max_transaction_bytes)?;
        let transactions = to_usize(self.max_transactions_per_block)?;
        let inputs = to_usize(self.max_inputs_per_transaction)?;
        let outputs = to_usize(self.max_outputs_per_transaction)?;
        let coinbase_bytes = to_usize(self.max_coinbase_transaction_bytes)?;
        let locking_script = to_usize(self.max_locking_script_bytes)?;
        let unlocking_data = to_usize(self.max_unlocking_data_bytes)?;

        if block_bytes == 0 || transaction_bytes == 0 || transactions == 0
            || inputs == 0 || outputs == 0 || coinbase_bytes == 0
            || locking_script == 0 || unlocking_data == 0
        {
            return Err(ProfileResourceLimitError::ZeroLimit);
        }
        if coinbase_bytes > transaction_bytes {
            return Err(ProfileResourceLimitError::CoinbaseExceedsTransactionLimit);
        }
        if locking_script > transaction_bytes || unlocking_data > transaction_bytes {
            return Err(ProfileResourceLimitError::ComponentLimitExceedsTransactionLimit);
        }
        let minimum_block = BLOCK_HEADER_SIZE
            .checked_add(4)
            .and_then(|n| n.checked_add(4))
            .and_then(|n| n.checked_add(transaction_bytes))
            .ok_or(ProfileResourceLimitError::BlockCannotContainMaximumTransaction)?;
        if block_bytes < minimum_block {
            return Err(ProfileResourceLimitError::BlockCannotContainMaximumTransaction);
        }

        Ok((
            BlockEncodingLimits {
                max_block_bytes: block_bytes,
                max_transactions: transactions,
                max_transaction_bytes: transaction_bytes,
            },
            TransactionEncodingLimits {
                max_encoded_bytes: transaction_bytes,
                max_inputs: inputs,
                max_outputs: outputs,
                max_locking_script_bytes: locking_script,
                max_unlocking_data_bytes: unlocking_data,
            },
        ))
    }

    /// Apply profile-derived transaction and coinbase ceilings while
    /// preserving the caller's independently supplied consensus parameters.
    pub fn apply_to_validation_params(
        self,
        params: &mut BlockValidationParams,
    ) -> Result<(), ProfileResourceLimitError> {
        let (_, transaction_limits) = self.runtime_limits()?;
        params.transaction_limits = transaction_limits;
        params.max_coinbase_transaction_bytes = usize::try_from(self.max_coinbase_transaction_bytes)
            .map_err(|_| ProfileResourceLimitError::ValueDoesNotFitPlatform)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regtest_limits() -> ProfileResourceLimits {
        ProfileResourceLimits {
            max_block_bytes: 1_048_576,
            max_transaction_bytes: 262_144,
            max_transactions_per_block: 1_000,
            max_inputs_per_transaction: 1_000,
            max_outputs_per_transaction: 1_000,
            max_coinbase_transaction_bytes: 16_384,
            max_locking_script_bytes: 48,
            max_unlocking_data_bytes: 64,
        }
    }

    #[test]
    fn maps_profile_resource_ceilings_to_runtime_limits() {
        let (block, transaction) = regtest_limits().runtime_limits().unwrap();
        assert_eq!(block.max_block_bytes, 1_048_576);
        assert_eq!(block.max_transaction_bytes, 262_144);
        assert_eq!(block.max_transactions, 1_000);
        assert_eq!(transaction.max_encoded_bytes, 262_144);
        assert_eq!(transaction.max_inputs, 1_000);
        assert_eq!(transaction.max_outputs, 1_000);
        assert_eq!(transaction.max_locking_script_bytes, 48);
        assert_eq!(transaction.max_unlocking_data_bytes, 64);
    }

    #[test]
    fn rejects_coinbase_ceiling_above_transaction_ceiling() {
        let mut limits = regtest_limits();
        limits.max_coinbase_transaction_bytes = limits.max_transaction_bytes + 1;
        assert_eq!(
            limits.runtime_limits(),
            Err(ProfileResourceLimitError::CoinbaseExceedsTransactionLimit)
        );
    }

    #[test]
    fn rejects_block_that_cannot_contain_maximum_transaction() {
        let mut limits = regtest_limits();
        limits.max_block_bytes = 100;
        assert_eq!(
            limits.runtime_limits(),
            Err(ProfileResourceLimitError::BlockCannotContainMaximumTransaction)
        );
    }

    #[test]
    fn applies_only_resource_fields_to_validation_params() {
        let mut params = BlockValidationParams {
            network_pow_limit: [0x42; 32],
            retarget_interval: 2016,
            target_timespan_seconds: 120_960,
            max_timespan_factor: 4,
            max_coinbase_transaction_bytes: 1,
            transaction_limits: TransactionEncodingLimits {
                max_encoded_bytes: 1,
                max_inputs: 1,
                max_outputs: 1,
                max_locking_script_bytes: 1,
                max_unlocking_data_bytes: 1,
            },
        };
        regtest_limits().apply_to_validation_params(&mut params).unwrap();
        assert_eq!(params.network_pow_limit, [0x42; 32]);
        assert_eq!(params.retarget_interval, 2016);
        assert_eq!(params.max_coinbase_transaction_bytes, 16_384);
        assert_eq!(params.transaction_limits.max_encoded_bytes, 262_144);
    }
}
