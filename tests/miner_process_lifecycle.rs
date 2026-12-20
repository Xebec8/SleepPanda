use std::path::Path;
use std::time::{Duration, Instant};

use sleeppanda_consensus::miner_process::{MinerProcessSupervisor, WorkerPoll};

#[test]
fn real_worker_failure_is_reported_and_child_is_reaped() {
    let executable = Path::new(env!("CARGO_BIN_EXE_spnd-miner-worker"));
    let mut supervisor = MinerProcessSupervisor::default();

    // A deliberately malformed work frame must be rejected by the real worker.
    supervisor
        .start(executable, b"not-a-work-frame", false)
        .expect("worker process should start");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match supervisor.poll() {
            WorkerPoll::Running => {
                assert!(Instant::now() < deadline, "worker did not exit promptly");
                std::thread::sleep(Duration::from_millis(5));
            }
            WorkerPoll::Failed(_) => break,
            WorkerPoll::Result(_) => panic!("malformed work unexpectedly produced a result"),
        }
    }

    assert!(
        !supervisor.is_active(),
        "exited worker must no longer be active"
    );
    supervisor
        .cancel()
        .expect("repeated cancellation should be safe");
}

#[test]
fn failed_spawn_does_not_leave_an_active_worker() {
    let mut supervisor = MinerProcessSupervisor::default();
    let result = supervisor.start(
        Path::new("this-executable-should-not-exist-sleep-panda"),
        b"",
        false,
    );

    assert!(result.is_err());
    assert!(!supervisor.is_active());
    supervisor
        .cancel()
        .expect("cancellation with no child should be safe");
}
