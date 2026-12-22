//! Convert reviewed network-profile resource ceilings into runtime limits.
//!
//! This module deliberately handles resource ceilings only. It does not load,
//! authenticate, or approve a network profile; callers must obtain these
//! values from a separately validated profile before constructing a node.

use crate::block::BlockEncodingLimits;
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


/// Failure to obtain resource ceilings from an approved profile envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovedProfileResourceLimitError {
    Json(String),
    Admission(String),
    MissingOrInvalidField(&'static str),
}

/// Exact genesis bytes carried from an admitted profile into runtime setup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileGenesisData {
    pub serialized_header: [u8; crate::header::BLOCK_HEADER_SIZE],
    pub serialized_transaction: Vec<u8>,
    pub transaction_id: [u8; 32],
}

/// Identity and resource configuration extracted from one admitted profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileDifficultyParams {
    pub network_pow_limit: crate::pow::Hash256,
    pub retarget_interval: u64,
    pub target_timespan_seconds: u64,
    pub max_timespan_factor: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileTimestampParams {
    pub median_time_past_window_blocks: u64,
    pub future_time_allowance_seconds: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedProfileRuntimeConfig {
    pub network: String,
    pub network_id: [u8; crate::signing::NETWORK_ID_LENGTH],
    pub genesis_block_hash: [u8; 32],
    pub genesis: ProfileGenesisData,
    pub resource_limits: ProfileResourceLimits,
    pub difficulty: ProfileDifficultyParams,
    pub timestamps: ProfileTimestampParams,
}

/// Parse and admit the complete envelope before extracting any runtime input.
/// Draft profiles (including provisional Regtest) cannot enter this path.
pub fn approved_profile_runtime_config_from_json(
    input: &[u8],
) -> Result<ApprovedProfileRuntimeConfig, ApprovedProfileResourceLimitError> {
    use crate::network_profile_json::{
        parse_strict_profile_json, validate_approved_profile_fingerprint, StrictJsonValue,
    };

    let profile = parse_strict_profile_json(input)
        .map_err(|error| ApprovedProfileResourceLimitError::Json(error.to_string()))?;
    validate_approved_profile_fingerprint(&profile)
        .map_err(ApprovedProfileResourceLimitError::Admission)?;

    fn member<'a>(value: &'a StrictJsonValue, key: &str) -> Option<&'a StrictJsonValue> {
        match value {
            StrictJsonValue::Object(entries) => entries.iter()
                .find(|(candidate, _)| candidate == key)
                .map(|(_, child)| child),
            _ => None,
        }
    }
    fn string<'a>(
        value: &'a StrictJsonValue,
        key: &'static str,
    ) -> Result<&'a str, ApprovedProfileResourceLimitError> {
        match member(value, key) {
            Some(StrictJsonValue::String(text)) => Ok(text),
            _ => Err(ApprovedProfileResourceLimitError::MissingOrInvalidField(key)),
        }
    }
    fn read_u64(
        value: &StrictJsonValue,
        key: &'static str,
    ) -> Result<u64, ApprovedProfileResourceLimitError> {
        match member(value, key) {
            Some(StrictJsonValue::U64(number)) => Ok(*number),
            _ => Err(ApprovedProfileResourceLimitError::MissingOrInvalidField(key)),
        }
    }
    fn decode_hex_bytes(
        text: &str,
        field: &'static str,
    ) -> Result<Vec<u8>, ApprovedProfileResourceLimitError> {
        if text.len() % 2 != 0 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ApprovedProfileResourceLimitError::MissingOrInvalidField(field));
        }
        text.as_bytes().chunks_exact(2).map(|pair| {
            let digit = |byte: u8| match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                _ => unreachable!(),
            };
            Ok((digit(pair[0]) << 4) | digit(pair[1]))
        }).collect()
    }

    fn decode_hex<const N: usize>(
        text: &str,
        field: &'static str,
    ) -> Result<[u8; N], ApprovedProfileResourceLimitError> {
        if text.len() != N * 2 {
            return Err(ApprovedProfileResourceLimitError::MissingOrInvalidField(field));
        }
        let mut output = [0u8; N];
        for (index, byte) in output.iter_mut().enumerate() {
            let offset = index * 2;
            *byte = u8::from_str_radix(&text[offset..offset + 2], 16)
                .map_err(|_| ApprovedProfileResourceLimitError::MissingOrInvalidField(field))?;
        }
        Ok(output)
    }

    let network = string(&profile, "network")?.to_owned();
    let identity = member(&profile, "network_identity")
        .ok_or(ApprovedProfileResourceLimitError::MissingOrInvalidField("network_identity"))?;
    let network_id = decode_hex::<{ crate::signing::NETWORK_ID_LENGTH }>(
        string(identity, "signing_network_id")?,
        "network_identity.signing_network_id",
    )?;
    let genesis = member(&profile, "genesis_header")
        .ok_or(ApprovedProfileResourceLimitError::MissingOrInvalidField("genesis_header"))?;
    let genesis_block_hash = decode_hex::<32>(
        string(genesis, "block_id")?,
        "genesis_header.block_id",
    )?;

    let consensus = member(&profile, "consensus")
        .ok_or(ApprovedProfileResourceLimitError::MissingOrInvalidField("consensus"))?;
    let timestamps_profile = member(consensus, "timestamps")
        .ok_or(ApprovedProfileResourceLimitError::MissingOrInvalidField("consensus.timestamps"))?;
    let timestamps = ProfileTimestampParams {
        median_time_past_window_blocks: read_u64(timestamps_profile, "median_time_past_window_blocks")?,
        future_time_allowance_seconds: read_u64(timestamps_profile, "future_time_allowance_seconds")?,
    };
    if timestamps.median_time_past_window_blocks == 0
        || timestamps.future_time_allowance_seconds == 0
    {
        return Err(ApprovedProfileResourceLimitError::Admission(
            "invalid profile timestamp parameters".to_owned(),
        ));
    }

    let proof_of_work = member(consensus, "proof_of_work")
        .ok_or(ApprovedProfileResourceLimitError::MissingOrInvalidField("consensus.proof_of_work"))?;
    let difficulty_profile = member(consensus, "difficulty")
        .ok_or(ApprovedProfileResourceLimitError::MissingOrInvalidField("consensus.difficulty"))?;
    let difficulty = ProfileDifficultyParams {
        network_pow_limit: decode_hex::<32>(
            string(proof_of_work, "network_pow_limit")?,
            "consensus.proof_of_work.network_pow_limit",
        )?,
        retarget_interval: read_u64(difficulty_profile, "retarget_interval_blocks")?,
        target_timespan_seconds: read_u64(difficulty_profile, "target_timespan_seconds")?,
        max_timespan_factor: {
            let min = read_u64(difficulty_profile, "clamp_min_seconds")?;
            let max = read_u64(difficulty_profile, "clamp_max_seconds")?;
            let interval = read_u64(difficulty_profile, "retarget_interval_blocks")?;
            let spacing = read_u64(difficulty_profile, "target_spacing_seconds")?;
            let first = read_u64(difficulty_profile, "first_retarget_height")?;
            let timespan = read_u64(difficulty_profile, "target_timespan_seconds")?;
            if interval == 0 || spacing.checked_mul(interval) != Some(timespan)
                || first != interval || timespan == 0 || min == 0 || max == 0
                || timespan % min != 0 || max % timespan != 0
                || timespan / min != max / timespan
            {
                return Err(ApprovedProfileResourceLimitError::Admission(
                    "inconsistent profile difficulty schedule".to_owned(),
                ));
            }
            max / timespan
        },
    };
    if difficulty.retarget_interval == 0 || difficulty.target_timespan_seconds == 0
        || difficulty.max_timespan_factor == 0
        || difficulty.network_pow_limit.iter().all(|byte| *byte == 0)
    {
        return Err(ApprovedProfileResourceLimitError::Admission(
            "invalid profile difficulty parameters".to_owned(),
        ));
    }

    let resource_limits = member(consensus, "resource_limits")
        .ok_or(ApprovedProfileResourceLimitError::MissingOrInvalidField("consensus.resource_limits"))?;
    let limits = ProfileResourceLimits {
        max_block_bytes: read_u64(resource_limits, "max_block_bytes")?,
        max_transaction_bytes: read_u64(resource_limits, "max_transaction_bytes")?,
        max_transactions_per_block: read_u64(resource_limits, "max_transactions_per_block")?,
        max_inputs_per_transaction: read_u64(resource_limits, "max_inputs_per_transaction")?,
        max_outputs_per_transaction: read_u64(resource_limits, "max_outputs_per_transaction")?,
        max_coinbase_transaction_bytes: read_u64(resource_limits, "max_coinbase_transaction_bytes")?,
        max_locking_script_bytes: read_u64(resource_limits, "max_locking_script_bytes")?,
        max_unlocking_data_bytes: read_u64(resource_limits, "max_unlocking_data_bytes")?,
    };
    limits.runtime_limits().map_err(|error| {
        ApprovedProfileResourceLimitError::Admission(format!("invalid profile resource limits: {error:?}"))
    })?;

    let serialized_header = decode_hex::<{ crate::header::BLOCK_HEADER_SIZE }>(
        string(genesis, "serialized_header")?,
        "genesis_header.serialized_header",
    )?;
    let decoded_header = crate::header::BlockHeader::deserialize(&serialized_header)
        .map_err(|_| ApprovedProfileResourceLimitError::MissingOrInvalidField("genesis_header.serialized_header"))?;
    if decoded_header.version != 1 || decoded_header.serialize() != serialized_header {
        return Err(ApprovedProfileResourceLimitError::Admission(
            "non-canonical serialized genesis header".to_owned(),
        ));
    }

    let genesis_transaction = member(&profile, "genesis_transaction")
        .ok_or(ApprovedProfileResourceLimitError::MissingOrInvalidField("genesis_transaction"))?;
    let serialized_transaction = decode_hex_bytes(
        string(genesis_transaction, "serialized_transaction_hex")?,
        "genesis_transaction.serialized_transaction_hex",
    )?;
    let transaction_id = decode_hex::<32>(
        string(genesis_transaction, "txid")?,
        "genesis_transaction.txid",
    )?;
    let (_, transaction_limits) = limits.runtime_limits().map_err(|error| {
        ApprovedProfileResourceLimitError::Admission(format!("invalid profile resource limits: {error:?}"))
    })?;
    let decoded_transaction = crate::transaction::Transaction::deserialize(
        &serialized_transaction, transaction_limits,
    ).map_err(|_| ApprovedProfileResourceLimitError::MissingOrInvalidField("genesis_transaction.serialized_transaction_hex"))?;
    let computed_transaction_id = crate::transaction_hash::transaction_id(
        &decoded_transaction, transaction_limits,
    ).map_err(|_| ApprovedProfileResourceLimitError::Admission(
        "could not calculate genesis transaction ID".to_owned(),
    ))?;
    if computed_transaction_id != transaction_id {
        return Err(ApprovedProfileResourceLimitError::Admission(
            "genesis transaction ID does not match serialized transaction".to_owned(),
        ));
    }

    Ok(ApprovedProfileRuntimeConfig {
        network,
        network_id,
        genesis_block_hash,
        genesis: ProfileGenesisData { serialized_header, serialized_transaction, transaction_id },
        resource_limits: limits,
        difficulty,
        timestamps,
    })
}

/// Compatibility helper for callers that need only resource ceilings.
pub fn resource_limits_from_approved_profile_json(
    input: &[u8],
) -> Result<ProfileResourceLimits, ApprovedProfileResourceLimitError> {
    approved_profile_runtime_config_from_json(input)
        .map(|config| config.resource_limits)
}

#[cfg(test)]
mod approved_profile_loading_tests {
    use super::{resource_limits_from_approved_profile_json, ApprovedProfileResourceLimitError};

    #[test]
    fn production_resource_loader_rejects_the_regtest_draft() {
        let draft = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let result = resource_limits_from_approved_profile_json(draft);
        assert!(matches!(
            result,
            Err(ApprovedProfileResourceLimitError::Admission(message))
                if message.contains("status must be approved")
        ));
    }

    #[test]
    fn complete_runtime_loader_extracts_only_a_fingerprint_admitted_profile() {
        use super::approved_profile_runtime_config_from_json;
        use crate::network_profile_json::{
            canonical_profile_bytes_from_envelope, canonical_profile_json_bytes,
            parse_strict_profile_json, profile_fingerprint, StrictJsonValue,
        };

        // Build an in-memory admission fixture from the draft's already-pinned
        // vectors. This does not approve or modify any checked-in network profile.
        let draft = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let mut profile = parse_strict_profile_json(draft).unwrap();
        if let StrictJsonValue::Object(root) = &mut profile {
            let status = root.iter_mut().find(|(key, _)| key == "status").unwrap();
            status.1 = StrictJsonValue::String("approved".into());
            let unresolved = root.iter_mut().find(|(key, _)| key == "unresolved_fields").unwrap();
            unresolved.1 = StrictJsonValue::Array(Vec::new());
        } else {
            panic!("profile root must be an object");
        }

        let canonical = canonical_profile_bytes_from_envelope(&profile).unwrap();
        let fingerprint = profile_fingerprint(&canonical)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if let StrictJsonValue::Object(root) = &mut profile {
            root.push((
                "profile_fingerprint".into(),
                StrictJsonValue::String(fingerprint),
            ));
        }
        let admitted_json = canonical_profile_json_bytes(&profile).unwrap();
        let runtime = approved_profile_runtime_config_from_json(&admitted_json).unwrap();

        assert_eq!(runtime.network, "regtest");
        assert_eq!(runtime.network_id, [0xc0, 0x35, 0x07, 0xae, 0xfe, 0xa2, 0x29, 0xae,
            0x79, 0x18, 0x48, 0x03, 0xd2, 0x4a, 0xd8, 0xfa]);
        assert_eq!(runtime.genesis.serialized_header.len(), crate::header::BLOCK_HEADER_SIZE);
        assert_eq!(runtime.genesis.serialized_transaction.len(), 73);
        assert_eq!(runtime.difficulty.retarget_interval, 2016);
        assert_eq!(runtime.timestamps.median_time_past_window_blocks, 11);
        assert_eq!(runtime.resource_limits.max_block_bytes, 1_048_576);
    }

    #[test]
    fn malformed_profile_json_is_rejected_before_resource_extraction() {
        assert!(matches!(
            resource_limits_from_approved_profile_json(br#"{""#),
            Err(ApprovedProfileResourceLimitError::Json(_))
        ));
    }
}
