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

#[test]
fn real_worker_success_returns_one_bounded_candidate_frame() {
    use sleeppanda_consensus::header::BlockHeader;
    use sleeppanda_consensus::work_protocol::{
        decode_worker_result, encode_work, MiningWork, WorkerResult,
    };

    let executable = Path::new(env!("CARGO_BIN_EXE_spnd-miner-worker"));
    let work_frame = encode_work(&MiningWork {
        job_id: 77,
        key: vec![7; 32],
        header: BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [2; 32],
            timestamp: 1_700_000_000,
            target: [0xff; 32],
            nonce: 0,
        },
        pow_limit: [0xff; 32],
        max_attempts: 1,
    })
    .expect("valid one-attempt work frame");
    let mut supervisor = MinerProcessSupervisor::default();

    supervisor
        .start(executable, &work_frame, false)
        .expect("worker process should start");
    assert!(
        !supervisor.is_persistent_active(),
        "one-shot workers must not be eligible for persistent continuation"
    );

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match supervisor.poll() {
            WorkerPoll::Running => {
                assert!(Instant::now() < deadline, "worker did not finish promptly");
                std::thread::sleep(Duration::from_millis(10));
            }
            WorkerPoll::Result(frame) => {
                assert!(matches!(
                    decode_worker_result(&frame),
                    Ok(WorkerResult::Candidate(candidate)) if candidate.job_id == 77
                ));
                break;
            }
            WorkerPoll::Failed(error) => panic!("valid work failed: {error}"),
        }
    }

    assert!(!supervisor.is_active());
}

#[test]
fn active_worker_can_be_cancelled_and_reaped() {
    use sleeppanda_consensus::header::BlockHeader;
    use sleeppanda_consensus::work_protocol::{encode_work, MiningWork};

    let executable = Path::new(env!("CARGO_BIN_EXE_spnd-miner-worker"));
    let work_frame = encode_work(&MiningWork {
        job_id: 88,
        key: vec![8; 32],
        header: BlockHeader {
            version: 1,
            previous_block_hash: [3; 32],
            transaction_merkle_root: [4; 32],
            timestamp: 1_700_000_001,
            target: [0; 32],
            nonce: 0,
        },
        pow_limit: [0xff; 32],
        max_attempts: u64::MAX,
    })
    .expect("valid long-running work frame");
    let mut supervisor = MinerProcessSupervisor::default();

    supervisor
        .start(executable, &work_frame, false)
        .expect("worker process should start");
    assert!(supervisor.is_active());

    // Allow the child to enter initialization/hashing, then exercise the
    // supervisor's process-level cancellation path.
    std::thread::sleep(Duration::from_millis(100));
    supervisor
        .cancel()
        .expect("active worker should be killed and reaped");

    assert!(!supervisor.is_active());
    supervisor
        .cancel()
        .expect("repeated cancellation should remain safe");
}

#[test]
fn replacing_work_cancels_and_reaps_the_previous_worker() {
    use sleeppanda_consensus::header::BlockHeader;
    use sleeppanda_consensus::work_protocol::{encode_work, MiningWork};

    let executable = Path::new(env!("CARGO_BIN_EXE_spnd-miner-worker"));
    let long_running_work = encode_work(&MiningWork {
        job_id: 99,
        key: vec![9; 32],
        header: BlockHeader {
            version: 1,
            previous_block_hash: [5; 32],
            transaction_merkle_root: [6; 32],
            timestamp: 1_700_000_002,
            target: [0; 32],
            nonce: 0,
        },
        pow_limit: [0xff; 32],
        max_attempts: u64::MAX,
    })
    .expect("valid long-running work frame");
    let mut supervisor = MinerProcessSupervisor::default();

    supervisor
        .start(executable, &long_running_work, false)
        .expect("first worker should start");
    assert!(supervisor.is_active());

    // Starting replacement work must stop and reap the old child before
    // launching the new one. Malformed replacement input exits deterministically.
    supervisor
        .start(executable, b"invalid replacement frame", false)
        .expect("replacement worker should start");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match supervisor.poll() {
            WorkerPoll::Running => {
                assert!(Instant::now() < deadline, "replacement worker did not exit");
                std::thread::sleep(Duration::from_millis(5));
            }
            WorkerPoll::Failed(_) => break,
            WorkerPoll::Result(_) => panic!("invalid replacement work returned a result"),
        }
    }

    assert!(!supervisor.is_active());
    supervisor.cancel().expect("cleanup should be idempotent");
}

#[test]
fn persistent_worker_processes_multiple_jobs_without_restart() {
    use sleeppanda_consensus::header::BlockHeader;
    use sleeppanda_consensus::work_protocol::{
        decode_worker_result, encode_work, MiningWork, WorkerResult,
    };

    let executable = Path::new(env!("CARGO_BIN_EXE_spnd-miner-worker"));
    let make_work = |job_id| {
        encode_work(&MiningWork {
            job_id,
            key: vec![7; 32],
            header: BlockHeader {
                version: 1,
                previous_block_hash: [1; 32],
                transaction_merkle_root: [2; 32],
                timestamp: 1_700_000_000,
                target: [0xff; 32],
                nonce: 0,
            },
            pow_limit: [0xff; 32],
            max_attempts: 1,
        })
        .expect("valid work frame")
    };

    let mut supervisor = MinerProcessSupervisor::default();
    supervisor
        .start_persistent(executable, &make_work(201), false)
        .expect("persistent worker should start");
    assert!(supervisor.is_persistent_active());
    let deadline = Instant::now() + Duration::from_secs(30);
    let first = loop {
        match supervisor.poll() {
            WorkerPoll::Running => {
                assert!(Instant::now() < deadline, "first persistent job timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
            WorkerPoll::Result(frame) => break frame,
            WorkerPoll::Failed(error) => panic!("first persistent job failed: {error}"),
        }
    };
    assert!(matches!(
        decode_worker_result(&first),
        Ok(WorkerResult::Candidate(candidate)) if candidate.job_id == 201
    ));
    assert!(
        supervisor.is_active(),
        "persistent process should remain alive"
    );

    supervisor
        .send_work_frame(&make_work(202))
        .expect("second job should be accepted by persistent worker");
    let second_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match supervisor.poll() {
            WorkerPoll::Running => {
                assert!(
                    Instant::now() < second_deadline,
                    "second persistent job timed out"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            WorkerPoll::Result(frame) => {
                assert!(matches!(
                    decode_worker_result(&frame),
                    Ok(WorkerResult::Candidate(candidate)) if candidate.job_id == 202
                ));
                break;
            }
            WorkerPoll::Failed(error) => panic!("second persistent job failed: {error}"),
        }
    }
    assert!(
        supervisor.is_active(),
        "worker should remain alive for more jobs"
    );
    supervisor
        .cancel()
        .expect("persistent worker should be reaped");
    assert!(!supervisor.is_active());
}

#[test]
fn persistent_worker_exit_is_reported_and_reaped() {
    use sleeppanda_consensus::header::BlockHeader;
    use sleeppanda_consensus::work_protocol::{
        decode_worker_result, encode_work, MiningWork, WorkerResult,
    };

    let executable = Path::new(env!("CARGO_BIN_EXE_spnd-miner-worker"));
    let initial = encode_work(&MiningWork {
        job_id: 301,
        key: vec![7; 32],
        header: BlockHeader {
            version: 1,
            previous_block_hash: [1; 32],
            transaction_merkle_root: [2; 32],
            timestamp: 1_700_000_000,
            target: [0xff; 32],
            nonce: 0,
        },
        pow_limit: [0xff; 32],
        max_attempts: 1,
    })
    .expect("valid initial work frame");
    let mut supervisor = MinerProcessSupervisor::default();
    supervisor
        .start_persistent(executable, &initial, false)
        .expect("persistent worker should start");

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match supervisor.poll() {
            WorkerPoll::Running => {
                assert!(
                    Instant::now() < deadline,
                    "initial persistent job timed out"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            WorkerPoll::Result(frame) => {
                assert!(matches!(
                    decode_worker_result(&frame),
                    Ok(WorkerResult::Candidate(candidate)) if candidate.job_id == 301
                ));
                break;
            }
            WorkerPoll::Failed(error) => panic!("initial persistent job failed: {error}"),
        }
    }

    // This has a valid outer frame but an invalid work payload. The worker must
    // terminate, and the supervisor must report the exit rather than stay Running.
    let mut malformed = initial.clone();
    malformed[10..].fill(0);
    supervisor
        .send_work_frame(&malformed)
        .expect("well-framed payload should reach worker");

    let exit_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match supervisor.poll() {
            WorkerPoll::Running => {
                assert!(
                    Instant::now() < exit_deadline,
                    "persistent worker exit was not observed"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            WorkerPoll::Failed(_) => break,
            WorkerPoll::Result(_) => panic!("invalid work unexpectedly produced a result"),
        }
    }
    assert!(
        !supervisor.is_active(),
        "exited persistent worker must be reaped"
    );
}
