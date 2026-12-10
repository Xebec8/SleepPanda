//! Node-side checks for miner-submitted header candidates.
//!
//! This validates that a candidate belongs to the currently issued work
//! snapshot, changes only the nonce, stays within its assigned nonce budget,
//! and carries a correct RandomX digest meeting the assigned target. It is
//! not full block validation: a node must still validate the block body,
//! transactions, timestamps, parent, expected difficulty, and chain state.

use crate::pow::Hash256;
use crate::pow_engine::{check_header_pow, PowEngine};
use crate::work_protocol::{CandidateBlock, MiningWork};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateValidationError {
    StaleJob,
    EmptyAttemptBudget,
    NonceOutsideAssignedRange,
    HeaderTemplateMismatch,
    DigestMismatch,
    InsufficientProofOfWork,
    ProofOfWorkEngineFailure,
}

/// Independently validate a candidate against the exact work snapshot issued
/// by the node. The work snapshot itself must have been built from validated
/// consensus state; never accept miner-provided work as the authority.
pub fn validate_candidate<E: PowEngine>(
    engine: &E,
    issued_work: &MiningWork,
    candidate: &CandidateBlock,
) -> Result<Hash256, CandidateValidationError> {
    if candidate.job_id != issued_work.job_id {
        return Err(CandidateValidationError::StaleJob);
    }
    if issued_work.max_attempts == 0 {
        return Err(CandidateValidationError::EmptyAttemptBudget);
    }

    let nonce_offset = candidate
        .header
        .nonce
        .checked_sub(issued_work.header.nonce)
        .ok_or(CandidateValidationError::NonceOutsideAssignedRange)?;
    if nonce_offset >= issued_work.max_attempts {
        return Err(CandidateValidationError::NonceOutsideAssignedRange);
    }

    let mut expected_header = issued_work.header.clone();
    expected_header.nonce = candidate.header.nonce;
    if candidate.header != expected_header {
        return Err(CandidateValidationError::HeaderTemplateMismatch);
    }

    let check = check_header_pow(
        engine,
        &issued_work.key,
        &candidate.header,
        &issued_work.pow_limit,
    )
    .map_err(|_| CandidateValidationError::ProofOfWorkEngineFailure)?;

    if check.digest != candidate.digest {
        return Err(CandidateValidationError::DigestMismatch);
    }
    if !check.meets_target {
        return Err(CandidateValidationError::InsufficientProofOfWork);
    }

    Ok(check.digest)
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

    fn work() -> MiningWork {
        MiningWork {
            job_id: 7,
            key: b"epoch-key".to_vec(),
            header: BlockHeader {
                version: 1,
                previous_block_hash: [1; 32],
                transaction_merkle_root: [2; 32],
                timestamp: 1_700_000_000,
                target: [0x20; 32],
                nonce: 100,
            },
            pow_limit: [0xff; 32],
            max_attempts: 8,
        }
    }

    fn candidate(work: &MiningWork, nonce: u64, digest: Hash256) -> CandidateBlock {
        let mut header = work.header.clone();
        header.nonce = nonce;
        CandidateBlock {
            job_id: work.job_id,
            header,
            digest,
        }
    }

    #[test]
    fn accepts_candidate_in_assigned_range_after_recomputing_digest() {
        let issued = work();
        let digest = [0x10; 32];
        let submitted = candidate(&issued, 107, digest);
        assert_eq!(
            validate_candidate(&FixedDigest(digest), &issued, &submitted),
            Ok(digest)
        );
    }

    #[test]
    fn rejects_candidate_from_old_job() {
        let issued = work();
        let mut submitted = candidate(&issued, 100, [0x10; 32]);
        submitted.job_id += 1;
        assert_eq!(
            validate_candidate(&FixedDigest([0x10; 32]), &issued, &submitted),
            Err(CandidateValidationError::StaleJob)
        );
    }

    #[test]
    fn rejects_nonce_outside_assigned_range() {
        let issued = work();
        let submitted = candidate(&issued, 108, [0x10; 32]);
        assert_eq!(
            validate_candidate(&FixedDigest([0x10; 32]), &issued, &submitted),
            Err(CandidateValidationError::NonceOutsideAssignedRange)
        );
    }

    #[test]
    fn rejects_modified_header_template() {
        let issued = work();
        let mut submitted = candidate(&issued, 101, [0x10; 32]);
        submitted.header.timestamp += 1;
        assert_eq!(
            validate_candidate(&FixedDigest([0x10; 32]), &issued, &submitted),
            Err(CandidateValidationError::HeaderTemplateMismatch)
        );
    }

    #[test]
    fn rejects_false_claimed_digest() {
        let issued = work();
        let submitted = candidate(&issued, 100, [0x11; 32]);
        assert_eq!(
            validate_candidate(&FixedDigest([0x10; 32]), &issued, &submitted),
            Err(CandidateValidationError::DigestMismatch)
        );
    }

    #[test]
    fn rejects_digest_that_does_not_meet_target() {
        let issued = work();
        let submitted = candidate(&issued, 100, [0x21; 32]);
        assert_eq!(
            validate_candidate(&FixedDigest([0x21; 32]), &issued, &submitted),
            Err(CandidateValidationError::InsufficientProofOfWork)
        );
    }

    #[test]
    fn rejects_zero_attempt_budget() {
        let mut issued = work();
        issued.max_attempts = 0;
        let submitted = candidate(&issued, 100, [0x10; 32]);
        assert_eq!(
            validate_candidate(&FixedDigest([0x10; 32]), &issued, &submitted),
            Err(CandidateValidationError::EmptyAttemptBudget)
        );
    }
}
