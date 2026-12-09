//! Bounded nonce scanning for prototype proof-of-work mining.
//!
//! This module only searches a supplied header template. It does not build a
//! coinbase transaction, select chain keys, choose the expected target, or
//! submit a block. Those responsibilities belong to the node/miner coordinator.

use crate::header::BlockHeader;
use crate::pow::Hash256;
use crate::pow_engine::{check_header_pow, PowEngine};
use std::sync::atomic::{AtomicBool, Ordering};

/// A header whose proof of work meets its embedded target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinedHeader {
    /// Header with the successful nonce.
    pub header: BlockHeader,
    /// Proof-of-work digest for the serialized header.
    pub digest: Hash256,
    /// Number of nonce values evaluated, including the successful one.
    pub hashes_attempted: u64,
}

/// Result of one bounded mining batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MiningBatchOutcome {
    /// A header whose proof of work meets its embedded target.
    Found(MinedHeader),
    /// The nonce range was exhausted without finding a valid proof.
    Exhausted { hashes_attempted: u64 },
    /// A cancellation signal was observed before the next hash.
    Cancelled { hashes_attempted: u64 },
}

/// Scan at most `max_attempts` consecutive nonces, beginning at the header's
/// current nonce. Returns `None` when the range contains no valid proof.
///
/// The caller must supply a template whose parent, timestamp, transaction
/// root, key, and target have already been derived from valid chain state.
/// The target is checked against `pow_limit` by the shared PoW validator.
pub fn mine_nonce_range<E: PowEngine>(
    engine: &E,
    key: &[u8],
    template: &BlockHeader,
    pow_limit: &Hash256,
    max_attempts: u64,
) -> Result<Option<MinedHeader>, E::Error> {
    let cancel = AtomicBool::new(false);
    match mine_nonce_range_cancellable(engine, key, template, pow_limit, max_attempts, &cancel)? {
        MiningBatchOutcome::Found(mined) => Ok(Some(mined)),
        MiningBatchOutcome::Exhausted { .. } | MiningBatchOutcome::Cancelled { .. } => Ok(None),
    }
}

/// Cancellation-aware bounded nonce scan.
///
/// Check `cancel` between hashes so a coordinator can stop stale work after a
/// new tip arrives or a worker is shutting down. Cancellation does not interrupt
/// a hash already executing inside the PoW engine.
pub fn mine_nonce_range_cancellable<E: PowEngine>(
    engine: &E,
    key: &[u8],
    template: &BlockHeader,
    pow_limit: &Hash256,
    max_attempts: u64,
    cancel: &AtomicBool,
) -> Result<MiningBatchOutcome, E::Error> {
    let mut candidate = template.clone();
    let mut hashes_attempted = 0;

    for _ in 0..max_attempts {
        if cancel.load(Ordering::Acquire) {
            return Ok(MiningBatchOutcome::Cancelled { hashes_attempted });
        }

        let check = check_header_pow(engine, key, &candidate, pow_limit)?;
        hashes_attempted += 1;
        if check.meets_target {
            return Ok(MiningBatchOutcome::Found(MinedHeader {
                header: candidate,
                digest: check.digest,
                hashes_attempted,
            }));
        }

        match candidate.nonce.checked_add(1) {
            Some(next_nonce) => candidate.nonce = next_nonce,
            None => break,
        }
    }

    Ok(MiningBatchOutcome::Exhausted { hashes_attempted })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    struct ConstantDigest(Hash256);

    impl PowEngine for ConstantDigest {
        type Error = Infallible;

        fn hash(&self, _key: &[u8], input: &[u8]) -> Result<Hash256, Self::Error> {
            assert_eq!(input.len(), crate::header::BLOCK_HEADER_SIZE);
            Ok(self.0)
        }
    }


    struct SucceedsAtNonce(u64);

    impl PowEngine for SucceedsAtNonce {
        type Error = Infallible;

        fn hash(&self, _key: &[u8], input: &[u8]) -> Result<Hash256, Self::Error> {
            let nonce = u64::from_le_bytes(input[108..116].try_into().unwrap());
            Ok(if nonce == self.0 { [0; 32] } else { [0xff; 32] })
        }
    }

    fn template(nonce: u64, target: Hash256) -> BlockHeader {
        BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [2; 32],
            timestamp: 1_700_000_000,
            target,
            nonce,
        }
    }

    #[test]
    fn returns_first_valid_nonce_and_attempt_count() {
        let mined = mine_nonce_range(
            &ConstantDigest([0x10; 32]),
            b"key",
            &template(7, [0x10; 32]),
            &[0xff; 32],
            5,
        )
        .unwrap()
        .unwrap();

        assert_eq!(mined.header.nonce, 7);
        assert_eq!(mined.hashes_attempted, 1);
        assert_eq!(mined.digest, [0x10; 32]);
    }


    #[test]
    fn scans_forward_until_a_nonce_meets_target() {
        let mined = mine_nonce_range(
            &SucceedsAtNonce(9),
            b"key",
            &template(7, [1; 32]),
            &[0xff; 32],
            5,
        )
        .unwrap()
        .unwrap();

        assert_eq!(mined.header.nonce, 9);
        assert_eq!(mined.hashes_attempted, 3);
        assert_eq!(mined.digest, [0; 32]);
    }

    #[test]
    fn stops_after_bounded_unsuccessful_range() {
        let mined = mine_nonce_range(
            &ConstantDigest([0xff; 32]),
            b"key",
            &template(7, [0x10; 32]),
            &[0xff; 32],
            3,
        )
        .unwrap();

        assert_eq!(mined, None);
    }

    #[test]
    fn zero_attempt_budget_does_no_work() {
        let mined = mine_nonce_range(
            &ConstantDigest([0; 32]),
            b"key",
            &template(7, [0xff; 32]),
            &[0xff; 32],
            0,
        )
        .unwrap();

        assert_eq!(mined, None);
    }

    #[test]
    fn cancelled_before_batch_performs_no_hashes() {
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let outcome = mine_nonce_range_cancellable(
            &ConstantDigest([0; 32]),
            b"key",
            &template(7, [0xff; 32]),
            &[0xff; 32],
            10,
            &cancel,
        )
        .unwrap();

        assert_eq!(outcome, MiningBatchOutcome::Cancelled { hashes_attempted: 0 });
    }

    struct CancelsAfterHash(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl PowEngine for CancelsAfterHash {
        type Error = Infallible;

        fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<Hash256, Self::Error> {
            self.0.store(true, std::sync::atomic::Ordering::Release);
            Ok([0xff; 32])
        }
    }

    #[test]
    fn cancellation_is_checked_between_hashes() {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let engine = CancelsAfterHash(cancel.clone());
        let outcome = mine_nonce_range_cancellable(
            &engine,
            b"key",
            &template(7, [1; 32]),
            &[0xff; 32],
            10,
            &cancel,
        )
        .unwrap();

        assert_eq!(outcome, MiningBatchOutcome::Cancelled { hashes_attempted: 1 });
    }

    #[test]
    fn does_not_wrap_nonce_space() {
        let mined = mine_nonce_range(
            &ConstantDigest([0xff; 32]),
            b"key",
            &template(u64::MAX, [0; 32]),
            &[0xff; 32],
            2,
        )
        .unwrap();

        assert_eq!(mined, None);
    }
}
