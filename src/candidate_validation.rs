//! Node-side checks for miner-submitted header candidates.
//!
//! This validates that a candidate belongs to the currently issued work
//! snapshot, changes only the nonce, stays within its assigned nonce budget,
//! and carries a correct RandomX digest meeting the assigned target. It is
//! not full block validation: a node must still validate the block body,
//! transactions, timestamps, parent, expected difficulty, and chain state.

use crate::block_index::BranchBlockIndex;
use crate::difficulty::{expected_target_for_candidate_branch, BranchRetargetError};
use crate::header::HeaderTargetError;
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
    HeaderTargetInvalid(HeaderTargetError),
    WorkPowLimitMismatch,
    BranchDifficulty(BranchRetargetError),
}

/// Validate a miner candidate only after checking that the issued header
/// carries the independently derived consensus target. The expected target
/// must be calculated by trusted node code from the candidate's exact parent
/// branch; this function does not derive difficulty history itself.
pub fn validate_candidate_with_expected_target<E: PowEngine>(
    engine: &E,
    issued_work: &MiningWork,
    candidate: &CandidateBlock,
    expected_target: &Hash256,
    network_pow_limit: &Hash256,
) -> Result<Hash256, CandidateValidationError> {
    if issued_work.pow_limit != *network_pow_limit {
        return Err(CandidateValidationError::WorkPowLimitMismatch);
    }

    issued_work
        .header
        .validate_expected_target(expected_target, network_pow_limit)
        .map_err(CandidateValidationError::HeaderTargetInvalid)?;

    validate_candidate(engine, issued_work, candidate)
}

/// Derive the expected target from the exact parent branch, then validate
/// the miner candidate against that target and the node's network PoW limit.
/// The index must contain only blocks already accepted by full validation.
pub fn validate_candidate_for_branch<E: PowEngine>(
    engine: &E,
    issued_work: &MiningWork,
    candidate: &CandidateBlock,
    index: &BranchBlockIndex,
    candidate_height: u64,
    retarget_interval: u64,
    network_pow_limit: &Hash256,
    target_timespan: u64,
    max_timespan_factor: u64,
) -> Result<Hash256, CandidateValidationError> {
    if issued_work.pow_limit != *network_pow_limit {
        return Err(CandidateValidationError::WorkPowLimitMismatch);
    }

    let expected_target = expected_target_for_candidate_branch(
        index,
        &candidate.header.previous_block_hash,
        candidate_height,
        retarget_interval,
        network_pow_limit,
        target_timespan,
        max_timespan_factor,
    )
    .map_err(CandidateValidationError::BranchDifficulty)?;

    validate_candidate_with_expected_target(
        engine,
        issued_work,
        candidate,
        &expected_target,
        network_pow_limit,
    )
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
    fn expected_target_gate_accepts_consensus_target_then_checks_pow() {
        let issued = work();
        let digest = [0x10; 32];
        let submitted = candidate(&issued, 100, digest);
        assert_eq!(
            validate_candidate_with_expected_target(
                &FixedDigest(digest),
                &issued,
                &submitted,
                &[0x20; 32],
                &[0xff; 32],
            ),
            Ok(digest)
        );
    }

    #[test]
    fn expected_target_gate_rejects_miner_selected_target() {
        let issued = work();
        let submitted = candidate(&issued, 100, [0x10; 32]);
        assert_eq!(
            validate_candidate_with_expected_target(
                &FixedDigest([0x10; 32]),
                &issued,
                &submitted,
                &[0x21; 32],
                &[0xff; 32],
            ),
            Err(CandidateValidationError::HeaderTargetInvalid(
                HeaderTargetError::UnexpectedTarget
            ))
        );
    }

    #[test]
    fn expected_target_gate_rejects_work_with_untrusted_pow_limit() {
        let issued = work();
        let submitted = candidate(&issued, 100, [0x10; 32]);
        assert_eq!(
            validate_candidate_with_expected_target(
                &FixedDigest([0x10; 32]),
                &issued,
                &submitted,
                &[0x20; 32],
                &[0xfe; 32],
            ),
            Err(CandidateValidationError::WorkPowLimitMismatch)
        );
    }

    fn parent_index() -> BranchBlockIndex {
        use crate::block_index::IndexedBlock;

        let mut index = BranchBlockIndex::new();
        index
            .insert_genesis(IndexedBlock {
                hash: [1; 32],
                parent_hash: [0; 32],
                height: 0,
                timestamp: 1_700_000_000,
                target: [0x20; 32],
                cumulative_subsidy_issued: 0,
            })
            .unwrap();
        index
    }

    #[test]
    fn branch_entry_point_derives_target_from_parent_index() {
        let issued = work();
        let digest = [0x10; 32];
        let submitted = candidate(&issued, 100, digest);
        assert_eq!(
            validate_candidate_for_branch(
                &FixedDigest(digest),
                &issued,
                &submitted,
                &parent_index(),
                1,
                2_016,
                &[0xff; 32],
                120_960,
                4,
            ),
            Ok(digest)
        );
    }

    #[test]
    fn branch_entry_point_rejects_unknown_parent() {
        let issued = work();
        let mut submitted = candidate(&issued, 100, [0x10; 32]);
        submitted.header.previous_block_hash = [9; 32];
        assert_eq!(
            validate_candidate_for_branch(
                &FixedDigest([0x10; 32]),
                &issued,
                &submitted,
                &parent_index(),
                1,
                2_016,
                &[0xff; 32],
                120_960,
                4,
            ),
            Err(CandidateValidationError::BranchDifficulty(
                BranchRetargetError::BlockIndex(
                    crate::block_index::BlockIndexError::UnknownParent
                )
            ))
        );
    }

    #[test]
    fn branch_entry_point_rejects_wrong_candidate_height() {
        let issued = work();
        let submitted = candidate(&issued, 100, [0x10; 32]);
        assert!(matches!(
            validate_candidate_for_branch(
                &FixedDigest([0x10; 32]),
                &issued,
                &submitted,
                &parent_index(),
                2,
                2_016,
                &[0xff; 32],
                120_960,
                4,
            ),
            Err(CandidateValidationError::BranchDifficulty(_))
        ));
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
