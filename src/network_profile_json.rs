//! Strict JSON decoding primitives for network-profile admission.
//!
//! This layer preserves object member order and rejects duplicate keys and
//! JSON values that cannot appear in canonical network-profile data. It is
//! deliberately not a production profile loader: schema, fingerprint,
//! genesis-vector, and approval checks must still run before startup.

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use sha2::{Digest, Sha256};
use serde::{Deserialize, Deserializer};
use std::collections::HashSet;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StrictJsonValue {
    Object(Vec<(String, StrictJsonValue)>),
    Array(Vec<StrictJsonValue>),
    String(String),
    U64(u64),
}

struct StrictJsonVisitor;

impl<'de> Visitor<'de> for StrictJsonVisitor {
    type Value = StrictJsonValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a network-profile JSON value without duplicate keys, nulls, booleans, floats, or negative integers")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        while let Some((key, value)) = map.next_entry::<String, StrictJsonValue>()? {
            if !seen.insert(key.clone()) {
                return Err(de::Error::custom(format!("duplicate JSON object key: {key}")));
            }
            entries.push((key, value));
        }
        Ok(StrictJsonValue::Object(entries))
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(value) = seq.next_element::<StrictJsonValue>()? {
            values.push(value);
        }
        Ok(StrictJsonValue::Array(values))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(StrictJsonValue::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(StrictJsonValue::String(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(StrictJsonValue::U64(value))
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("negative or signed JSON integers are forbidden"))
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("floating-point JSON numbers are forbidden"))
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("boolean JSON values are forbidden"))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("null JSON values are forbidden"))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("null JSON values are forbidden"))
    }
}

impl<'de> Deserialize<'de> for StrictJsonValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictJsonVisitor)
    }
}

/// Validate the frozen canonical object-key sets and order recursively.
/// Envelope metadata is allowed only at the profile root and is excluded from
/// the canonical projection by the caller.
pub fn validate_profile_field_order(value: &StrictJsonValue) -> Result<(), String> {
    fn expected(name: &str) -> Option<&'static [&'static str]> {
        match name {
            "root" => Some(&["schema_version", "consensus_profile_schema_version", "profile_version", "network", "network_identity", "consensus", "genesis_transaction", "genesis_header"]),
            "network_identity" => Some(&["signing_network_id", "p2p_magic"]),
            "consensus" => Some(&["genesis_context", "header", "proof_of_work", "difficulty", "timestamps", "transactions", "coinbase", "issuance", "fork_choice", "resource_limits", "activation"]),
            "genesis_context" => Some(&["height", "timestamp_unix_seconds", "previous_block_id"]),
            "header" => Some(&["version", "serialized_length_bytes", "field_encoding", "block_identifier", "pow_digest_byte_order"]),
            "proof_of_work" => Some(&["algorithm", "upstream_commit", "header_input", "genesis_key_derivation", "ordinary_key_schedule", "execution_modes", "failure_policy", "target_comparison", "initial_target", "network_pow_limit", "target_policy", "genesis_nonce_search"]),
            "ordinary_key_schedule" => Some(&["epoch_length_blocks", "activation_lag_blocks", "key", "branch_selection", "preactivation_key"]),
            "difficulty" => Some(&["retarget_interval_blocks", "target_spacing_seconds", "target_timespan_seconds", "clamp_min_seconds", "clamp_max_seconds", "first_retarget_height", "sampled_parent_height", "sampled_ancestor_height", "arithmetic", "zero_result", "early_history", "missing_history", "branch_selection", "sample_timestamp_order"]),
            "timestamps" => Some(&["median_time_past_window_blocks", "median_comparison", "future_time_allowance_seconds", "ancestry"]),
            "transactions" => Some(&["txid_domain", "authid_domain", "pubkey_hash_domain", "merkle_rule", "ordinary_version", "lock_time", "sequence", "reserved_null_outpoint", "same_block_dependencies", "duplicate_inputs", "spend_template", "signature_message", "unknown_scripts"]),
            "coinbase" => Some(&["position", "input_count", "unlocking_data", "maturity_blocks", "extra_nonce_output_index", "extra_nonce_initial_value", "extra_nonce_script", "utxo_accounting", "rollover", "genesis_exception"]),
            "issuance" => Some(&["atomic_units_per_coin", "initial_subsidy_atomic_units", "initial_tranche_atomic_units", "later_subsidy_atomic_units", "lifetime_cap_atomic_units", "truncation", "genesis_issuance", "first_subsidy_height", "fees", "reward_limit"]),
            "fork_choice" => Some(&["work_formula", "cumulative_work", "candidate_validity", "equal_work_tiebreak"]),
            "resource_limits" => Some(&["max_block_bytes", "max_transaction_bytes", "max_transactions_per_block", "max_inputs_per_transaction", "max_outputs_per_transaction", "max_coinbase_transaction_bytes", "max_locking_script_bytes", "max_unlocking_data_bytes", "coinbase_unlocking_data_bytes"]),
            "activation" => Some(&["v1_activation", "future_deployments", "transition_branch", "unknown_versions", "peer_rule_selection", "storage_schema_identifier"]),
            "genesis_transaction" => Some(&["count", "version", "serialized_transaction_hex", "txid", "structure"]),
            "genesis_header" => Some(&["serialized_header", "merkle_root", "nonce", "randomx_digest", "block_id"]),
            _ => None,
        }
    }

    fn walk(value: &StrictJsonValue, name: &str, path: &str) -> Result<(), String> {
        match value {
            StrictJsonValue::Object(entries) => {
                if let Some(keys) = expected(name) {
                    let actual: Vec<&str> = entries.iter().map(|(key, _)| key.as_str())
                        .filter(|key| !(name == "genesis_header" && *key == "target"))
                        .collect();
                    if actual != keys {
                        return Err(format!("{path}: canonical keys/order mismatch; expected {keys:?}, got {actual:?}"));
                    }
                    if name == "genesis_header" && entries.iter().filter(|(key, _)| key == "target").count() > 1 {
                        return Err(format!("{path}: duplicate derived target field"));
                    }
                    for (key, child) in entries {
                        walk(child, key, &format!("{path}.{key}"))?;
                    }
                } else {
                    for (key, child) in entries {
                        walk(child, key, &format!("{path}.{key}"))?;
                    }
                }
            }
            StrictJsonValue::Array(values) => {
                for (index, child) in values.iter().enumerate() {
                    walk(child, "", &format!("{path}[{index}]"))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    let entries = match value {
        StrictJsonValue::Object(entries) => entries,
        _ => return Err("profile root must be an object".into()),
    };
    let canonical_keys = expected("root").expect("root schema exists");
    let actual: Vec<&str> = entries.iter().map(|(key, _)| key.as_str())
        .filter(|key| canonical_keys.contains(key))
        .collect();
    if actual != canonical_keys {
        return Err(format!("root: canonical keys/order mismatch; expected {canonical_keys:?}, got {actual:?}"));
    }
    for (key, child) in entries {
        if canonical_keys.contains(&key.as_str()) {
            walk(child, key, key)?;
        } else if !matches!(key.as_str(), "status" | "unresolved_fields" | "profile_fingerprint") {
            return Err(format!("root: unknown envelope field {key}"));
        }
    }
    Ok(())
}

/// Build the canonical projection from a complete profile envelope.
///
/// Envelope metadata and the derived genesis-header target are excluded.
/// The target remains an assertion and must equal the authoritative PoW target.
pub fn canonical_profile_projection(value: &StrictJsonValue) -> Result<StrictJsonValue, String> {
    fn member<'a>(value: &'a StrictJsonValue, key: &str) -> Option<&'a StrictJsonValue> {
        match value {
            StrictJsonValue::Object(entries) => entries.iter()
                .find(|(candidate, _)| candidate == key)
                .map(|(_, child)| child),
            _ => None,
        }
    }

    fn reject_arrays(value: &StrictJsonValue, path: &str) -> Result<(), String> {
        match value {
            StrictJsonValue::Array(_) => Err(format!("{path}: arrays are forbidden in canonical profile data")),
            StrictJsonValue::Object(entries) => {
                for (key, child) in entries {
                    reject_arrays(child, &format!("{path}.{key}"))?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    validate_profile_field_order(value)?;
    let authoritative_target = member(
        member(value, "consensus").ok_or("profile.consensus is missing")?,
        "proof_of_work",
    ).and_then(|proof| member(proof, "initial_target"))
        .ok_or("profile.consensus.proof_of_work.initial_target is missing")?;
    let derived_target = member(
        value,
        "genesis_header",
    ).and_then(|header| member(header, "target"))
        .ok_or("profile.genesis_header.target is missing")?;
    if derived_target != authoritative_target {
        return Err("profile.genesis_header.target does not match consensus.proof_of_work.initial_target".into());
    }

    let entries = match value {
        StrictJsonValue::Object(entries) => entries,
        _ => return Err("profile root must be an object".into()),
    };
    let canonical_root_keys = [
        "schema_version", "consensus_profile_schema_version", "profile_version", "network",
        "network_identity", "consensus", "genesis_transaction", "genesis_header",
    ];
    let mut projected = Vec::with_capacity(canonical_root_keys.len());
    for key in canonical_root_keys {
        let child = entries.iter().find(|(candidate, _)| candidate == key)
            .map(|(_, child)| child)
            .ok_or_else(|| format!("profile root is missing {key}"))?;
        let projected_child = if key == "genesis_header" {
            match child {
                StrictJsonValue::Object(fields) => StrictJsonValue::Object(
                    fields.iter().filter(|(field, _)| field != "target")
                        .map(|(field, child)| (field.clone(), child.clone())).collect()
                ),
                _ => return Err("profile.genesis_header must be an object".into()),
            }
        } else {
            child.clone()
        };
        reject_arrays(&projected_child, key)?;
        projected.push((key.to_owned(), projected_child));
    }
    Ok(StrictJsonValue::Object(projected))
}

/// Encode the canonical projection of a full profile envelope.
pub fn canonical_profile_bytes_from_envelope(value: &StrictJsonValue) -> Result<Vec<u8>, String> {
    let projection = canonical_profile_projection(value)?;
    canonical_profile_json_bytes(&projection).map_err(|error| error.to_string())
}

/// Enforce consensus identifiers frozen by the profile contract.
pub fn validate_frozen_profile_identifiers(value: &StrictJsonValue) -> Result<(), String> {
    const IDENTIFIERS: &[(&[&str], &str)] = &[
        (&["consensus","header","field_encoding"], "header-fields-v1-le-target-be"),
        (&["consensus","header","block_identifier"], "randomx-header-digest-v1"),
        (&["consensus","header","pow_digest_byte_order"], "unsigned-big-endian-v1"),
        (&["consensus","proof_of_work","header_input"], "canonical-116-byte-header-v1"),
        (&["consensus","proof_of_work","genesis_key_derivation"], "sha256-network-signing-id-v1"),
        (&["consensus","proof_of_work","ordinary_key_schedule","key"], "scheduled-ancestor-block-id-v1"),
        (&["consensus","proof_of_work","ordinary_key_schedule","branch_selection"], "candidate-parent-branch-v1"),
        (&["consensus","proof_of_work","ordinary_key_schedule","preactivation_key"], "genesis-derived-key-v1"),
        (&["consensus","proof_of_work","execution_modes"], "light-full-byte-identical-v1"),
        (&["consensus","proof_of_work","failure_policy"], "validation-error-no-fallback-v1"),
        (&["consensus","proof_of_work","target_comparison"], "digest-le-target-unsigned-be-v1"),
        (&["consensus","proof_of_work","genesis_nonce_search"], "ascending-u64-first-match-no-wrap-v1"),
        (&["consensus","difficulty","sampled_parent_height"], "candidate-height-minus-one-v1"),
        (&["consensus","difficulty","sampled_ancestor_height"], "boundary-minus-interval-v1"),
        (&["consensus","difficulty","arithmetic"], "integer-floor-multiply-divide-v1"),
        (&["consensus","difficulty","zero_result"], "reject-v1"),
        (&["consensus","difficulty","early_history"], "no-early-retarget-v1"),
        (&["consensus","difficulty","missing_history"], "reject-missing-ancestor-v1"),
        (&["consensus","difficulty","branch_selection"], "candidate-parent-branch-v1"),
        (&["consensus","difficulty","sample_timestamp_order"], "adjacent-nondecreasing-v1"),
        (&["consensus","timestamps","median_comparison"], "candidate-strictly-greater-v1"),
        (&["consensus","timestamps","ancestry"], "candidate-parent-branch-v1"),
        (&["consensus","transactions","txid_domain"], "txid-domain-v1"),
        (&["consensus","transactions","authid_domain"], "authid-domain-v1"),
        (&["consensus","transactions","pubkey_hash_domain"], "pubkeyhash-domain-v1"),
        (&["consensus","transactions","merkle_rule"], "merkle-node-domain-odd-duplicate-single-leaf-v1"),
        (&["consensus","transactions","reserved_null_outpoint"], "coinbase-only-v1"),
        (&["consensus","transactions","same_block_dependencies"], "earlier-transaction-outputs-only-v1"),
        (&["consensus","transactions","duplicate_inputs"], "reject-v1"),
        (&["consensus","transactions","spend_template"], "single-ed25519-v1"),
        (&["consensus","transactions","signature_message"], "network-bound-sighash-all-v1"),
        (&["consensus","transactions","unknown_scripts"], "fail-closed-v1"),
        (&["consensus","coinbase","unlocking_data"], "empty-v1"),
        (&["consensus","coinbase","extra_nonce_script"], "op-return-spnd-cbextra-v1-u64le"),
        (&["consensus","coinbase","utxo_accounting"], "commitment-output-unspendable-excluded-v1"),
        (&["consensus","coinbase","rollover"], "checked-u64-after-header-nonce-exhaustion-retire-job-v1"),
        (&["consensus","coinbase","genesis_exception"], "single-zero-value-op-return-output-v1"),
        (&["consensus","issuance","truncation"], "remaining-cap-exact-v1"),
        (&["consensus","issuance","genesis_issuance"], "zero-v1"),
        (&["consensus","issuance","fees"], "transferred-value-not-new-issuance-v1"),
        (&["consensus","issuance","reward_limit"], "subsidy-plus-valid-fees-v1"),
        (&["consensus","fork_choice","work_formula"], "target-derived-integer-work-v1"),
        (&["consensus","fork_choice","cumulative_work"], "checked-exact-sum-no-wrap-v1"),
        (&["consensus","fork_choice","candidate_validity"], "contextual-validity-required-v1"),
        (&["consensus","fork_choice","equal_work_tiebreak"], "local-policy-non-consensus-v1"),
        (&["consensus","activation","future_deployments"], "network-specific-fixed-height-reviewed-v1"),
        (&["consensus","activation","transition_branch"], "candidate-parent-branch-v1"),
        (&["consensus","activation","unknown_versions"], "reject-v1"),
        (&["consensus","activation","peer_rule_selection"], "local-consensus-only-v1"),
        (&["consensus","activation","storage_schema_identifier"], "spnd-chainstate-v1"),
        (&["genesis_transaction","structure"], "single-zero-value-op-return-output-v1"),
    ];

    fn lookup<'a>(value: &'a StrictJsonValue, path: &[&str]) -> Option<&'a StrictJsonValue> {
        let mut current = value;
        for part in path {
            current = match current {
                StrictJsonValue::Object(entries) => entries.iter()
                    .find(|(key, _)| key == part).map(|(_, child)| child)?,
                _ => return None,
            };
        }
        Some(current)
    }

    for (path, expected) in IDENTIFIERS {
        match lookup(value, path) {
            Some(StrictJsonValue::String(actual)) if actual == *expected => {}
            Some(StrictJsonValue::String(actual)) => return Err(format!(
                "{} must equal frozen identifier {:?}, got {:?}",
                path.join("."), expected, actual
            )),
            _ => return Err(format!("{} is missing or is not a string", path.join("."))),
        }
    }
    Ok(())
}

/// Validate schema-level values needed before an approved profile can be admitted.
pub fn validate_profile_schema_types(value: &StrictJsonValue) -> Result<(), String> {
    fn get<'a>(value: &'a StrictJsonValue, path: &[&str]) -> Option<&'a StrictJsonValue> {
        let mut current = value;
        for part in path {
            current = match current {
                StrictJsonValue::Object(entries) => entries.iter().find(|(key, _)| key == part).map(|(_, child)| child)?,
                _ => return None,
            };
        }
        Some(current)
    }
    fn expect_u64(value: &StrictJsonValue, path: &str, expected: u64) -> Result<(), String> {
        match value {
            StrictJsonValue::U64(actual) if *actual == expected => Ok(()),
            _ => Err(format!("{path} must equal {expected}")),
        }
    }
    fn expect_hex(value: &StrictJsonValue, path: &str, bytes: usize) -> Result<(), String> {
        match value {
            StrictJsonValue::String(s) if s.len() == bytes * 2 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) => Ok(()),
            _ => Err(format!("{path} must be {bytes} bytes of lowercase hexadecimal")),
        }
    }
    expect_u64(get(value, &["schema_version"]).ok_or("schema_version is missing")?, "schema_version", 1)?;
    expect_u64(get(value, &["consensus_profile_schema_version"]).ok_or("consensus_profile_schema_version is missing")?, "consensus_profile_schema_version", 2)?;
    if get(value, &["profile_version"]) != Some(&StrictJsonValue::String("v1".into())) {
        return Err("profile_version must equal v1".into());
    }
    match get(value, &["network"]) {
        Some(StrictJsonValue::String(network)) if matches!(network.as_str(), "regtest" | "testnet" | "mainnet") => {}
        _ => return Err("network must be regtest, testnet, or mainnet".into()),
    }
    expect_hex(get(value, &["network_identity", "signing_network_id"]).ok_or("signing_network_id is missing")?, "network_identity.signing_network_id", 16)?;
    expect_hex(get(value, &["network_identity", "p2p_magic"]).ok_or("p2p_magic is missing")?, "network_identity.p2p_magic", 4)?;
    for key in ["max_block_bytes", "max_transaction_bytes", "max_transactions_per_block", "max_inputs_per_transaction", "max_outputs_per_transaction", "max_coinbase_transaction_bytes"] {
        match get(value, &["consensus", "resource_limits", key]) {
            Some(StrictJsonValue::U64(n)) if *n > 0 => {}
            _ => return Err(format!("consensus.resource_limits.{key} must be a positive unsigned integer")),
        }
    }
    for (key, expected) in [("max_locking_script_bytes", 48), ("max_unlocking_data_bytes", 64), ("coinbase_unlocking_data_bytes", 0)] {
        expect_u64(get(value, &["consensus", "resource_limits", key]).ok_or_else(|| format!("consensus.resource_limits.{key} is missing"))?, &format!("consensus.resource_limits.{key}"), expected)?;
    }
    match get(value, &["status"]) {
        Some(StrictJsonValue::String(status)) if status == "approved" => {}
        _ => return Err("profile status must be approved".into()),
    }
    match get(value, &["unresolved_fields"]) {
        Some(StrictJsonValue::Array(fields)) if fields.is_empty() => {}
        _ => return Err("approved profile unresolved_fields must be an empty array".into()),
    }
    expect_hex(get(value, &["profile_fingerprint"]).ok_or("profile_fingerprint is missing")?, "profile_fingerprint", 32)?;
    Ok(())
}

/// Check that the declared genesis transaction and serialized header agree with
/// the profile's authoritative fields. This is structural consistency, not a
/// recomputation of the transaction hash, Merkle root, or RandomX digest.
pub fn validate_genesis_vector_consistency(value: &StrictJsonValue) -> Result<(), String> {
    fn get<'a>(value: &'a StrictJsonValue, path: &[&str]) -> Option<&'a StrictJsonValue> {
        let mut current = value;
        for part in path {
            current = match current {
                StrictJsonValue::Object(entries) => entries.iter().find(|(key, _)| key == part).map(|(_, child)| child)?,
                _ => return None,
            };
        }
        Some(current)
    }
    fn string<'a>(value: &'a StrictJsonValue, path: &[&str], label: &str) -> Result<&'a str, String> {
        match get(value, path) {
            Some(StrictJsonValue::String(s)) => Ok(s),
            _ => Err(format!("{label} must be a string")),
        }
    }
    fn number(value: &StrictJsonValue, path: &[&str], label: &str) -> Result<u64, String> {
        match get(value, path) {
            Some(StrictJsonValue::U64(n)) => Ok(*n),
            _ => Err(format!("{label} must be an unsigned integer")),
        }
    }
    fn decode_hex(input: &str, label: &str) -> Result<Vec<u8>, String> {
        if input.len() % 2 != 0 || !input.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(format!("{label} must be even-length lowercase hexadecimal"));
        }
        input.as_bytes().chunks_exact(2).map(|pair| {
            let digit = |b: u8| -> u8 {
                if b.is_ascii_digit() { b - b'0' } else { b - b'a' + 10 }
            };
            Ok((digit(pair[0]) << 4) | digit(pair[1]))
        }).collect()
    }
    fn le_u64(bytes: &[u8]) -> u64 {
        u64::from_le_bytes(bytes.try_into().expect("fixed-width field"))
    }

    let tx_hex = string(value, &["genesis_transaction", "serialized_transaction_hex"], "genesis transaction bytes")?;
    let tx = decode_hex(tx_hex, "genesis transaction bytes")?;
    if tx.len() < 10 {
        return Err("serialized genesis transaction is shorter than its minimum structure".into());
    }
    let tx_version = number(value, &["genesis_transaction", "version"], "genesis transaction version")?;
    if le_u64(&[tx[0], tx[1], tx[2], tx[3], 0, 0, 0, 0]) != tx_version {
        return Err("serialized genesis transaction version mismatch".into());
    }
    if number(value, &["genesis_transaction", "count"], "genesis transaction count")? != 1 {
        return Err("genesis transaction count must be one".into());
    }

    let txid = string(value, &["genesis_transaction", "txid"], "genesis transaction txid")?;
    let merkle = string(value, &["genesis_header", "merkle_root"], "genesis Merkle root")?;
    if txid != merkle {
        return Err("single-transaction genesis Merkle root must equal declared transaction txid".into());
    }
    let header_hex = string(value, &["genesis_header", "serialized_header"], "serialized genesis header")?;
    let header = decode_hex(header_hex, "serialized genesis header")?;
    if header.len() != 116 {
        return Err(format!("serialized genesis header must be 116 bytes, got {}", header.len()));
    }

    let header_version = number(value, &["consensus", "header", "version"], "header version")?;
    if le_u64(&[header[0], header[1], header[2], header[3], 0, 0, 0, 0]) != header_version {
        return Err("serialized genesis header version mismatch".into());
    }
    let previous = string(value, &["consensus", "genesis_context", "previous_block_id"], "genesis previous block ID")?;
    if header[4..36] != decode_hex(previous, "genesis previous block ID")?[..] {
        return Err("serialized genesis header previous block ID mismatch".into());
    }
    if header[36..68] != decode_hex(merkle, "genesis Merkle root")?[..] {
        return Err("serialized genesis header Merkle root mismatch".into());
    }
    let timestamp = number(value, &["consensus", "genesis_context", "timestamp_unix_seconds"], "genesis timestamp")?;
    if le_u64(&header[68..76]) != timestamp {
        return Err("serialized genesis header timestamp mismatch".into());
    }
    let target = string(value, &["consensus", "proof_of_work", "initial_target"], "initial PoW target")?;
    if header[76..108] != decode_hex(target, "initial PoW target")?[..] {
        return Err("serialized genesis header target mismatch".into());
    }
    let nonce = number(value, &["genesis_header", "nonce"], "genesis nonce")?;
    if le_u64(&header[108..116]) != nonce {
        return Err("serialized genesis header nonce mismatch".into());
    }
    if string(value, &["genesis_header"], "genesis header") .is_empty() {
        return Err("unreachable empty genesis header".into());
    }
    let digest = string(value, &["genesis_header", "randomx_digest"], "genesis RandomX digest")?;
    let block_id = string(value, &["genesis_header", "block_id"], "genesis block ID")?;
    if digest != block_id {
        return Err("v1 genesis block ID must equal RandomX digest".into());
    }
    let network = string(value, &["network"], "network")?;
    let target_policy = string(value, &["consensus", "proof_of_work", "target_policy"], "target policy")?;
    let expected_policy = if network == "regtest" { "max-uint256-v1" } else { "benchmark-60s-v1" };
    if target_policy != expected_policy {
        return Err(format!("{network} target_policy must equal {expected_policy}"));
    }
    Ok(())
}

/// Validate the approval envelope and recorded canonical fingerprint.
///
/// This is an admission gate for the canonical identity only; callers must
/// still perform schema, frozen-identifier, genesis-vector, and runtime-limit
/// validation before constructing a production network configuration.
pub fn validate_approved_profile_fingerprint(value: &StrictJsonValue) -> Result<Vec<u8>, String> {
    fn field<'a>(value: &'a StrictJsonValue, key: &str) -> Option<&'a StrictJsonValue> {
        match value {
            StrictJsonValue::Object(entries) => entries.iter()
                .find(|(candidate, _)| candidate == key)
                .map(|(_, child)| child),
            _ => None,
        }
    }

    validate_profile_schema_types(value)?;
    validate_genesis_vector_consistency(value)?;
    validate_frozen_profile_identifiers(value)?;

    match field(value, "status") {
        Some(StrictJsonValue::String(status)) if status == "approved" => {}
        Some(StrictJsonValue::String(status)) => {
            return Err(format!("profile status must be approved, got {status}"));
        }
        _ => return Err("profile status is missing or not a string".into()),
    }

    match field(value, "unresolved_fields") {
        Some(StrictJsonValue::Array(fields)) if fields.is_empty() => {}
        Some(StrictJsonValue::Array(_)) => {
            return Err("approved profile has unresolved fields".into());
        }
        _ => return Err("unresolved_fields must be an array".into()),
    }

    let recorded = match field(value, "profile_fingerprint") {
        Some(StrictJsonValue::String(fingerprint))
            if fingerprint.len() == 64
                && fingerprint.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) =>
        {
            fingerprint
        }
        _ => return Err("profile_fingerprint must be 64 lowercase hexadecimal characters".into()),
    };

    let canonical = canonical_profile_bytes_from_envelope(value)?;
    let computed = profile_fingerprint(&canonical);
    let computed_hex: String = computed.iter().map(|byte| format!("{byte:02x}")).collect();
    if recorded != &computed_hex {
        return Err(format!(
            "profile fingerprint mismatch: recorded {recorded}, computed {computed_hex}"
        ));
    }
    Ok(canonical)
}

/// Domain separator for canonical network-profile fingerprints.
const PROFILE_FINGERPRINT_DOMAIN: &[u8] = b"SleepPanda/NetworkProfile/v1\0";

/// Encode strict JSON as compact UTF-8, preserving object member order.
/// Schema validation must enforce the canonical field order before calling this.
pub fn canonical_profile_json_bytes(value: &StrictJsonValue) -> Result<Vec<u8>, serde_json::Error> {
    fn write(value: &StrictJsonValue, out: &mut Vec<u8>) -> Result<(), serde_json::Error> {
        match value {
            StrictJsonValue::Object(entries) => {
                out.push(b'{');
                for (i, (key, child)) in entries.iter().enumerate() {
                    if i > 0 { out.push(b','); }
                    out.extend_from_slice(serde_json::to_string(key)?.as_bytes());
                    out.push(b':');
                    write(child, out)?;
                }
                out.push(b'}');
            }
            StrictJsonValue::Array(values) => {
                out.push(b'[');
                for (i, child) in values.iter().enumerate() {
                    if i > 0 { out.push(b','); }
                    write(child, out)?;
                }
                out.push(b']');
            }
            StrictJsonValue::String(value) => out.extend_from_slice(serde_json::to_string(value)?.as_bytes()),
            StrictJsonValue::U64(value) => out.extend_from_slice(value.to_string().as_bytes()),
        }
        Ok(())
    }
    let mut out = Vec::new();
    write(value, &mut out)?;
    Ok(out)
}

/// Compute SHA-256 over the fixed domain separator and canonical profile bytes.
pub fn profile_fingerprint(canonical_bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(PROFILE_FINGERPRINT_DOMAIN);
    hasher.update(canonical_bytes);
    hasher.finalize().into()
}

/// Parse profile JSON while retaining source member order and rejecting
/// duplicate keys, non-u64 numbers, booleans, and nulls.
pub fn parse_strict_profile_json(input: &[u8]) -> Result<StrictJsonValue, serde_json::Error> {
    let mut deserializer = serde_json::Deserializer::from_slice(input);
    let value = StrictJsonValue::deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::{parse_strict_profile_json, StrictJsonValue};

    #[test]
    fn canonical_projection_excludes_envelope_metadata_and_derived_target() {
        use super::{canonical_profile_bytes_from_envelope, parse_strict_profile_json, StrictJsonValue};
        let input = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let profile = parse_strict_profile_json(input).expect("strict Regtest draft JSON");
        let bytes = canonical_profile_bytes_from_envelope(&profile)
            .expect("canonical projection from complete profile envelope");
        let encoded = String::from_utf8(bytes).expect("canonical UTF-8");
        assert!(encoded.starts_with(r#"{"schema_version":1,"#));
        assert!(!encoded.contains(r#""status""#));
        assert!(!encoded.contains(r#""unresolved_fields""#));
        assert!(!encoded.contains(r#""profile_fingerprint""#));
        assert!(!encoded.contains(r#""target":"#));

        let mut mismatched = profile;
        if let StrictJsonValue::Object(root) = &mut mismatched {
            let header = root.iter_mut().find(|(key, _)| key == "genesis_header")
                .expect("genesis header");
            if let StrictJsonValue::Object(fields) = &mut header.1 {
                let target = fields.iter_mut().find(|(key, _)| key == "target")
                    .expect("derived target");
                target.1 = StrictJsonValue::String("00".repeat(32));
            }
        }
        assert!(canonical_profile_bytes_from_envelope(&mismatched)
            .expect_err("mismatched derived target must fail")
            .contains("does not match"));
    }

    #[test]
    fn genesis_vector_rejects_serialized_header_field_mismatch() {
        use super::{parse_strict_profile_json, validate_genesis_vector_consistency, StrictJsonValue};
        let input = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let mut profile = parse_strict_profile_json(input).expect("strict Regtest draft JSON");
        if let StrictJsonValue::Object(root) = &mut profile {
            let header = root.iter_mut().find(|(key, _)| key == "genesis_header").expect("genesis header");
            if let StrictJsonValue::Object(fields) = &mut header.1 {
                let nonce = fields.iter_mut().find(|(key, _)| key == "nonce").expect("nonce");
                nonce.1 = StrictJsonValue::U64(1);
            }
        }
        assert!(validate_genesis_vector_consistency(&profile)
            .expect_err("nonce mismatch must fail")
            .contains("serialized genesis header nonce mismatch"));
    }

    #[test]
    fn profile_schema_admission_rejects_invalid_network_and_resource_limit_types() {
        use super::{parse_strict_profile_json, validate_profile_schema_types, StrictJsonValue};
        let input = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let mut profile = parse_strict_profile_json(input).expect("strict draft JSON");
        if let StrictJsonValue::Object(root) = &mut profile {
            let network = root.iter_mut().find(|(key, _)| key == "network").expect("network");
            network.1 = StrictJsonValue::String("private".into());
        }
        assert!(validate_profile_schema_types(&profile)
            .expect_err("unknown network must fail")
            .contains("network must be"));

        let mut profile = parse_strict_profile_json(input).expect("strict draft JSON");
        if let StrictJsonValue::Object(root) = &mut profile {
            let consensus = root.iter_mut().find(|(key, _)| key == "consensus").expect("consensus");
            if let StrictJsonValue::Object(fields) = &mut consensus.1 {
                let limits = fields.iter_mut().find(|(key, _)| key == "resource_limits").expect("resource limits");
                if let StrictJsonValue::Object(entries) = &mut limits.1 {
                    let block = entries.iter_mut().find(|(key, _)| key == "max_block_bytes").expect("block limit");
                    block.1 = StrictJsonValue::String("1048576".into());
                }
            }
        }
        assert!(validate_profile_schema_types(&profile)
            .expect_err("resource limit strings must fail")
            .contains("max_block_bytes must be a positive unsigned integer"));
    }

    #[test]
    fn approved_profile_gate_rejects_draft_and_requires_empty_unresolved_fields() {
        use super::{parse_strict_profile_json, validate_approved_profile_fingerprint};
        let input = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let draft = parse_strict_profile_json(input).expect("strict draft JSON");
        assert!(validate_approved_profile_fingerprint(&draft)
            .expect_err("draft must not be admitted")
            .contains("status must be approved"));
    }

    #[test]
    fn frozen_consensus_identifier_changes_are_rejected() {
        use super::{parse_strict_profile_json, validate_frozen_profile_identifiers, StrictJsonValue};
        let input = include_bytes!("../networks/regtest/profile-v2-draft.json");
        let mut profile = parse_strict_profile_json(input).expect("strict draft JSON");
        if let StrictJsonValue::Object(root) = &mut profile {
            let consensus = root.iter_mut().find(|(key, _)| key == "consensus").expect("consensus");
            if let StrictJsonValue::Object(fields) = &mut consensus.1 {
                let header = fields.iter_mut().find(|(key, _)| key == "header").expect("header");
                if let StrictJsonValue::Object(header_fields) = &mut header.1 {
                    let encoding = header_fields.iter_mut().find(|(key, _)| key == "field_encoding").expect("field encoding");
                    encoding.1 = StrictJsonValue::String("unreviewed-encoding".into());
                }
            }
        }
        assert!(validate_frozen_profile_identifiers(&profile)
            .expect_err("changed consensus identifier must fail")
            .contains("field_encoding"));
    }

    #[test]
    fn preserves_object_member_order() {
        let parsed = parse_strict_profile_json(br#"{"z":1,"a":{"second":2,"first":3}}"#)
            .expect("valid strict JSON");
        assert_eq!(
            parsed,
            StrictJsonValue::Object(vec![
                ("z".into(), StrictJsonValue::U64(1)),
                (
                    "a".into(),
                    StrictJsonValue::Object(vec![
                        ("second".into(), StrictJsonValue::U64(2)),
                        ("first".into(), StrictJsonValue::U64(3)),
                    ]),
                ),
            ])
        );
    }

    #[test]
    fn canonical_encoder_compacts_json_and_fingerprints_domain_separated_bytes() {
        use super::{canonical_profile_json_bytes, profile_fingerprint};
        let parsed = parse_strict_profile_json(br#"{ "z": "line\\nquote\\\"", "a": [2,1] }"#)
            .expect("valid strict JSON");
        assert_eq!(
            canonical_profile_json_bytes(&parsed).expect("canonical encoding"),
            br#"{"z":"line\\nquote\\\"","a":[2,1]}"#
        );
        let fingerprint = profile_fingerprint(b"{}");
        let hex: String = fingerprint.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(hex, "fac6c552f660df5b73a34d784094e57aa2cd2d2dc6199aac51d30d00b93913f0");
    }

    #[test]
    fn rejects_duplicate_keys_at_any_depth() {
        let error = parse_strict_profile_json(br#"{"outer":{"x":1,"x":2}}"#)
            .expect_err("duplicate key must fail");
        assert!(error.to_string().contains("duplicate JSON object key"));
    }

    #[test]
    fn rejects_noncanonical_json_values() {
        for input in [
            br#"{"n":-1}"#.as_slice(),
            br#"{"n":1.5}"#.as_slice(),
            br#"{"n":true}"#.as_slice(),
            br#"{"n":null}"#.as_slice(),
        ] {
            assert!(parse_strict_profile_json(input).is_err(), "{input:?}");
        }
    }

    #[test]
    fn rejects_trailing_json_data() {
        assert!(parse_strict_profile_json(br#"{"ok":1} {}"#).is_err());
    }
}
