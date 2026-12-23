//! Process entry point for the SleepPanda node.
//!
//! Normal startup remains disabled until a reviewed network profile and
//! profile-bound chainstate recovery lifecycle are implemented.

use std::process::ExitCode;

use sleeppanda_consensus::node_config::{NodeConfig, NodeConfigError};

const USAGE: &str = "spnd-node — SleepPanda node process

USAGE:
    spnd-node --help
    spnd-node --version
    spnd-node [--config PATH] [operational options] --check-config
    spnd-node --check-profile PATH
    spnd-node --recover-chainstate --profile PATH --data-dir PATH --trusted-network-id HEX --trusted-genesis-hash HEX

OPTIONS:
    --config PATH       Read operational settings from a key=value file
    --listen ADDR       Peer listener address (default 127.0.0.1:18444)
    --max-peers N       Maximum registered peers (default 32)
    --poll-ms N         Poll interval in milliseconds (default 10)
    --max-outbound N    Maximum concurrent outbound attempts (default 8)
    --max-queued-bytes N Aggregate outbound queue byte ceiling
    --max-outstanding-requests N Aggregate pending request ceiling
    --max-validation-units N Aggregate validation-work ceiling
    --max-block-storage-bytes N Aggregate block storage byte ceiling
    --max-mining-cpu-millis N Mining thread/process CPU-time budget in milliseconds
    --peer-inbound-rate M,B,BPS,BB  Per-peer inbound message/byte rates and bursts
    --check-config      Validate settings and exit without opening sockets
    --check-profile PATH Admit an approved profile and report its runtime parameters
    --recover-chainstate  Recover existing chainstate without opening sockets
    --profile PATH        Approved network profile for recovery
    --data-dir PATH       Existing node data directory (must contain blocks/)
    --trusted-network-id HEX  Independently trusted 16-byte network ID
    --trusted-genesis-hash HEX Independently trusted 32-byte genesis hash
    --max-recovery-blocks N Maximum number of stored blocks loaded during recovery
    -h, --help          Print this help
    --version           Print version

Normal daemon startup is intentionally disabled: no launchable approved
network profile exists. Profile-bound recovery currently supports approved
Regtest only; the checked-in Regtest profile is still a draft and is rejected.";

fn run() -> Result<(), String> {
    let mut check_config = false;
    let mut check_profile = false;
    let mut recover_chainstate = false;
    let mut profile_path: Option<String> = None;
    let mut data_dir: Option<String> = None;
    let mut trusted_network_id: Option<String> = None;
    let mut trusted_genesis_hash: Option<String> = None;
    let mut recovery_max_block_storage_bytes: Option<u64> = None;
    let mut recovery_max_blocks: Option<usize> = None;
    let mut config_args = Vec::new();
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    let recovery_mode_requested = args.iter().any(|arg| arg == "--recover-chainstate");
    let mut args = args.drain(..);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--version" => {
                println!("spnd-node {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--check-config" => {
                if check_config {
                    return Err("duplicate option: --check-config".into());
                }
                check_config = true;
            }
            "--check-profile" => {
                if check_profile || profile_path.is_some() {
                    return Err("duplicate option: --profile/--check-profile".into());
                }
                let path = args.next().ok_or("--check-profile requires PATH")?;
                if path.starts_with("--") {
                    return Err("--check-profile requires a file path".into());
                }
                check_profile = true;
                profile_path = Some(path);
            }
            "--profile" => {
                if profile_path.is_some() {
                    return Err("duplicate option: --profile/--check-profile".into());
                }
                let path = args.next().ok_or("--profile requires PATH")?;
                if path.starts_with("--") {
                    return Err("--profile requires a file path".into());
                }
                profile_path = Some(path);
            }
            "--recover-chainstate" => {
                if recover_chainstate { return Err("duplicate option: --recover-chainstate".into()); }
                recover_chainstate = true;
            }
            "--data-dir" => {
                if data_dir.is_some() { return Err("duplicate option: --data-dir".into()); }
                let path = args.next().ok_or("--data-dir requires PATH")?;
                if path.starts_with("--") {
                    return Err("--data-dir requires a directory path".into());
                }
                data_dir = Some(path);
            }
            "--trusted-network-id" => {
                if trusted_network_id.is_some() { return Err("duplicate option: --trusted-network-id".into()); }
                let value = args.next().ok_or("--trusted-network-id requires HEX")?;
                if value.starts_with("--") {
                    return Err("--trusted-network-id requires a hexadecimal value".into());
                }
                trusted_network_id = Some(value);
            }
            "--trusted-genesis-hash" => {
                if trusted_genesis_hash.is_some() { return Err("duplicate option: --trusted-genesis-hash".into()); }
                let value = args.next().ok_or("--trusted-genesis-hash requires HEX")?;
                if value.starts_with("--") {
                    return Err("--trusted-genesis-hash requires a hexadecimal value".into());
                }
                trusted_genesis_hash = Some(value);
            }
            "--max-block-storage-bytes" if recovery_mode_requested => {
                if recovery_max_block_storage_bytes.is_some() {
                    return Err("duplicate option: --max-block-storage-bytes".into());
                }
                let value = args.next().ok_or("--max-block-storage-bytes requires N")?;
                let parsed = value.parse::<u64>()
                    .map_err(|_| "--max-block-storage-bytes requires a positive integer".to_owned())?;
                if parsed == 0 {
                    return Err("--max-block-storage-bytes must be greater than zero".into());
                }
                recovery_max_block_storage_bytes = Some(parsed);
            }
            "--max-recovery-blocks" if recovery_mode_requested => {
                if recovery_max_blocks.is_some() {
                    return Err("duplicate option: --max-recovery-blocks".into());
                }
                let value = args.next().ok_or("--max-recovery-blocks requires N")?;
                let parsed = value.parse::<usize>()
                    .map_err(|_| "--max-recovery-blocks requires a positive integer".to_owned())?;
                if parsed == 0 {
                    return Err("--max-recovery-blocks must be greater than zero".into());
                }
                recovery_max_blocks = Some(parsed);
            }
            _ => config_args.push(arg),
        }
    }

    if check_profile && recover_chainstate {
        return Err("--check-profile cannot be combined with --recover-chainstate".into());
    }
    if profile_path.is_some() && !recover_chainstate && !check_profile {
        return Err("--profile is only valid with --recover-chainstate; use --check-profile PATH for admission checks".into());
    }

    if recover_chainstate {
        if !config_args.is_empty() {
            return Err("--recover-chainstate does not accept operational config options; no daemon is started in recovery mode".into());
        }
        let profile_path = profile_path.ok_or("--recover-chainstate requires --profile PATH")?;
        let data_dir = data_dir.ok_or("--recover-chainstate requires --data-dir PATH")?;
        let network_id = decode_hex_array::<16>(&trusted_network_id.ok_or("--recover-chainstate requires --trusted-network-id HEX")?)?;
        let genesis_hash = decode_hex_array::<32>(&trusted_genesis_hash.ok_or("--recover-chainstate requires --trusted-genesis-hash HEX")?)?;
        if check_config { return Err("--recover-chainstate cannot be combined with --check-config".into()); }
        let profile_json = std::fs::read(&profile_path)
            .map_err(|error| format!("cannot read network profile {profile_path:?}: {error}"))?;
        let adjusted_time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| format!("system clock is before Unix epoch: {error}"))?
            .as_secs();
        let mut recovery_limits =
            sleeppanda_consensus::block_store::BlockStoreRecoveryLimits::default();
        if let Some(max_bytes) = recovery_max_block_storage_bytes {
            recovery_limits.max_total_bytes = max_bytes;
        }
        if let Some(max_blocks) = recovery_max_blocks {
            recovery_limits.max_blocks = max_blocks;
        }
        let recovered = sleeppanda_consensus::genesis_validation::recover_locked_approved_regtest_chainstate(
            &data_dir, &profile_json, network_id, genesis_hash, adjusted_time,
            recovery_limits,
        ).map_err(|error| format!("chainstate recovery failed: {error:?}"))?;
        let tip = recovered.chainstate.active_tip();
        println!("Chainstate recovery succeeded.");
        println!("  height: {}", tip.height);
        println!("  tip hash: {}", tip.hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        println!("Data-directory lock retained until process exit. No sockets opened.");
        return Ok(());
    } else if data_dir.is_some() || trusted_network_id.is_some() || trusted_genesis_hash.is_some() {
        return Err("--data-dir and trusted anchors require --recover-chainstate".into());
    }

    let config = NodeConfig::from_process_args(config_args)
        .map_err(|error| format_config_error(&error))?;

    if let Some(path) = profile_path {
        let profile_json = std::fs::read(&path)
            .map_err(|error| format!("cannot read network profile {path:?}: {error}"))?;
        let profile =
            sleeppanda_consensus::network_profile_limits::approved_profile_runtime_config_from_json(
                &profile_json,
            )
            .map_err(|error| format!("network profile rejected: {error:?}"))?;
        let hex = |bytes: &[u8]| -> String {
            bytes.iter().map(|byte| format!("{byte:02x}")).collect()
        };
        let limits = profile.resource_limits;

        println!("Approved network profile admitted.");
        println!("  network: {}", profile.network);
        println!("  network id: {}", hex(&profile.network_id));
        println!("  genesis block hash: {}", hex(&profile.genesis_block_hash));
        println!("  proof-of-work limit: {}", hex(&profile.difficulty.network_pow_limit));
        println!("  retarget interval: {}", profile.difficulty.retarget_interval);
        println!("  target timespan seconds: {}", profile.difficulty.target_timespan_seconds);
        println!("  maximum timespan factor: {}", profile.difficulty.max_timespan_factor);
        println!("  median-time-past window blocks: {}", profile.timestamps.median_time_past_window_blocks);
        println!("  future-time allowance seconds: {}", profile.timestamps.future_time_allowance_seconds);
        println!("  max block bytes: {}", limits.max_block_bytes);
        println!("  max transaction bytes: {}", limits.max_transaction_bytes);
        println!("  max transactions per block: {}", limits.max_transactions_per_block);
        println!("  max inputs per transaction: {}", limits.max_inputs_per_transaction);
        println!("  max outputs per transaction: {}", limits.max_outputs_per_transaction);
        println!("  max coinbase transaction bytes: {}", limits.max_coinbase_transaction_bytes);
        println!("  max locking script bytes: {}", limits.max_locking_script_bytes);
        println!("  max unlocking data bytes: {}", limits.max_unlocking_data_bytes);
        println!("No sockets opened; profile admission check only.");

        if !check_config {
            return Ok(());
        }
    }

    if check_config {
        println!("Configuration valid.");
        println!("  listen: {}", config.listen_addr);
        println!("  max peers: {}", config.max_peers);
        println!("  poll interval: {} ms", config.poll_interval.as_millis());
        println!("  max outbound attempts: {}", config.max_outbound_attempts);
        println!("  max queued bytes: {}", config.max_queued_bytes);
        println!("  max outstanding requests: {}", config.max_outstanding_requests);
        println!("  max validation units: {}", config.max_validation_units);
        println!("  max block storage bytes: {}", config.max_block_storage_bytes);
        println!(
            "  max mining CPU-time budget: {:?}",
            config.mining_cpu_budget()
        );
        match config.peer_inbound_rate_limit {
            Some(policy) => println!(
                "  peer inbound rate limit: {} messages/s (burst {}), {} bytes/s (burst {})",
                policy.messages_per_second,
                policy.message_burst,
                policy.bytes_per_second,
                policy.byte_burst,
            ),
            None => println!("  peer inbound rate limit: not configured"),
        }
        println!("No sockets opened; configuration check only.");
        return Ok(());
    }

    Err("startup refused: no launchable approved network profile is available. Profile-bound recovery currently supports approved Regtest only, and the checked-in Regtest profile is still a draft that is intentionally rejected. Normal daemon startup remains disabled. Use --check-config to validate operational settings or --check-profile PATH to validate an approved profile without starting a network process.".into())
}

fn decode_hex_array<const N: usize>(input: &str) -> Result<[u8; N], String> {
    if input.len() != N * 2 || !input.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("expected exactly {} hexadecimal characters", N * 2));
    }
    let mut output = [0u8; N];
    for (index, byte) in output.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&input[index * 2..index * 2 + 2], 16)
            .map_err(|_| "invalid hexadecimal value".to_owned())?;
    }
    Ok(output)
}

fn format_config_error(error: &NodeConfigError) -> String {
    format!("invalid node configuration: {error:?}\n\n{USAGE}")
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("spnd-node: {error}");
            ExitCode::FAILURE
        }
    }
}
