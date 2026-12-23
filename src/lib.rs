//! Deterministic monetary-policy primitive for SleepPanda.
//!
//! This is an early development component, not a complete node or
//! cryptocurrency. Amounts are integer atomic units; floating-point amounts
//! must never be used in consensus calculations.

pub mod approved_profile_recovery;
pub mod block;
pub mod block_index;
pub mod block_recovery;
pub mod block_store;
pub mod block_sync;
pub mod block_transaction_transition;
pub mod block_transactions;
pub mod block_validation;
pub mod candidate_validation;
pub mod chainstate_journal_reader;
pub mod chainstate_transition;
pub mod chainstate_v2_record;
pub mod chainwork;
pub mod coinbase_builder;
pub mod coinbase_maturity;
pub mod difficulty;
pub mod genesis_validation;
pub mod header;
pub mod mempool;
pub mod merkle;
pub mod miner;
pub mod miner_process;
pub mod mining_service;
pub mod mining_template;
pub mod node_chainstate;
pub mod network_profile_limits;
pub mod network_profile_json;
pub mod network_profile_canonical;
pub mod node_config;
pub mod node_data_dir;
pub mod node_resource_budget;
pub mod node_runtime;
pub mod profile_peer_dial;
pub mod node_supervisor;
pub mod p2p_address_book;
pub mod p2p_block_requests;
pub mod p2p_block_service;
pub mod p2p_blocks;
pub mod p2p_getblocks;
pub mod p2p_handshake;
pub mod p2p_manager;
pub mod p2p_message;
pub mod p2p_peer;
pub mod p2p_runtime;
pub mod p2p_session;
pub mod p2p_sync_admission;
pub mod p2p_tcp;
pub mod p2p_transport;
pub mod p2p_tx_requests;
pub mod p2p_write_queue;
pub mod pow;
pub mod pow_engine;
pub mod randomx;
pub mod randomx_config;
pub mod randomx_schedule;
pub mod reorganization;
pub mod reward;
pub mod signature;
pub mod signing;
pub mod spend_validation;
pub mod timestamp;
pub mod transaction;
pub mod transaction_hash;
pub mod utxo;
pub mod utxo_store;
pub mod work_protocol;
pub mod work_registry;

/// Number of atomic units in one SPND.
pub const ATOMIC_UNITS_PER_SPND: u128 = 100_000_000;
/// Hard cap on subsidy issuance: 22,000,000 SPND.
pub const MAX_SUPPLY: u128 = 22_000_000 * ATOMIC_UNITS_PER_SPND;
/// Initial issuance tranche: 3,000,000 SPND.
pub const INITIAL_TRANCHE: u128 = 3_000_000 * ATOMIC_UNITS_PER_SPND;
/// Initial subsidy: 50 SPND per block.
pub const INITIAL_SUBSIDY: u128 = 50 * ATOMIC_UNITS_PER_SPND;
/// Later subsidy: 1 SPND per block.
pub const LATER_SUBSIDY: u128 = 100_000_000;

/// Maximum newly issued subsidy for the next block, given total subsidy already issued.
///
/// The returned amount excludes transaction fees. The caller must validate
/// that the block reward transaction does not exceed this subsidy plus valid
/// fees. `issued` must come from validated chain state, not user input.
/// The final reward is truncated to the exact remaining supply; zero is
/// returned once the hard cap has been reached.
pub const fn subsidy_for_next_block(issued: u128) -> u128 {
    if issued >= MAX_SUPPLY {
        return 0;
    }

    let scheduled = if issued < INITIAL_TRANCHE {
        INITIAL_SUBSIDY
    } else {
        LATER_SUBSIDY
    };

    let remaining = MAX_SUPPLY - issued;
    if scheduled < remaining {
        scheduled
    } else {
        remaining
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_block_has_fifty_spnd_subsidy() {
        assert_eq!(subsidy_for_next_block(0), INITIAL_SUBSIDY);
    }

    #[test]
    fn initial_phase_boundary_is_exact() {
        assert_eq!(
            subsidy_for_next_block(INITIAL_TRANCHE - INITIAL_SUBSIDY),
            INITIAL_SUBSIDY
        );
        assert_eq!(subsidy_for_next_block(INITIAL_TRANCHE), LATER_SUBSIDY);
    }

    #[test]
    fn final_reward_is_capped_to_remaining_supply() {
        assert_eq!(subsidy_for_next_block(MAX_SUPPLY - 1), 1);
        assert_eq!(subsidy_for_next_block(MAX_SUPPLY - 7), 7);
    }

    #[test]
    fn no_subsidy_after_hard_cap() {
        assert_eq!(subsidy_for_next_block(MAX_SUPPLY), 0);
        assert_eq!(subsidy_for_next_block(MAX_SUPPLY + 1), 0);
    }

    #[test]
    fn schedule_never_exceeds_remaining_supply() {
        let samples = [
            0,
            1,
            INITIAL_TRANCHE - 1,
            INITIAL_TRANCHE,
            MAX_SUPPLY - 1,
            MAX_SUPPLY,
            u128::MAX,
        ];
        for issued in samples {
            let reward = subsidy_for_next_block(issued);
            assert!(reward <= MAX_SUPPLY.saturating_sub(issued));
        }
    }
}
