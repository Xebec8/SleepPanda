//! Bounded nonce scanning for prototype proof-of-work mining.
//!
//! This module only searches a supplied header template. It does not build a
//! coinbase transaction, select chain keys, choose the expected target, or
//! submit a block. Those responsibilities belong to the node/miner coordinator.

use crate::header::BlockHeader;
use crate::pow::Hash256;
use crate::pow_engine::{check_header_pow, PowEngine};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use cpu_time::ThreadTime;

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
    /// The elapsed-time budget was reached before the next hash.
    TimeBudgetReached { hashes_attempted: u64 },
    /// The operating system CPU-time clock could not be read.
    CpuTimeUnavailable { hashes_attempted: u64 },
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
        MiningBatchOutcome::Exhausted { .. }
        | MiningBatchOutcome::Cancelled { .. }
        | MiningBatchOutcome::TimeBudgetReached { .. }
        | MiningBatchOutcome::CpuTimeUnavailable { .. } => Ok(None),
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

/// Cancellation-aware nonce scan bounded by hash count and elapsed wall-clock time.
pub fn mine_nonce_range_cancellable_with_elapsed_budget<E: PowEngine>(
    engine: &E,
    key: &[u8],
    template: &BlockHeader,
    pow_limit: &Hash256,
    max_attempts: u64,
    cancel: &AtomicBool,
    elapsed_budget: Duration,
) -> Result<MiningBatchOutcome, E::Error> {
    let started = Instant::now();
    let mut candidate = template.clone();
    let mut hashes_attempted = 0;
    for _ in 0..max_attempts {
        if cancel.load(Ordering::Acquire) {
            return Ok(MiningBatchOutcome::Cancelled { hashes_attempted });
        }
        if started.elapsed() >= elapsed_budget {
            return Ok(MiningBatchOutcome::TimeBudgetReached { hashes_attempted });
        }
        let check = check_header_pow(engine, key, &candidate, pow_limit)?;
        hashes_attempted += 1;
        if check.meets_target {
            return Ok(MiningBatchOutcome::Found(MinedHeader {
                header: candidate, digest: check.digest, hashes_attempted,
            }));
        }
        match candidate.nonce.checked_add(1) {
            Some(next_nonce) => candidate.nonce = next_nonce,
            None => break,
        }
    }
    Ok(MiningBatchOutcome::Exhausted { hashes_attempted })
}

/// Immutable mining work snapshot issued by a coordinator.
#[derive(Clone)]
pub struct MiningJob {
    generation: u64,
    key: Arc<[u8]>,
    template: BlockHeader,
    pow_limit: Hash256,
    cancel: Arc<AtomicBool>,
    next_nonce: Arc<Mutex<Option<u64>>>,
}

impl MiningJob {
    /// Coordinator-local generation number.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Parent block hash committed by this job's header template.
    pub fn parent_hash(&self) -> Hash256 {
        self.template.previous_block_hash
    }

    /// Check that this immutable job was issued for the supplied active
    /// node-owned work snapshot.
    pub fn matches_work(&self, work: &crate::work_protocol::MiningWork) -> bool {
        self.key.as_ref() == work.key
            && self.template == work.header
            && self.pow_limit == work.pow_limit
    }

    /// Scan one bounded batch for this job.
    pub fn scan_batch<E: PowEngine>(
        &self,
        engine: &E,
        max_attempts: u64,
    ) -> Result<MiningBatchOutcome, E::Error> {
        let mut next_nonce = self
            .next_nonce
            .lock()
            .expect("mining nonce cursor mutex poisoned");
        let Some(mut nonce) = *next_nonce else {
            return Ok(MiningBatchOutcome::Exhausted {
                hashes_attempted: 0,
            });
        };
        let mut hashes_attempted = 0;

        for _ in 0..max_attempts {
            if self.cancel.load(Ordering::Acquire) {
                return Ok(MiningBatchOutcome::Cancelled { hashes_attempted });
            }

            let mut candidate = self.template.clone();
            candidate.nonce = nonce;
            let check = check_header_pow(engine, &self.key, &candidate, &self.pow_limit)?;
            hashes_attempted += 1;
            match nonce.checked_add(1) {
                Some(next) => {
                    nonce = next;
                    *next_nonce = Some(next);
                }
                None => *next_nonce = None,
            }
            if check.meets_target {
                return Ok(MiningBatchOutcome::Found(MinedHeader {
                    header: candidate,
                    digest: check.digest,
                    hashes_attempted,
                }));
            }
            if next_nonce.is_none() {
                break;
            }
        }

        Ok(MiningBatchOutcome::Exhausted { hashes_attempted })
    }

    /// Scan one batch bounded by both hash count and elapsed wall-clock time.
    ///
    /// The elapsed-time check happens between hashes; a hash already executing
    /// is not interrupted. This is a wall-clock budget, not a measurement of
    /// CPU time consumed by the worker thread.
    pub fn scan_batch_with_elapsed_budget<E: PowEngine>(
        &self,
        engine: &E,
        max_attempts: u64,
        elapsed_budget: Duration,
    ) -> Result<MiningBatchOutcome, E::Error> {
        let started = Instant::now();
        let mut next_nonce = self
            .next_nonce
            .lock()
            .expect("mining nonce cursor mutex poisoned");
        let Some(mut nonce) = *next_nonce else {
            return Ok(MiningBatchOutcome::Exhausted {
                hashes_attempted: 0,
            });
        };
        let mut hashes_attempted = 0;

        for _ in 0..max_attempts {
            if self.cancel.load(Ordering::Acquire) {
                return Ok(MiningBatchOutcome::Cancelled { hashes_attempted });
            }
            if started.elapsed() >= elapsed_budget {
                return Ok(MiningBatchOutcome::TimeBudgetReached { hashes_attempted });
            }

            let mut candidate = self.template.clone();
            candidate.nonce = nonce;
            let check = check_header_pow(engine, &self.key, &candidate, &self.pow_limit)?;
            hashes_attempted += 1;
            match nonce.checked_add(1) {
                Some(next) => {
                    nonce = next;
                    *next_nonce = Some(next);
                }
                None => *next_nonce = None,
            }
            if check.meets_target {
                return Ok(MiningBatchOutcome::Found(MinedHeader {
                    header: candidate,
                    digest: check.digest,
                    hashes_attempted,
                }));
            }
            if next_nonce.is_none() {
                return Ok(MiningBatchOutcome::Exhausted { hashes_attempted });
            }
        }

        Ok(MiningBatchOutcome::Exhausted { hashes_attempted })
    }

    /// Scan one batch bounded by this mining thread's consumed CPU time.
    ///
    /// The timer is thread-local: peer I/O and other node work do not consume
    /// the miner's budget. Clock failures stop the batch explicitly.
    pub fn scan_batch_with_cpu_budget<E: PowEngine>(
        &self,
        engine: &E,
        max_attempts: u64,
        cpu_budget: Duration,
    ) -> Result<MiningBatchOutcome, E::Error> {
        // A zero budget must stop deterministically, even when the thread CPU
        // clock has coarse resolution and reports no elapsed time yet.
        if cpu_budget.is_zero() {
            return Ok(MiningBatchOutcome::TimeBudgetReached { hashes_attempted: 0 });
        }
        let started = match ThreadTime::try_now() {
            Ok(time) => time,
            Err(_) => return Ok(MiningBatchOutcome::CpuTimeUnavailable { hashes_attempted: 0 }),
        };
        let mut next_nonce = self.next_nonce.lock().expect("mining nonce cursor mutex poisoned");
        let Some(mut nonce) = *next_nonce else {
            return Ok(MiningBatchOutcome::Exhausted { hashes_attempted: 0 });
        };
        let mut hashes_attempted = 0;
        for _ in 0..max_attempts {
            if self.cancel.load(Ordering::Acquire) {
                return Ok(MiningBatchOutcome::Cancelled { hashes_attempted });
            }
            match started.try_elapsed() {
                Ok(elapsed) if elapsed >= cpu_budget => {
                    return Ok(MiningBatchOutcome::TimeBudgetReached { hashes_attempted });
                }
                Ok(_) => {}
                Err(_) => return Ok(MiningBatchOutcome::CpuTimeUnavailable { hashes_attempted }),
            }
            let mut candidate = self.template.clone();
            candidate.nonce = nonce;
            let check = check_header_pow(engine, &self.key, &candidate, &self.pow_limit)?;
            hashes_attempted += 1;
            match nonce.checked_add(1) {
                Some(next) => { nonce = next; *next_nonce = Some(next); }
                None => *next_nonce = None,
            }
            if check.meets_target {
                return Ok(MiningBatchOutcome::Found(MinedHeader {
                    header: candidate, digest: check.digest, hashes_attempted,
                }));
            }
            if next_nonce.is_none() {
                return Ok(MiningBatchOutcome::Exhausted { hashes_attempted });
            }
        }
        Ok(MiningBatchOutcome::Exhausted { hashes_attempted })
    }

    /// Scan using the node's configured mining CPU-time budget.
    ///
    /// The unlimited default retains count-bounded scanning. Finite values
    /// measure CPU consumed by this thread, not elapsed wall-clock time.
    pub fn scan_batch_with_node_config<E: PowEngine>(
        &self,
        engine: &E,
        max_attempts: u64,
        config: &crate::node_config::NodeConfig,
    ) -> Result<MiningBatchOutcome, E::Error> {
        match config.mining_cpu_budget() {
            Some(budget) => self.scan_batch_with_cpu_budget(engine, max_attempts, budget),
            None => self.scan_batch(engine, max_attempts),
        }
    }

    /// Whether the job has consumed the final available u64 nonce.
    ///
    /// A batch can report `Exhausted` simply because its caller-supplied
    /// attempt count was reached. This separate check distinguishes that
    /// ordinary batch boundary from actual nonce-space exhaustion.
    pub fn nonce_space_exhausted(&self) -> bool {
        self.next_nonce
            .lock()
            .map(|next_nonce| next_nonce.is_none())
            .unwrap_or(false)
    }

    /// Whether this job has been superseded or cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MiningCoordinatorError {
    GenerationExhausted,
}

#[derive(Default)]
struct CoordinatorState {
    generation: u64,
    active_cancel: Option<Arc<AtomicBool>>,
}

/// Publishes immutable mining jobs and cancels stale work on replacement.
/// The caller must supply templates and consensus parameters from validated
/// node state; this coordinator does not build or submit blocks.
#[derive(Default)]
pub struct MiningJobCoordinator {
    state: Mutex<CoordinatorState>,
}

impl MiningJobCoordinator {
    /// Publish new work and cancel any previously issued job.
    pub fn start_job(
        &self,
        key: Vec<u8>,
        template: BlockHeader,
        pow_limit: Hash256,
    ) -> Result<MiningJob, MiningCoordinatorError> {
        let mut state = self
            .state
            .lock()
            .expect("mining coordinator mutex poisoned");
        let generation = state
            .generation
            .checked_add(1)
            .ok_or(MiningCoordinatorError::GenerationExhausted)?;
        if let Some(previous) = state.active_cancel.take() {
            previous.store(true, Ordering::Release);
        }

        state.generation = generation;
        let cancel = Arc::new(AtomicBool::new(false));
        state.active_cancel = Some(cancel.clone());

        let next_nonce = template.nonce;
        Ok(MiningJob {
            generation: state.generation,
            key: Arc::from(key),
            template,
            pow_limit,
            cancel,
            next_nonce: Arc::new(Mutex::new(Some(next_nonce))),
        })
    }

    /// Cancel active work, for example during miner shutdown.
    pub fn cancel_active(&self) {
        let mut state = self
            .state
            .lock()
            .expect("mining coordinator mutex poisoned");
        if let Some(active) = state.active_cancel.take() {
            active.store(true, Ordering::Release);
        }
    }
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

        assert_eq!(
            outcome,
            MiningBatchOutcome::Cancelled {
                hashes_attempted: 0
            }
        );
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

        assert_eq!(
            outcome,
            MiningBatchOutcome::Cancelled {
                hashes_attempted: 1
            }
        );
    }

    #[test]
    fn replacing_job_cancels_previous_snapshot() {
        let coordinator = MiningJobCoordinator::default();
        let first = coordinator.start_job(b"key-a".to_vec(), template(0, [1; 32]), [0xff; 32]).unwrap();
        let second = coordinator.start_job(b"key-b".to_vec(), template(0, [1; 32]), [0xff; 32]).unwrap();

        assert!(first.is_cancelled());
        assert!(!second.is_cancelled());
        assert!(second.generation() > first.generation());
    }

    struct RecordingEngine(std::sync::Mutex<Vec<u64>>);

    impl PowEngine for RecordingEngine {
        type Error = Infallible;

        fn hash(&self, _key: &[u8], input: &[u8]) -> Result<Hash256, Self::Error> {
            let nonce = u64::from_le_bytes(input[108..116].try_into().unwrap());
            self.0.lock().unwrap().push(nonce);
            Ok([0xff; 32])
        }
    }

    #[test]
    fn successive_batches_scan_disjoint_nonce_ranges() {
        let coordinator = MiningJobCoordinator::default();
        let job = coordinator.start_job(b"key".to_vec(), template(7, [1; 32]), [0xff; 32]).unwrap();
        let engine = RecordingEngine(std::sync::Mutex::new(Vec::new()));
        let first = job.scan_batch(&engine, 2).unwrap();
        let second = job.scan_batch(&engine, 2).unwrap();

        assert_eq!(
            first,
            MiningBatchOutcome::Exhausted {
                hashes_attempted: 2
            }
        );
        assert_eq!(
            second,
            MiningBatchOutcome::Exhausted {
                hashes_attempted: 2
            }
        );
        assert_eq!(*engine.0.lock().unwrap(), vec![7, 8, 9, 10]);
    }

    #[test]
    fn zero_elapsed_budget_performs_no_hashes_and_preserves_nonce_cursor() {
        let coordinator = MiningJobCoordinator::default();
        let job = coordinator.start_job(b"key".to_vec(), template(7, [1; 32]), [0xff; 32]).unwrap();
        let engine = RecordingEngine(std::sync::Mutex::new(Vec::new()));

        let outcome = job
            .scan_batch_with_elapsed_budget(&engine, 10, Duration::ZERO)
            .unwrap();

        assert_eq!(
            outcome,
            MiningBatchOutcome::TimeBudgetReached {
                hashes_attempted: 0
            }
        );
        assert!(engine.0.lock().unwrap().is_empty());
        assert_eq!(
            job.scan_batch(&engine, 1).unwrap(),
            MiningBatchOutcome::Exhausted {
                hashes_attempted: 1
            }
        );
        assert_eq!(*engine.0.lock().unwrap(), vec![7]);
    }

    #[test]
    fn configured_mining_budget_is_applied_by_job_scan_entry_point() {
        let coordinator = MiningJobCoordinator::default();
        let job = coordinator.start_job(b"key".to_vec(), template(7, [1; 32]), [0xff; 32]).unwrap();
        let engine = RecordingEngine(std::sync::Mutex::new(Vec::new()));
        let config = crate::node_config::NodeConfig::from_args([
            "--max-mining-cpu-millis", "0",
        ]).unwrap();

        let outcome = job
            .scan_batch_with_node_config(&engine, 10, &config)
            .unwrap();

        assert_eq!(
            outcome,
            MiningBatchOutcome::TimeBudgetReached {
                hashes_attempted: 0
            }
        );
        assert!(engine.0.lock().unwrap().is_empty());
    }

    #[test]
    fn cancelled_job_does_not_hash_or_return_a_solution() {
        let coordinator = MiningJobCoordinator::default();
        let first = coordinator.start_job(b"key-a".to_vec(), template(0, [0xff; 32]), [0xff; 32]).unwrap();
        let _second = coordinator.start_job(b"key-b".to_vec(), template(0, [0xff; 32]), [0xff; 32]).unwrap();

        let outcome = first.scan_batch(&ConstantDigest([0; 32]), 100).unwrap();
        assert_eq!(
            outcome,
            MiningBatchOutcome::Cancelled {
                hashes_attempted: 0
            }
        );
    }

    #[test]
    fn generation_exhaustion_does_not_replace_or_cancel_active_job() {
        let coordinator = MiningJobCoordinator::default();
        let active = coordinator
            .start_job(b"key".to_vec(), template(0, [1; 32]), [0xff; 32])
            .unwrap();
        coordinator.state.lock().unwrap().generation = u64::MAX;

        assert!(matches!(
            coordinator.start_job(b"next".to_vec(), template(0, [1; 32]), [0xff; 32]),
            Err(MiningCoordinatorError::GenerationExhausted)
        ));
        assert!(!active.is_cancelled());
    }

    #[test]
    fn shutdown_cancels_active_job() {
        let coordinator = MiningJobCoordinator::default();
        let job = coordinator.start_job(b"key".to_vec(), template(0, [1; 32]), [0xff; 32]).unwrap();
        coordinator.cancel_active();
        assert!(job.is_cancelled());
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


#[cfg(test)]
mod nonce_space_exhaustion_tests {
    use super::{MinedHeader, MiningBatchOutcome, MiningJobCoordinator};
    use crate::header::BlockHeader;
    use crate::pow::Hash256;
    use crate::pow_engine::PowEngine;
    use std::convert::Infallible;
    use std::time::Duration;

    struct ConstantDigest(Hash256);

    impl PowEngine for ConstantDigest {
        type Error = Infallible;

        fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<Hash256, Self::Error> {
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

    struct AlwaysMiss;

    impl PowEngine for AlwaysMiss {
        type Error = Infallible;

        fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<Hash256, Self::Error> {
            Ok([0xff; 32])
        }
    }

    fn template(nonce: u64) -> BlockHeader {
        BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [2; 32],
            timestamp: 1_700_000_000,
            target: [0; 32],
            nonce,
        }
    }

    #[test]
    fn distinguishes_batch_limit_from_actual_nonce_space_exhaustion() {
        let coordinator = MiningJobCoordinator::default();
        let ordinary_batch = coordinator
            .start_job(b"key".to_vec(), template(10), [0xff; 32])
            .unwrap();
        assert_eq!(
            ordinary_batch.scan_batch(&AlwaysMiss, 1).unwrap(),
            MiningBatchOutcome::Exhausted { hashes_attempted: 1 }
        );
        assert!(!ordinary_batch.nonce_space_exhausted());

        let final_nonce = coordinator
            .start_job(b"key".to_vec(), template(u64::MAX), [0xff; 32])
            .unwrap();
        assert_eq!(
            final_nonce.scan_batch(&AlwaysMiss, 1).unwrap(),
            MiningBatchOutcome::Exhausted { hashes_attempted: 1 }
        );
        assert!(final_nonce.nonce_space_exhausted());
    }
    #[test]
    fn zero_cpu_budget_stops_before_hash_and_preserves_nonce_for_resume() {
        let coordinator = MiningJobCoordinator::default();
        let mut resumable_template = template(4);
        // A zero digest must be strictly below the target to count as valid.
        resumable_template.target = [1; 32];
        let job = coordinator
            .start_job(b"key".to_vec(), resumable_template, [0xff; 32])
            .unwrap();

        let stopped = job
            .scan_batch_with_cpu_budget(&ConstantDigest([0xff; 32]), 10, Duration::ZERO)
            .unwrap();
        assert_eq!(
            stopped,
            MiningBatchOutcome::TimeBudgetReached { hashes_attempted: 0 }
        );

        let resumed = job
            .scan_batch(&SucceedsAtNonce(4), 1)
            .unwrap();
        assert!(matches!(
            resumed,
            MiningBatchOutcome::Found(MinedHeader { header, hashes_attempted: 1, .. })
                if header.nonce == 4
        ));
    }

}
