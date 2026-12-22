//! Minimal node-owned registry for the currently active miner work snapshot.
//!
//! The caller is responsible for constructing each snapshot from validated
//! consensus state. This registry enforces monotonic job IDs, replacement,
//! invalidation, and validation against only the active snapshot.

use crate::candidate_validation::{validate_candidate, CandidateValidationError};
use crate::pow::Hash256;
use crate::pow_engine::PowEngine;
use crate::work_protocol::{CandidateBlock, MiningWork};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkRegistryError {
    LockPoisoned,
    JobIdNotIncreasing,
    NoActiveJob,
    InvalidExhaustionReport,
    Candidate(CandidateValidationError),
}

/// Owns the single active work snapshot used for miner candidate checks.
///
/// Do not expose arbitrary snapshot publication to untrusted network peers.
/// The node's consensus/template builder must be the only authority that calls
/// publish after deriving the parent, key, expected target, and header fields.
#[derive(Default)]
struct RegistryState {
    active: Option<MiningWork>,
    last_job_id: Option<u64>,
}

#[derive(Default)]
pub struct NodeWorkRegistry {
    state: Mutex<RegistryState>,
}

impl NodeWorkRegistry {
    /// Publish a new node-built work snapshot, replacing the previous job.
    ///
    /// Job IDs must increase strictly for the lifetime of this registry. A
    /// process restart must therefore restore the sequence or use a fresh
    /// session namespace before accepting remote candidates.
    pub fn publish(&self, work: MiningWork) -> Result<(), WorkRegistryError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| WorkRegistryError::LockPoisoned)?;
        if state
            .last_job_id
            .is_some_and(|last_job_id| work.job_id <= last_job_id)
        {
            return Err(WorkRegistryError::JobIdNotIncreasing);
        }
        state.last_job_id = Some(work.job_id);
        state.active = Some(work);
        Ok(())
    }

    /// Invalidate active work when its parent tip changes or the node shuts down.
    pub fn invalidate(&self) -> Result<(), WorkRegistryError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| WorkRegistryError::LockPoisoned)?;
        state.active = None;
        Ok(())
    }

    /// Return a clone of the active work snapshot for protocol delivery.
    pub fn active_work(&self) -> Result<MiningWork, WorkRegistryError> {
        self.state
            .lock()
            .map_err(|_| WorkRegistryError::LockPoisoned)?
            .active
            .clone()
            .ok_or(WorkRegistryError::NoActiveJob)
    }

    /// Verify that an exhaustion response accounts for the complete active
    /// nonce budget. A worker cannot silently abandon part of its assigned range.
    pub fn validate_exhausted(&self, job_id: u64, attempts: u64) -> Result<(), WorkRegistryError> {
        let state = self
            .state
            .lock()
            .map_err(|_| WorkRegistryError::LockPoisoned)?;
        let work = state
            .active
            .as_ref()
            .ok_or(WorkRegistryError::NoActiveJob)?;
        if work.job_id != job_id {
            return Err(WorkRegistryError::Candidate(
                CandidateValidationError::StaleJob,
            ));
        }
        // A nonce range can end before its attempt budget when it reaches
        // u64::MAX. Require the exact number of nonce values available from
        // this job's starting nonce, rather than always requiring the budget.
        let available_nonces = u128::from(u64::MAX) - u128::from(work.header.nonce) + 1;
        let expected_attempts = u128::from(work.max_attempts).min(available_nonces);
        if u128::from(attempts) != expected_attempts {
            return Err(WorkRegistryError::InvalidExhaustionReport);
        }
        Ok(())
    }

    /// Atomically replace an exhausted job after validating its complete report.
    ///
    /// Template construction may happen before this call; the active-job check
    /// under the registry lock prevents a delayed exhaustion response from
    /// replacing work that has since been superseded.
    pub fn replace_exhausted(
        &self,
        job_id: u64,
        attempts: u64,
        replacement: MiningWork,
    ) -> Result<(), WorkRegistryError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| WorkRegistryError::LockPoisoned)?;
        let active = state
            .active
            .as_ref()
            .ok_or(WorkRegistryError::NoActiveJob)?;
        if active.job_id != job_id {
            return Err(WorkRegistryError::Candidate(
                CandidateValidationError::StaleJob,
            ));
        }
        let available_nonces = u128::from(u64::MAX) - u128::from(active.header.nonce) + 1;
        let expected_attempts = u128::from(active.max_attempts).min(available_nonces);
        if u128::from(attempts) != expected_attempts {
            return Err(WorkRegistryError::InvalidExhaustionReport);
        }
        if replacement.job_id <= state.last_job_id.unwrap_or(job_id) {
            return Err(WorkRegistryError::JobIdNotIncreasing);
        }
        state.last_job_id = Some(replacement.job_id);
        state.active = Some(replacement);
        Ok(())
    }

    /// Atomically advance a partially scanned job without treating it as exhausted.
    ///
    /// The reported range must be non-empty, strictly shorter than the complete
    /// assigned range, and the replacement must preserve the work snapshot while
    /// starting at the first nonce not yet attempted.
    pub fn replace_partial(
        &self,
        job_id: u64,
        attempts: u64,
        replacement: MiningWork,
    ) -> Result<(), WorkRegistryError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| WorkRegistryError::LockPoisoned)?;
        let active = state
            .active
            .as_ref()
            .ok_or(WorkRegistryError::NoActiveJob)?;
        if active.job_id != job_id {
            return Err(WorkRegistryError::Candidate(
                CandidateValidationError::StaleJob,
            ));
        }
        let available_nonces = u128::from(u64::MAX) - u128::from(active.header.nonce) + 1;
        let assigned_nonces = u128::from(active.max_attempts).min(available_nonces);
        if attempts == 0 || u128::from(attempts) >= assigned_nonces {
            return Err(WorkRegistryError::InvalidExhaustionReport);
        }
        let Some(expected_nonce) = active.header.nonce.checked_add(attempts) else {
            return Err(WorkRegistryError::InvalidExhaustionReport);
        };
        if replacement.job_id <= state.last_job_id.unwrap_or(job_id)
            || replacement.header.nonce != expected_nonce
            || replacement.max_attempts != active.max_attempts - attempts
            || replacement.key != active.key
            || replacement.pow_limit != active.pow_limit
            || replacement.header.version != active.header.version
            || replacement.header.previous_block_hash != active.header.previous_block_hash
            || replacement.header.transaction_merkle_root != active.header.transaction_merkle_root
            || replacement.header.timestamp != active.header.timestamp
            || replacement.header.target != active.header.target
        {
            return Err(WorkRegistryError::InvalidExhaustionReport);
        }
        state.last_job_id = Some(replacement.job_id);
        state.active = Some(replacement);
        Ok(())
    }

    /// Validate a miner response only against the node's current snapshot.
    ///
    /// The PoW digest is recomputed locally. This does not validate the block
    /// body or authorize block acceptance.
    pub fn validate<E: PowEngine>(
        &self,
        engine: &E,
        candidate: &CandidateBlock,
    ) -> Result<Hash256, WorkRegistryError> {
        let state = self
            .state
            .lock()
            .map_err(|_| WorkRegistryError::LockPoisoned)?;
        let work = state
            .active
            .as_ref()
            .ok_or(WorkRegistryError::NoActiveJob)?;
        validate_candidate(engine, work, candidate).map_err(WorkRegistryError::Candidate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::BlockHeader;
    use std::convert::Infallible;

    struct FixedDigest(Hash256);

    impl PowEngine for FixedDigest {
        type Error = Infallible;

        fn hash(&self, _key: &[u8], input: &[u8]) -> Result<Hash256, Self::Error> {
            assert_eq!(input.len(), crate::header::BLOCK_HEADER_SIZE);
            Ok(self.0)
        }
    }

    fn work(job_id: u64) -> MiningWork {
        MiningWork {
            job_id,
            key: b"test-key".to_vec(),
            header: BlockHeader {
                version: 1,
                previous_block_hash: [1; 32],
                transaction_merkle_root: [2; 32],
                timestamp: 1_700_000_000,
                target: [0x20; 32],
                nonce: 50,
            },
            pow_limit: [0xff; 32],
            max_attempts: 4,
        }
    }

    fn candidate(work: &MiningWork) -> CandidateBlock {
        CandidateBlock {
            job_id: work.job_id,
            header: work.header.clone(),
            digest: [0x10; 32],
        }
    }

    #[test]
    fn publishes_and_validates_only_active_snapshot() {
        let registry = NodeWorkRegistry::default();
        let issued = work(1);
        registry.publish(issued.clone()).unwrap();
        assert_eq!(
            registry.validate(&FixedDigest([0x10; 32]), &candidate(&issued)),
            Ok([0x10; 32])
        );

        let replacement = work(2);
        registry.publish(replacement.clone()).unwrap();
        assert_eq!(
            registry.validate(&FixedDigest([0x10; 32]), &candidate(&issued)),
            Err(WorkRegistryError::Candidate(
                CandidateValidationError::StaleJob
            ))
        );
        assert_eq!(registry.active_work().unwrap().job_id, replacement.job_id);
    }

    #[test]
    fn rejects_non_increasing_job_ids() {
        let registry = NodeWorkRegistry::default();
        registry.publish(work(10)).unwrap();
        assert_eq!(
            registry.publish(work(10)),
            Err(WorkRegistryError::JobIdNotIncreasing)
        );
        assert_eq!(
            registry.publish(work(9)),
            Err(WorkRegistryError::JobIdNotIncreasing)
        );
    }

    #[test]
    fn invalidation_rejects_all_candidates_until_new_work() {
        let registry = NodeWorkRegistry::default();
        let issued = work(1);
        registry.publish(issued.clone()).unwrap();
        registry.invalidate().unwrap();
        assert_eq!(
            registry.validate(&FixedDigest([0x10; 32]), &candidate(&issued)),
            Err(WorkRegistryError::NoActiveJob)
        );
        assert_eq!(registry.active_work(), Err(WorkRegistryError::NoActiveJob));
        assert_eq!(
            registry.publish(work(1)),
            Err(WorkRegistryError::JobIdNotIncreasing)
        );
    }

    #[test]
    fn exhaustion_report_must_match_active_job_and_full_attempt_budget() {
        let registry = NodeWorkRegistry::default();
        registry.publish(work(7)).unwrap();
        assert_eq!(registry.validate_exhausted(7, 4), Ok(()));
        assert_eq!(
            registry.validate_exhausted(7, 3),
            Err(WorkRegistryError::InvalidExhaustionReport)
        );
        // The final nonce may exhaust the u64 nonce space before the
        // configured attempt budget is consumed.
        let mut boundary_work = work(8);
        boundary_work.header.nonce = u64::MAX - 1;
        boundary_work.max_attempts = 4;
        registry.publish(boundary_work).unwrap();
        assert_eq!(registry.validate_exhausted(8, 2), Ok(()));
        assert_eq!(
            registry.validate_exhausted(8, 4),
            Err(WorkRegistryError::InvalidExhaustionReport)
        );
        assert_eq!(
            registry.validate_exhausted(9, 4),
            Err(WorkRegistryError::Candidate(
                CandidateValidationError::StaleJob
            ))
        );
        registry.invalidate().unwrap();
        assert_eq!(
            registry.validate_exhausted(7, 4),
            Err(WorkRegistryError::NoActiveJob)
        );
    }

    #[test]
    fn exhausted_job_replacement_is_atomic_and_rejects_stale_reports() {
        let registry = NodeWorkRegistry::default();
        registry.publish(work(7)).unwrap();

        assert_eq!(
            registry.replace_exhausted(7, 3, work(8)),
            Err(WorkRegistryError::InvalidExhaustionReport)
        );
        assert_eq!(registry.active_work().unwrap().job_id, 7);

        assert_eq!(
            registry.replace_exhausted(6, 4, work(8)),
            Err(WorkRegistryError::Candidate(
                CandidateValidationError::StaleJob
            ))
        );
        assert_eq!(registry.active_work().unwrap().job_id, 7);

        registry.replace_exhausted(7, 4, work(8)).unwrap();
        assert_eq!(registry.active_work().unwrap().job_id, 8);
        assert_eq!(
            registry.validate_exhausted(7, 4),
            Err(WorkRegistryError::Candidate(
                CandidateValidationError::StaleJob
            ))
        );
    }

    #[test]
    fn partial_replacement_advances_exactly_and_preserves_work_template() {
        let registry = NodeWorkRegistry::default();
        let original = work(7);
        registry.publish(original.clone()).unwrap();
        let mut next = original.clone();
        next.job_id = 8;
        next.header.nonce = 52;
        next.max_attempts = 2;

        registry.replace_partial(7, 2, next).unwrap();
        let active = registry.active_work().unwrap();
        assert_eq!(active.job_id, 8);
        assert_eq!(active.header.nonce, 52);
        assert_eq!(active.max_attempts, 2);
        assert_eq!(
            active.header.transaction_merkle_root,
            original.header.transaction_merkle_root
        );
        assert_eq!(registry.validate_exhausted(8, 2), Ok(()));
    }

    #[test]
    fn partial_replacement_rejects_empty_full_stale_or_misaligned_progress() {
        let registry = NodeWorkRegistry::default();
        registry.publish(work(7)).unwrap();
        let mut next = work(8);
        next.header.nonce = 51;
        next.max_attempts = 3;
        assert_eq!(
            registry.replace_partial(7, 0, next.clone()),
            Err(WorkRegistryError::InvalidExhaustionReport)
        );
        assert_eq!(
            registry.replace_partial(7, 4, next.clone()),
            Err(WorkRegistryError::InvalidExhaustionReport)
        );
        assert_eq!(
            registry.replace_partial(6, 1, next.clone()),
            Err(WorkRegistryError::Candidate(
                CandidateValidationError::StaleJob
            ))
        );
        next.header.nonce = 52;
        next.max_attempts = 2;
        next.pow_limit = [0; 32];
        assert_eq!(
            registry.replace_partial(7, 2, next),
            Err(WorkRegistryError::InvalidExhaustionReport)
        );
        assert_eq!(registry.active_work().unwrap().job_id, 7);
    }

    #[test]
    fn unknown_job_is_rejected() {
        let registry = NodeWorkRegistry::default();
        registry.publish(work(1)).unwrap();
        let unknown = candidate(&work(2));
        assert_eq!(
            registry.validate(&FixedDigest([0x10; 32]), &unknown),
            Err(WorkRegistryError::Candidate(
                CandidateValidationError::StaleJob
            ))
        );
    }
}
