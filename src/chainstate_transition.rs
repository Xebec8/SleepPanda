//! Validated metadata for durable chainstate journal transitions.
//!
//! This module defines version-2 tip-transition metadata used by the mixed
//! journal reader and version-2 record writer. Transition validation checks
//! journal continuity; consensus and branch ancestry remain caller duties.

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
    /// Atomically replace one active branch with another in a single after-image.
    /// `transition_parent_hash` identifies the common ancestor.
    Reorganization = 3,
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

/// Errors while encoding or decoding version-2 transition metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionCodecError {
    Truncated,
    TrailingBytes,
    UnsupportedVersion(u32),
    UnknownKind(u8),
    InvalidOptionTag(u8),
}

impl ChainstateTransition {
    /// Serialize this transition using the version-2 canonical encoding.
    pub fn serialize(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(if self.previous_tip.is_some() {
            158
        } else {
            102
        });
        bytes.extend_from_slice(&CHAINSTATE_TRANSITION_VERSION.to_le_bytes());
        bytes.extend_from_slice(&self.sequence.to_le_bytes());
        bytes.push(self.kind as u8);
        match self.previous_tip {
            Some(tip) => {
                bytes.push(1);
                encode_tip(&mut bytes, tip);
            }
            None => bytes.push(0),
        }
        bytes.extend_from_slice(&self.transition_parent_hash);
        encode_tip(&mut bytes, self.resulting_tip);
        bytes
    }

    /// Decode canonical version-2 transition metadata.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, TransitionCodecError> {
        let mut cursor = 0usize;
        let version = read_u32(bytes, &mut cursor)?;
        if version != CHAINSTATE_TRANSITION_VERSION {
            return Err(TransitionCodecError::UnsupportedVersion(version));
        }
        let sequence = read_u64(bytes, &mut cursor)?;
        let kind = match read_byte(bytes, &mut cursor)? {
            0 => TransitionKind::Checkpoint,
            1 => TransitionKind::Connect,
            2 => TransitionKind::Disconnect,
            3 => TransitionKind::Reorganization,
            value => return Err(TransitionCodecError::UnknownKind(value)),
        };
        let previous_tip = match read_byte(bytes, &mut cursor)? {
            0 => None,
            1 => Some(decode_tip(bytes, &mut cursor)?),
            value => return Err(TransitionCodecError::InvalidOptionTag(value)),
        };
        let transition_parent_hash = take_array_32(bytes, &mut cursor)?;
        let resulting_tip = decode_tip(bytes, &mut cursor)?;
        if cursor != bytes.len() {
            return Err(TransitionCodecError::TrailingBytes);
        }
        Ok(Self {
            sequence,
            kind,
            previous_tip,
            transition_parent_hash,
            resulting_tip,
        })
    }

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
        match (
            previous_sequence,
            previous_tip,
            self.kind,
            self.previous_tip,
        ) {
            (None, None, TransitionKind::Checkpoint, None) => {
                if self.sequence != 0 {
                    return Err(TransitionError::SequenceDiscontinuity);
                }
                if self.transition_parent_hash != [0; 32] || self.resulting_tip.hash == [0; 32] {
                    return Err(TransitionError::HashDiscontinuity);
                }
                Ok(())
            }
            (None, None, _, _) => Err(TransitionError::InvalidInitialKind),
            (Some(_), _, TransitionKind::Checkpoint, _) => Err(TransitionError::InvalidInitialKind),
            (Some(sequence), Some(tip), kind, Some(declared_previous)) => {
                if self.sequence
                    != sequence
                        .checked_add(1)
                        .ok_or(TransitionError::SequenceDiscontinuity)?
                {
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
                            != tip
                                .height
                                .checked_add(1)
                                .ok_or(TransitionError::HeightDiscontinuity)?
                        {
                            return Err(TransitionError::HeightDiscontinuity);
                        }
                        if self.resulting_tip.hash == [0; 32] || self.resulting_tip.hash == tip.hash
                        {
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
                        if self.resulting_tip.hash == tip.hash || self.resulting_tip.hash == [0; 32]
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
                    TransitionKind::Reorganization => {
                        // A reorganization may move to a shorter or taller
                        // branch, and cumulative subsidy may rise or fall.
                        // The scanner can validate this envelope; the caller
                        // must separately prove the common ancestor and fully
                        // validate the replacement branch before appending it.
                        if self.transition_parent_hash == [0; 32]
                            || self.resulting_tip.hash == [0; 32]
                            || self.resulting_tip.hash == tip.hash
                        {
                            return Err(TransitionError::HashDiscontinuity);
                        }
                        Ok(())
                    }
                }
            }
            (None, Some(_), _, _) | (Some(_), None, _, _) | (Some(_), _, _, None) => {
                Err(TransitionError::MissingPreviousTip)
            }
        }
    }
}

fn encode_tip(bytes: &mut Vec<u8>, tip: ChainTip) {
    bytes.extend_from_slice(&tip.height.to_le_bytes());
    bytes.extend_from_slice(&tip.hash);
    bytes.extend_from_slice(&tip.cumulative_subsidy_issued.to_le_bytes());
}

fn decode_tip(bytes: &[u8], cursor: &mut usize) -> Result<ChainTip, TransitionCodecError> {
    let height = read_u64(bytes, cursor)?;
    let hash = take_array_32(bytes, cursor)?;
    let cumulative_subsidy_issued = u128::from_le_bytes(take_array_16(bytes, cursor)?);
    Ok(ChainTip {
        height,
        hash,
        cumulative_subsidy_issued,
    })
}

fn read_byte(bytes: &[u8], cursor: &mut usize) -> Result<u8, TransitionCodecError> {
    let value = *bytes.get(*cursor).ok_or(TransitionCodecError::Truncated)?;
    *cursor += 1;
    Ok(value)
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, TransitionCodecError> {
    Ok(u32::from_le_bytes(take_array_4(bytes, cursor)?))
}

fn read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, TransitionCodecError> {
    Ok(u64::from_le_bytes(take_array_8(bytes, cursor)?))
}

fn take_array_4(bytes: &[u8], cursor: &mut usize) -> Result<[u8; 4], TransitionCodecError> {
    let end = cursor
        .checked_add(4)
        .ok_or(TransitionCodecError::Truncated)?;
    let value = bytes
        .get(*cursor..end)
        .ok_or(TransitionCodecError::Truncated)?;
    *cursor = end;
    value
        .try_into()
        .map_err(|_| TransitionCodecError::Truncated)
}

fn take_array_8(bytes: &[u8], cursor: &mut usize) -> Result<[u8; 8], TransitionCodecError> {
    let end = cursor
        .checked_add(8)
        .ok_or(TransitionCodecError::Truncated)?;
    let value = bytes
        .get(*cursor..end)
        .ok_or(TransitionCodecError::Truncated)?;
    *cursor = end;
    value
        .try_into()
        .map_err(|_| TransitionCodecError::Truncated)
}

fn take_array_16(bytes: &[u8], cursor: &mut usize) -> Result<[u8; 16], TransitionCodecError> {
    let end = cursor
        .checked_add(16)
        .ok_or(TransitionCodecError::Truncated)?;
    let value = bytes
        .get(*cursor..end)
        .ok_or(TransitionCodecError::Truncated)?;
    *cursor = end;
    value
        .try_into()
        .map_err(|_| TransitionCodecError::Truncated)
}

fn take_array_32(bytes: &[u8], cursor: &mut usize) -> Result<[u8; 32], TransitionCodecError> {
    let end = cursor
        .checked_add(32)
        .ok_or(TransitionCodecError::Truncated)?;
    let value = bytes
        .get(*cursor..end)
        .ok_or(TransitionCodecError::Truncated)?;
    *cursor = end;
    value
        .try_into()
        .map_err(|_| TransitionCodecError::Truncated)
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
    fn transition_codec_roundtrips_checkpoint_connect_and_disconnect() {
        let checkpoint = ChainstateTransition {
            sequence: 0,
            kind: TransitionKind::Checkpoint,
            previous_tip: None,
            transition_parent_hash: [0; 32],
            resulting_tip: tip(0, 1, 0),
        };
        let previous = tip(10, 2, 50);
        let connect = ChainstateTransition {
            sequence: 11,
            kind: TransitionKind::Connect,
            previous_tip: Some(previous),
            transition_parent_hash: previous.hash,
            resulting_tip: tip(11, 3, 55),
        };
        let disconnect = ChainstateTransition {
            sequence: 12,
            kind: TransitionKind::Disconnect,
            previous_tip: Some(tip(11, 3, 55)),
            transition_parent_hash: previous.hash,
            resulting_tip: previous,
        };
        for transition in [checkpoint, connect, disconnect] {
            assert_eq!(
                ChainstateTransition::deserialize(&transition.serialize()),
                Ok(transition)
            );
        }
    }

    #[test]
    fn transition_codec_rejects_truncated_and_trailing_data() {
        let transition = ChainstateTransition {
            sequence: 0,
            kind: TransitionKind::Checkpoint,
            previous_tip: None,
            transition_parent_hash: [0; 32],
            resulting_tip: tip(0, 1, 0),
        };
        let mut encoded = transition.serialize();
        encoded.pop();
        assert_eq!(
            ChainstateTransition::deserialize(&encoded),
            Err(TransitionCodecError::Truncated)
        );
        let mut encoded = transition.serialize();
        encoded.push(0);
        assert_eq!(
            ChainstateTransition::deserialize(&encoded),
            Err(TransitionCodecError::TrailingBytes)
        );
    }

    #[test]
    fn transition_codec_rejects_unknown_version_kind_and_option_tag() {
        let transition = ChainstateTransition {
            sequence: 0,
            kind: TransitionKind::Checkpoint,
            previous_tip: None,
            transition_parent_hash: [0; 32],
            resulting_tip: tip(0, 1, 0),
        };
        let encoded = transition.serialize();
        let mut bad_version = encoded.clone();
        bad_version[0] = 99;
        assert_eq!(
            ChainstateTransition::deserialize(&bad_version),
            Err(TransitionCodecError::UnsupportedVersion(99))
        );
        let mut bad_kind = encoded.clone();
        bad_kind[12] = 99;
        assert_eq!(
            ChainstateTransition::deserialize(&bad_kind),
            Err(TransitionCodecError::UnknownKind(99))
        );
        let mut bad_option = encoded;
        bad_option[13] = 2;
        assert_eq!(
            ChainstateTransition::deserialize(&bad_option),
            Err(TransitionCodecError::InvalidOptionTag(2))
        );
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
    fn checkpoint_rejects_zero_tip_hash_and_nonzero_parent_hash() {
        let mut checkpoint = ChainstateTransition {
            sequence: 0,
            kind: TransitionKind::Checkpoint,
            previous_tip: None,
            transition_parent_hash: [0; 32],
            resulting_tip: tip(0, 1, 0),
        };
        checkpoint.resulting_tip.hash = [0; 32];
        assert_eq!(
            checkpoint.validate_after(None, None),
            Err(TransitionError::HashDiscontinuity)
        );
        checkpoint.resulting_tip.hash = [1; 32];
        checkpoint.transition_parent_hash = [2; 32];
        assert_eq!(
            checkpoint.validate_after(None, None),
            Err(TransitionError::HashDiscontinuity)
        );
    }

    #[test]
    fn connect_rejects_sequence_and_height_overflow() {
        let previous = tip(u64::MAX, 1, 50);
        let connect = ChainstateTransition {
            sequence: 1,
            kind: TransitionKind::Connect,
            previous_tip: Some(previous),
            transition_parent_hash: previous.hash,
            resulting_tip: tip(0, 2, 55),
        };
        assert_eq!(
            connect.validate_after(Some(0), Some(previous)),
            Err(TransitionError::HeightDiscontinuity)
        );

        let previous = tip(10, 1, 50);
        let connect = ChainstateTransition {
            sequence: 0,
            kind: TransitionKind::Connect,
            previous_tip: Some(previous),
            transition_parent_hash: previous.hash,
            resulting_tip: tip(11, 2, 55),
        };
        assert_eq!(
            connect.validate_after(Some(u64::MAX), Some(previous)),
            Err(TransitionError::SequenceDiscontinuity)
        );
    }

    #[test]
    fn disconnect_rejects_sequence_overflow_and_height_underflow() {
        let previous = tip(0, 1, 50);
        let disconnect = ChainstateTransition {
            sequence: 1,
            kind: TransitionKind::Disconnect,
            previous_tip: Some(previous),
            transition_parent_hash: [2; 32],
            resulting_tip: tip(0, 2, 45),
        };
        assert_eq!(
            disconnect.validate_after(Some(0), Some(previous)),
            Err(TransitionError::HeightDiscontinuity)
        );

        let previous = tip(10, 1, 50);
        let disconnect = ChainstateTransition {
            sequence: 0,
            kind: TransitionKind::Disconnect,
            previous_tip: Some(previous),
            transition_parent_hash: [2; 32],
            resulting_tip: tip(9, 2, 45),
        };
        assert_eq!(
            disconnect.validate_after(Some(u64::MAX), Some(previous)),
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
    fn disconnect_rejects_invalid_parent_hash_same_tip_zero_hash_and_subsidy_increase() {
        let previous = tip(10, 1, 50);
        let valid_parent = tip(9, 2, 45);
        let mut disconnect = ChainstateTransition {
            sequence: 2,
            kind: TransitionKind::Disconnect,
            previous_tip: Some(previous),
            transition_parent_hash: valid_parent.hash,
            resulting_tip: valid_parent,
        };

        disconnect.transition_parent_hash = [3; 32];
        assert_eq!(
            disconnect.validate_after(Some(1), Some(previous)),
            Err(TransitionError::HashDiscontinuity)
        );

        disconnect.transition_parent_hash = previous.hash;
        disconnect.resulting_tip = tip(9, 1, 45);
        assert_eq!(
            disconnect.validate_after(Some(1), Some(previous)),
            Err(TransitionError::HashDiscontinuity)
        );

        disconnect.transition_parent_hash = [0; 32];
        disconnect.resulting_tip = tip(9, 0, 45);
        assert_eq!(
            disconnect.validate_after(Some(1), Some(previous)),
            Err(TransitionError::HashDiscontinuity)
        );

        disconnect.transition_parent_hash = valid_parent.hash;
        disconnect.resulting_tip = tip(9, 2, 51);
        assert_eq!(
            disconnect.validate_after(Some(1), Some(previous)),
            Err(TransitionError::SubsidyIncreasedOnDisconnect)
        );
    }

    #[test]
    fn connect_rejects_zero_or_unchanged_resulting_hash() {
        let previous = tip(4, 1, 20);
        let mut connect = ChainstateTransition {
            sequence: 1,
            kind: TransitionKind::Connect,
            previous_tip: Some(previous),
            transition_parent_hash: previous.hash,
            resulting_tip: tip(5, 2, 25),
        };
        connect.resulting_tip.hash = [0; 32];
        assert_eq!(
            connect.validate_after(Some(0), Some(previous)),
            Err(TransitionError::HashDiscontinuity)
        );
        connect.resulting_tip.hash = previous.hash;
        assert_eq!(
            connect.validate_after(Some(0), Some(previous)),
            Err(TransitionError::HashDiscontinuity)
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
    fn reorganization_transition_allows_height_and_subsidy_to_change_atomically() {
        let previous = tip(120, 9, 600);
        let replacement = ChainstateTransition {
            sequence: 42,
            kind: TransitionKind::Reorganization,
            previous_tip: Some(previous),
            // The common ancestor is supplied by the validated reorg planner.
            transition_parent_hash: [4; 32],
            resulting_tip: tip(117, 7, 585),
        };
        assert_eq!(replacement.validate_after(Some(41), Some(previous)), Ok(()));
        assert_eq!(
            ChainstateTransition::deserialize(&replacement.serialize()),
            Ok(replacement)
        );
    }

    #[test]
    fn reorganization_transition_rejects_missing_common_ancestor_or_same_tip() {
        let previous = tip(120, 9, 600);
        let mut replacement = ChainstateTransition {
            sequence: 42,
            kind: TransitionKind::Reorganization,
            previous_tip: Some(previous),
            transition_parent_hash: [0; 32],
            resulting_tip: tip(117, 7, 585),
        };
        assert_eq!(
            replacement.validate_after(Some(41), Some(previous)),
            Err(TransitionError::HashDiscontinuity)
        );
        replacement.transition_parent_hash = [4; 32];
        replacement.resulting_tip.hash = previous.hash;
        assert_eq!(
            replacement.validate_after(Some(41), Some(previous)),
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
