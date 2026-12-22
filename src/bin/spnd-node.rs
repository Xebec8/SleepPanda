//! Process entry point for the SleepPanda node.
//!
//! The executable deliberately fails closed for normal startup until a reviewed
//! network profile and profile-bound chainstate lifecycle are implemented.

use std::process::ExitCode;

use sleeppanda_consensus::node_config::{NodeConfig, NodeConfigError};

const USAGE: &str = "spnd-node — SleepPanda node process

USAGE:
    spnd-node --help
    spnd-node --version
    spnd-node [--config PATH] [operational options] --check-config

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
    --max-mining-cpu-millis N Mining CPU budget (not yet enforced)
    --check-config      Validate settings and exit without opening sockets
    -h, --help          Print this help
    --version           Print version

Normal daemon startup is intentionally disabled until a reviewed network
profile and safe chainstate recovery lifecycle are available.";

fn run() -> Result<(), String> {
    let mut check_config = false;
    let mut config_args = Vec::new();

    for arg in std::env::args().skip(1) {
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
            _ => config_args.push(arg),
        }
    }

    let config = NodeConfig::from_process_args(config_args)
        .map_err(|error| format_config_error(&error))?;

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
        println!("  max mining CPU millis: {} (not yet enforced)", config.max_mining_cpu_millis);
        println!("No sockets opened; configuration check only.");
        return Ok(());
    }

    Err("startup refused: no reviewed network profile and profile-bound chainstate recovery implementation is available. Use --check-config to validate operational settings without starting a network process.".into())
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
