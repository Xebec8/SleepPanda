//! Validated metadata for durable chainstate journal transitions.
//!
//! This module defines the version-2 tip-transition contract independently of
//! the current version-1 connect-only journal reader. It is not yet wired into
//! the on-disk journal; callers must not treat these values as persisted state.

/// Version of the transition metadata contract.
pub const CHAINSTATE_TRANSITION_VERSION: u32 = 2;

/// The kind of state transition represented by a journal record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TransitionKind {
    /// Establish a trusted starting checkpoint.
    Checkpoint = 0,
    /// Extend the active chain by one block.
    Connect = 1,
    /// Disconnect the active tip by one block.
    Disconnect = 2,
}

/// The active chain tip after a durable journal transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainTip {
    pub height: u64,
    pub hash: [u8; 32],
    pub cumulative_subsidy_issued: u128,
}

/// Metadata describing one proposed journal transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainstateTransition {
    /// Monotonically increasing journal sequence, independent of block height.
    pub sequence: u64,
    pub kind: TransitionKind,
    pub previous_tip: Option<ChainTip>,
    /// Parent hash committed by the block being connected or disconnected.
    pub transition_parent_hash: [u8; 32],
    pub resulting_tip: ChainTip,
}

/// Reasons a transition cannot follow the preceding durable record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionError {
    InvalidInitialKind,
    SequenceDiscontinuity,
    MissingPreviousTip,
    PreviousTipMismatch,
    HeightDiscontinuity,
    HashDiscontinuity,
    SubsidyDecreasedOnConnect,
    SubsidyIncreasedOnDisconnect,
}

impl ChainstateTransition {
    /// Validate this transition against the preceding durable tip.
    ///
    /// The first record must be a checkpoint at sequence zero. Later records
    /// must name the exact preceding tip and increment the journal sequence,
    /// regardless of whether block height moves up or down.
    pub fn validate_after(
        &self,
        previous_sequence: Option<u64>,
        previous_tip: Option<ChainTip>,
    ) -> Result<(), TransitionError> {
        match (previous_sequence, previous_tip, self.kind, self.previous_tip) {
            (None, None, TransitionKind::Checkpoint, None) => {
                if self.sequence != 0 {
                    return Err(TransitionError::SequenceDiscontinuity);
                }
                Ok(())
            }
            (None, None, _, _) => Err(TransitionError::InvalidInitialKind),
            (Some(_), _, TransitionKind::Checkpoint, _) => {
                Err(TransitionError::InvalidInitialKind)
            }
            (Some(sequence), Some(tip), kind, Some(declared_previous)) => {
                if self.sequence != sequence.checked_add(1).ok_or(
                    TransitionError::SequenceDiscontinuity,
                )? {
                    return Err(TransitionError::SequenceDiscontinuity);
                }
                if declared_previous != tip {
                    return Err(TransitionError::PreviousTipMismatch);
                }
                match kind {
                    TransitionKind::Checkpoint => Err(TransitionError::InvalidInitialKind),
                    TransitionKind::Connect => {
                        if self.transition_parent_hash != tip.hash {
                            return Err(TransitionError::HashDiscontinuity);
                        }
                        if self.resulting_tip.height
                            != tip.height.checked_add(1).ok_or(
                                TransitionError::HeightDiscontinuity,
                            )?
                        {
                            return Err(TransitionError::HeightDiscontinuity);
                        }
                        if self.resulting_tip.hash == [0; 32] {
                            return Err(TransitionError::HashDiscontinuity);
                        }
                        if self.resulting_tip.cumulative_subsidy_issued
                            < tip.cumulative_subsidy_issued
                        {
                            return Err(TransitionError::SubsidyDecreasedOnConnect);
                        }
                        Ok(())
                    }
                    TransitionKind::Disconnect => {
                        if self.transition_parent_hash != self.resulting_tip.hash {
                            return Err(TransitionError::HashDiscontinuity);
                        }
                        if self.resulting_tip.height.checked_add(1) != Some(tip.height) {
                            return Err(TransitionError::HeightDiscontinuity);
                        }
                        if self.resulting_tip.hash == tip.hash
                            || self.resulting_tip.hash == [0; 32]
                        {
                            return Err(TransitionError::HashDiscontinuity);
                        }
                        if self.resulting_tip.cumulative_subsidy_issued
                            > tip.cumulative_subsidy_issued
                        {
                            return Err(TransitionError::SubsidyIncreasedOnDisconnect);
                        }
                        Ok(())
                    }
                }
            }
            (Some(_), None, _, _) | (Some(_), _, _, None) => {
                Err(TransitionError::MissingPreviousTip)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tip(height: u64, hash_byte: u8, subsidy: u128) -> ChainTip {
        ChainTip {
            height,
            hash: [hash_byte; 32],
            cumulative_subsidy_issued: subsidy,
        }
    }

    #[test]
    fn checkpoint_must_start_sequence_zero() {
        let checkpoint = ChainstateTransition {
            sequence: 0,
            kind: TransitionKind::Checkpoint,
            previous_tip: None,
            transition_parent_hash: [0; 32],
            resulting_tip: tip(100, 1, 500),
        };
        assert_eq!(checkpoint.validate_after(None, None), Ok(()));
        let mut invalid = checkpoint;
        invalid.sequence = 1;
        assert_eq!(
            invalid.validate_after(None, None),
            Err(TransitionError::SequenceDiscontinuity)
        );
    }

    #[test]
    fn connect_advances_height_and_journal_sequence() {
        let previous = tip(100, 1, 500);
        let connect = ChainstateTransition {
            sequence: 8,
            kind: TransitionKind::Connect,
            previous_tip: Some(previous),
            transition_parent_hash: previous.hash,
            resulting_tip: tip(101, 2, 505),
        };
        assert_eq!(connect.validate_after(Some(7), Some(previous)), Ok(()));
    }

    #[test]
    fn disconnect_decreases_height_but_advances_journal_sequence() {
        let previous = tip(101, 2, 505);
        let disconnect = ChainstateTransition {
            sequence: 9,
            kind: TransitionKind::Disconnect,
            previous_tip: Some(previous),
            transition_parent_hash: [1; 32],
            resulting_tip: tip(100, 1, 500),
        };
        assert_eq!(disconnect.validate_after(Some(8), Some(previous)), Ok(()));
    }

    #[test]
    fn rejects_wrong_previous_tip_and_skipped_sequence() {
        let previous = tip(10, 1, 50);
        let wrong_parent = ChainstateTransition {
            sequence: 2,
            kind: TransitionKind::Disconnect,
            previous_tip: Some(tip(10, 9, 50)),
            transition_parent_hash: [8; 32],
            resulting_tip: tip(9, 8, 45),
        };
        assert_eq!(
            wrong_parent.validate_after(Some(1), Some(previous)),
            Err(TransitionError::PreviousTipMismatch)
        );
        let skipped = ChainstateTransition {
            sequence: 3,
            kind: TransitionKind::Disconnect,
            previous_tip: Some(previous),
            transition_parent_hash: [8; 32],
            resulting_tip: tip(9, 8, 45),
        };
        assert_eq!(
            skipped.validate_after(Some(1), Some(previous)),
            Err(TransitionError::SequenceDiscontinuity)
        );
    }

    #[test]
    fn rejects_invalid_height_and_subsidy_direction() {
        let previous = tip(10, 1, 50);
        let invalid_disconnect = ChainstateTransition {
            sequence: 2,
            kind: TransitionKind::Disconnect,
            previous_tip: Some(previous),
            transition_parent_hash: [2; 32],
            resulting_tip: tip(8, 2, 40),
        };
        assert_eq!(
            invalid_disconnect.validate_after(Some(1), Some(previous)),
            Err(TransitionError::HeightDiscontinuity)
        );
        let invalid_connect = ChainstateTransition {
            sequence: 2,
            kind: TransitionKind::Connect,
            previous_tip: Some(previous),
            transition_parent_hash: previous.hash,
            resulting_tip: tip(11, 2, 49),
        };
        assert_eq!(
            invalid_connect.validate_after(Some(1), Some(previous)),
            Err(TransitionError::SubsidyDecreasedOnConnect)
        );
    }


    #[test]
    fn rejects_connect_with_wrong_parent_hash() {
        let previous = tip(4, 1, 20);
        let connect = ChainstateTransition {
            sequence: 1,
            kind: TransitionKind::Connect,
            previous_tip: Some(previous),
            transition_parent_hash: [9; 32],
            resulting_tip: tip(5, 2, 25),
        };
        assert_eq!(
            connect.validate_after(Some(0), Some(previous)),
            Err(TransitionError::HashDiscontinuity)
        );
    }

    #[test]
    fn cannot_append_another_checkpoint() {
        let previous = tip(10, 1, 50);
        let checkpoint = ChainstateTransition {
            sequence: 2,
            kind: TransitionKind::Checkpoint,
            previous_tip: None,
            transition_parent_hash: [0; 32],
            resulting_tip: previous,
        };
        assert_eq!(
            checkpoint.validate_after(Some(1), Some(previous)),
            Err(TransitionError::InvalidInitialKind)
        );
    }
}
