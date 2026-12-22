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
    --max-mining-cpu-millis N Legacy name; mining elapsed-time budget (not yet wired)
    --check-config      Validate settings and exit without opening sockets
    --check-profile PATH Admit an approved profile and report its runtime parameters
    -h, --help          Print this help
    --version           Print version

Normal daemon startup is intentionally disabled until a reviewed network
profile and safe chainstate recovery lifecycle are available.";

fn run() -> Result<(), String> {
    let mut check_config = false;
    let mut profile_path: Option<String> = None;
    let mut config_args = Vec::new();
    let mut args = std::env::args().skip(1);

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
                if profile_path.is_some() {
                    return Err("duplicate option: --check-profile".into());
                }
                let path = args.next().ok_or("--check-profile requires PATH")?;
                if path.starts_with("--") {
                    return Err("--check-profile requires a file path".into());
                }
                profile_path = Some(path);
            }
            _ => config_args.push(arg),
        }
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
            "  max mining elapsed-time budget: {:?} (not yet wired)",
            config.mining_elapsed_budget()
        );
        println!("No sockets opened; configuration check only.");
        return Ok(());
    }

    Err("startup refused: no reviewed network profile and profile-bound chainstate recovery implementation is available. Use --check-config to validate operational settings or --check-profile PATH to validate an approved profile without starting a network process.".into())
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
