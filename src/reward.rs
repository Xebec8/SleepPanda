//! Fee-aware block reward validation built on the monetary subsidy schedule.
//!
//! This module does not construct a coinbase transaction. It defines the
//! consensus limit that a future reward transaction must obey: newly issued
//! subsidy plus fees from valid transactions in the block.

use crate::{subsidy_for_next_block, ATOMIC_UNITS_PER_SPND, MAX_SUPPLY};

/// Maximum value a block's reward transaction may create, including fees.
pub fn maximum_block_reward(issued_subsidy: u128, valid_fees: u128) -> Result<u128, RewardError> {
    subsidy_for_next_block(issued_subsidy)
        .checked_add(valid_fees)
        .ok_or(RewardError::AmountOverflow)
}

/// Validate a claimed reward transaction total against subsidy and fees.
///
/// Fees are already-existing coins transferred from transaction inputs; they
/// do not count toward the lifetime subsidy cap. The caller must calculate
/// `valid_fees` from fully validated transactions, never from a miner claim.
pub fn validate_reward_claim(
    issued_subsidy: u128,
    valid_fees: u128,
    claimed_reward: u128,
) -> Result<(), RewardError> {
    let maximum = maximum_block_reward(issued_subsidy, valid_fees)?;
    if claimed_reward > maximum {
        return Err(RewardError::RewardExceedsMaximum {
            claimed: claimed_reward,
            maximum,
        });
    }
    Ok(())
}

/// Failure while validating a block reward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewardError {
    /// Subsidy plus fees cannot be represented by the consensus amount type.
    AmountOverflow,
    /// Reward transaction creates more value than subsidy plus valid fees.
    RewardExceedsMaximum { claimed: u128, maximum: u128 },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reward_can_include_subsidy_and_valid_fees() {
        let subsidy = 50 * ATOMIC_UNITS_PER_SPND;
        let fees = 125_000;
        let maximum = maximum_block_reward(0, fees).unwrap();
        assert_eq!(maximum, subsidy + fees);
        assert_eq!(validate_reward_claim(0, fees, maximum), Ok(()));
    }

    #[test]
    fn rejects_reward_one_atomic_unit_over_limit() {
        let fees = 10;
        let maximum = maximum_block_reward(0, fees).unwrap();
        assert_eq!(
            validate_reward_claim(0, fees, maximum + 1),
            Err(RewardError::RewardExceedsMaximum {
                claimed: maximum + 1,
                maximum
            })
        );
    }

    #[test]
    fn fees_remain_collectible_after_subsidy_cap() {
        assert_eq!(maximum_block_reward(MAX_SUPPLY, 77).unwrap(), 77);
        assert_eq!(validate_reward_claim(MAX_SUPPLY, 77, 77), Ok(()));
        assert!(validate_reward_claim(MAX_SUPPLY, 77, 78).is_err());
    }

    #[test]
    fn final_truncated_subsidy_can_still_include_fees() {
        let issued = MAX_SUPPLY - 3;
        let fees = 9;
        assert_eq!(maximum_block_reward(issued, fees).unwrap(), 12);
        assert_eq!(validate_reward_claim(issued, fees, 12), Ok(()));
    }

    #[test]
    fn rejects_amount_overflow() {
        assert_eq!(
            maximum_block_reward(0, u128::MAX),
            Err(RewardError::AmountOverflow)
        );
    }

    #[test]
    fn accepts_zero_reward_when_no_subsidy_or_fees() {
        assert_eq!(maximum_block_reward(MAX_SUPPLY, 0), Ok(0));
        assert_eq!(validate_reward_claim(MAX_SUPPLY, 0, 0), Ok(()));
    }
}
