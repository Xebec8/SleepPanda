//! Canonical network-profile byte encoding and fingerprint primitives.
//! This is not a complete admission validator: callers must separately
//! validate schema, fixed identifiers, approval metadata and genesis vectors.
use crate::network_profile_json::StrictJsonValue;
use sha2::{Digest, Sha256};

const DOMAIN: &[u8] = b"SleepPanda/NetworkProfile/v1\0";
const ROOT: &[&str] = &["schema_version","consensus_profile_schema_version","profile_version","network","network_identity","consensus","genesis_transaction","genesis_header"];

fn fields(path: &[&str]) -> Option<&'static [&'static str]> {
    match path {
        [] => Some(ROOT),
        ["network_identity"] => Some(&["signing_network_id","p2p_magic"]),
        ["consensus"] => Some(&["genesis_context","header","proof_of_work","difficulty","timestamps","transactions","coinbase","issuance","fork_choice","resource_limits","activation"]),
        ["consensus","genesis_context"] => Some(&["height","timestamp_unix_seconds","previous_block_id"]),
        ["consensus","header"] => Some(&["version","serialized_length_bytes","field_encoding","block_identifier","pow_digest_byte_order"]),
        ["consensus","proof_of_work"] => Some(&["algorithm","upstream_commit","header_input","genesis_key_derivation","ordinary_key_schedule","execution_modes","failure_policy","target_comparison","initial_target","network_pow_limit","target_policy","genesis_nonce_search"]),
        ["consensus","proof_of_work","ordinary_key_schedule"] => Some(&["epoch_length_blocks","activation_lag_blocks","key","branch_selection","preactivation_key"]),
        ["consensus","difficulty"] => Some(&["retarget_interval_blocks","target_spacing_seconds","target_timespan_seconds","clamp_min_seconds","clamp_max_seconds","first_retarget_height","sampled_parent_height","sampled_ancestor_height","arithmetic","zero_result","early_history","missing_history","branch_selection","sample_timestamp_order"]),
        ["consensus","timestamps"] => Some(&["median_time_past_window_blocks","median_comparison","future_time_allowance_seconds","ancestry"]),
        ["consensus","transactions"] => Some(&["txid_domain","authid_domain","pubkey_hash_domain","merkle_rule","ordinary_version","lock_time","sequence","reserved_null_outpoint","same_block_dependencies","duplicate_inputs","spend_template","signature_message","unknown_scripts"]),
        ["consensus","coinbase"] => Some(&["position","input_count","unlocking_data","maturity_blocks","extra_nonce_output_index","extra_nonce_initial_value","extra_nonce_script","utxo_accounting","rollover","genesis_exception"]),
        ["consensus","issuance"] => Some(&["atomic_units_per_coin","initial_subsidy_atomic_units","initial_tranche_atomic_units","later_subsidy_atomic_units","lifetime_cap_atomic_units","truncation","genesis_issuance","first_subsidy_height","fees","reward_limit"]),
        ["consensus","fork_choice"] => Some(&["work_formula","cumulative_work","candidate_validity","equal_work_tiebreak"]),
        ["consensus","resource_limits"] => Some(&["max_block_bytes","max_transaction_bytes","max_transactions_per_block","max_inputs_per_transaction","max_outputs_per_transaction","max_coinbase_transaction_bytes","max_locking_script_bytes","max_unlocking_data_bytes","coinbase_unlocking_data_bytes"]),
        ["consensus","activation"] => Some(&["v1_activation","future_deployments","transition_branch","unknown_versions","peer_rule_selection","storage_schema_identifier"]),
        ["genesis_transaction"] => Some(&["count","version","serialized_transaction_hex","txid","structure"]),
        ["genesis_header"] => Some(&["serialized_header","merkle_root","nonce","randomx_digest","block_id"]),
        _ => None,
    }
}

fn encode(value: &StrictJsonValue, path: &mut Vec<&'static str>, out: &mut String) -> Result<(), String> {
    match value {
        StrictJsonValue::Object(items) => {
            let order = fields(path).ok_or_else(|| format!("unexpected object at {}", path.join(".")))?;
            if items.len() != order.len() { return Err(format!("{} has missing or extra canonical fields", path.join("."))); }
            for (key, _) in items { if !order.contains(&key.as_str()) { return Err(format!("unknown canonical field {key}")); } }
            out.push('{');
            for (i, key) in order.iter().enumerate() {
                let child = items.iter().find(|(k,_)| k.as_str() == *key).map(|(_,v)| v).ok_or_else(|| format!("missing canonical field {key}"))?;
                if i > 0 { out.push(','); }
                out.push_str(&serde_json::to_string(key).map_err(|e| e.to_string())?);
                out.push(':'); path.push(key); encode(child, path, out)?; path.pop();
            }
            out.push('}');
        }
        StrictJsonValue::Array(_) => return Err("arrays are forbidden in canonical profile values".into()),
        StrictJsonValue::String(s) => out.push_str(&serde_json::to_string(s).map_err(|e| e.to_string())?),
        StrictJsonValue::U64(n) => out.push_str(&n.to_string()),
    }
    Ok(())
}

/// Compact UTF-8 canonical bytes; envelope metadata and derived genesis target are excluded.
pub fn canonical_profile_bytes(profile: &StrictJsonValue) -> Result<Vec<u8>, String> {
    let StrictJsonValue::Object(items) = profile else { return Err("profile root must be an object".into()); };
    let mut selected = Vec::new();
    for key in ROOT {
        let value = items.iter().find(|(k,_)| k == key).map(|(_,v)| v).ok_or_else(|| format!("missing profile field {key}"))?;
        if *key == "genesis_header" {
            let StrictJsonValue::Object(header) = value else { return Err("genesis_header must be an object".into()); };
            selected.push((key.to_string(), StrictJsonValue::Object(header.iter().filter(|(k,_)| k != "target").cloned().collect())));
        } else { selected.push((key.to_string(), value.clone())); }
    }
    let mut out = String::new(); encode(&StrictJsonValue::Object(selected), &mut Vec::new(), &mut out)?;
    Ok(out.into_bytes())
}

/// SHA256(domain separator || canonical bytes), lowercase hexadecimal.
pub fn profile_fingerprint(profile: &StrictJsonValue) -> Result<String, String> {
    let bytes = canonical_profile_bytes(profile)?;
    let mut hash = Sha256::new(); hash.update(DOMAIN); hash.update(bytes);
    Ok(format!("{:x}", hash.finalize()))
}
