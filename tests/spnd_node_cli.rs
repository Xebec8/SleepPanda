use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn node() -> Command {
    Command::new(env!("CARGO_BIN_EXE_spnd-node"))
}

fn unique_config_path() -> std::path::PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!("spnd-node-cli-{}-{nonce}.conf", std::process::id()))
}

#[test]
fn help_and_version_are_available_without_starting_a_node() {
    let help = node().arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_stdout = String::from_utf8(help.stdout).unwrap();
    assert!(help_stdout.contains("USAGE:"));
    assert!(help_stdout.contains("--check-config"));

    let version = node().arg("--version").output().unwrap();
    assert!(version.status.success());
    let version_stdout = String::from_utf8(version.stdout).unwrap();
    assert!(version_stdout.starts_with("spnd-node "));
}

#[test]
fn check_config_loads_file_and_applies_cli_overrides_without_binding() {
    let path = unique_config_path();
    let config_text =
        "listen=127.0.0.1:0\nmax_peers=12\npoll_ms=25\nmax_outbound=4\n";
    fs::write(&path, config_text).unwrap();

    let output = node()
        .arg("--config")
        .arg(&path)
        .args(["--max-peers", "10", "--check-config"])
        .output()
        .unwrap();
    let _ = fs::remove_file(&path);

    assert!(
        output.status.success(),
        "config path: {}\nconfig contents: {:?}\nstdout: {}\nstderr: {}",
        path.display(),
        config_text,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("listen: 127.0.0.1:0"));
    assert!(stdout.contains("max peers: 10"));
    assert!(stdout.contains("poll interval: 25 ms"));
    assert!(stdout.contains("max outbound attempts: 4"));
    assert!(stdout.contains("No sockets opened"));
}

#[test]
fn check_config_reports_all_resource_ceilings_and_cli_overrides() {
    let path = unique_config_path();
    fs::write(
        &path,
        "max_queued_bytes=1000\nmax_outstanding_requests=20\nmax_validation_units=30\nmax_block_storage_bytes=4000\nmax_mining_cpu_millis=500\n",
    )
    .unwrap();

    let output = node()
        .arg("--config")
        .arg(&path)
        .args(["--max-queued-bytes", "2000", "--check-config"])
        .output()
        .unwrap();
    let _ = fs::remove_file(&path);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("max queued bytes: 2000"));
    assert!(stdout.contains("max outstanding requests: 20"));
    assert!(stdout.contains("max validation units: 30"));
    assert!(stdout.contains("max block storage bytes: 4000"));
    assert!(stdout.contains("max mining elapsed-time budget: Some(500ms) (not yet wired)"));
}

#[test]
fn invalid_config_is_rejected_with_nonzero_exit() {
    let path = unique_config_path();
    fs::write(&path, "max_peers=0\n").unwrap();

    let output = node()
        .arg("--config")
        .arg(&path)
        .arg("--check-config")
        .output()
        .unwrap();
    let _ = fs::remove_file(&path);

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("invalid node configuration"));
}

#[test]
fn normal_startup_fails_closed_until_profile_and_storage_are_ready() {
    let output = node().output().unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("startup refused"));
    assert!(stderr.contains("profile-bound chainstate recovery"));
}

#[test]
fn check_profile_rejects_the_checked_in_regtest_draft() {
    let draft = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("networks/regtest/profile-v2-draft.json");

    let output = node().arg("--check-profile").arg(&draft).output().unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("network profile rejected"));
    assert!(stderr.contains("status must be approved"));
}
