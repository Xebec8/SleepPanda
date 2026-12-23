use std::path::Path;
use std::time::{Duration, Instant};

use sleeppanda_consensus::block::{Block, BlockEncodingLimits};
use sleeppanda_consensus::block_index::IndexedBlock;
use sleeppanda_consensus::block_store::{BlockStore, BlockStoreRecoveryLimits};
use sleeppanda_consensus::chainstate_transition::ChainTip;
use sleeppanda_consensus::mempool::{Mempool, MempoolLimits};
use sleeppanda_consensus::node_chainstate::{NodeChainstate, NodeChainstateConfig};
use sleeppanda_consensus::node_config::NodeConfig;
use sleeppanda_consensus::node_runtime::{
    ExternalMinerContinuation, ExternalMinerPoll, NodeRuntime,
};
use sleeppanda_consensus::node_supervisor::{NodeSupervisor, NodeSupervisorExit, ShutdownHandle};
use sleeppanda_consensus::p2p_runtime::PeerTcpRuntime;
use sleeppanda_consensus::pow_engine::PowEngine;
use sleeppanda_consensus::randomx::RandomXEngine;
use sleeppanda_consensus::signing::NETWORK_ID_LENGTH;
use sleeppanda_consensus::transaction::{Transaction, TxOutput};
use sleeppanda_consensus::transaction_hash::TransactionEncodingLimits;
use sleeppanda_consensus::utxo::UtxoSet;
use sleeppanda_consensus::utxo_store::ChainstateJournal;
use sleeppanda_consensus::work_protocol::{
    decode_work, encode_work, encode_worker_result, WorkerResult,
};

struct AcceptAll;
impl PowEngine for AcceptAll {
    type Error = std::convert::Infallible;

    fn hash(&self, _key: &[u8], _input: &[u8]) -> Result<[u8; 32], Self::Error> {
        Ok([1; 32])
    }
}

fn runtime_fixture(root: &Path) -> NodeRuntime<RandomXEngine> {
    let block_limits = BlockEncodingLimits {
        max_block_bytes: 1_000_000,
        max_transactions: 10,
        max_transaction_bytes: 100_000,
    };
    let genesis = [0x71; 32];
    let genesis_block = Block {
        header: sleeppanda_consensus::header::BlockHeader {
            version: 1,
            previous_block_hash: [0; 32],
            transaction_merkle_root: [1; 32],
            timestamp: 1_700_000_000,
            target: [0xff; 32],
            nonce: 0,
        },
        transactions: vec![Transaction {
            version: 1,
            inputs: vec![],
            outputs: vec![TxOutput {
                value: 1,
                locking_script: vec![0x51],
            }],
            lock_time: 0,
        }
        .serialize()
        .unwrap()],
    };
    let validation = sleeppanda_consensus::block_validation::BlockValidationParams {
        network_pow_limit: [0xff; 32],
        retarget_interval: 2_016,
        target_timespan_seconds: 120_960,
        max_timespan_factor: 4,
        max_coinbase_transaction_bytes: 16_384,
        transaction_limits: TransactionEncodingLimits {
            max_encoded_bytes: 100_000,
            max_inputs: 100,
            max_outputs: 100,
            max_locking_script_bytes: 10_000,
            max_unlocking_data_bytes: 10_000,
        },
    };
    let store = BlockStore::open(root.join("blocks")).unwrap();
    store
        .put_block(&genesis, &genesis_block, block_limits)
        .unwrap();
    let journal = root.join("chainstate.wal");
    ChainstateJournal::initialize_v2_checkpoint(
        &journal,
        ChainTip {
            height: 0,
            hash: genesis,
            cumulative_subsidy_issued: 0,
        },
        &UtxoSet::new(),
    )
    .unwrap();
    let chainstate = NodeChainstate::recover_with_consensus(
        store,
        &journal,
        NodeChainstateConfig {
            genesis_block_hash: genesis,
            validation,
            network_id: [0x51; NETWORK_ID_LENGTH],
            block_limits,
            block_store_recovery_limits: BlockStoreRecoveryLimits::default(),
        },
        &UtxoSet::new(),
        &AcceptAll,
        1_700_000_100,
        |id, block, _transactions, _utxos| {
            Ok::<_, std::convert::Infallible>((
                IndexedBlock {
                    hash: *id,
                    parent_hash: block.header.previous_block_hash,
                    height: 0,
                    timestamp: block.header.timestamp,
                    target: block.header.target,
                    cumulative_subsidy_issued: 0,
                },
                sleeppanda_consensus::utxo::BlockUndo::default(),
            ))
        },
    )
    .unwrap();
    let mempool = Mempool::new(MempoolLimits::new(10, 100_000)).unwrap();
    let peers = PeerTcpRuntime::new(7, 2, 256, 256).unwrap();
    NodeRuntime::new(
        RandomXEngine::new(&genesis).unwrap(),
        chainstate,
        mempool,
        peers,
    )
}

#[test]
fn live_persistent_worker_rolls_over_to_fresh_coinbase_work() {
    let root = std::env::temp_dir().join(format!(
        "spnd-live-rollover-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut runtime = runtime_fixture(&root);
    // Start at the final nonce so a single real worker attempt exhausts
    // the complete nonce space represented by the node-owned work snapshot.
    let (initial_frame, _) = runtime
        .publish_mining_work_frame_at_nonce(
            vec![0x51],
            100_000,
            1_700_000_001,
            1_700_000_100,
            10,
            u64::MAX,
            1,
        )
        .unwrap();
    let mut exhausted_work = decode_work(&initial_frame).unwrap();
    exhausted_work.header.target = [0; 32];
    let exhausted_frame = encode_work(&exhausted_work).unwrap();
    let worker = Path::new(env!("CARGO_BIN_EXE_spnd-miner-worker"));
    runtime
        .start_external_miner_persistent(worker, &exhausted_frame, false)
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match runtime.poll_external_miner(1_700_000_250).unwrap() {
            ExternalMinerPoll::Running => {
                assert!(
                    Instant::now() < deadline,
                    "worker did not exhaust its initial job"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            ExternalMinerPoll::Exhausted => break,
            ExternalMinerPoll::WorkerFailed(error) => panic!("worker failed: {error}"),
            ExternalMinerPoll::Accepted(_, _) => {
                panic!("zero-target job unexpectedly found a candidate")
            }
            ExternalMinerPoll::TimeBudgetReached { .. } => {
                panic!("unbudgeted worker unexpectedly reached a time budget")
            }
        }
    }

    let continuation = runtime
        .rollover_external_miner_after_nonce_exhaustion(11, 1_700_000_200)
        .unwrap();
    assert_eq!(
        continuation,
        ExternalMinerContinuation::Continued {
            job_id: 11,
            next_nonce: 0
        }
    );

    let stale = encode_worker_result(&WorkerResult::Exhausted {
        job_id: 10,
        attempts: 1,
    })
    .unwrap();
    assert!(
        runtime
            .accept_miner_worker_result_frame(&stale, 1_700_000_250)
            .is_err(),
        "the previous job must be rejected after live rollover"
    );

    // The same persistent process receives the rebuilt job and produces a
    // candidate, proving rollover reached the worker rather than only the registry.
    let next_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match runtime.poll_external_miner(1_700_000_250).unwrap() {
            ExternalMinerPoll::Running => {
                assert!(
                    Instant::now() < next_deadline,
                    "worker did not process rolled-over job"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            ExternalMinerPoll::Accepted(_, _) => break,
            ExternalMinerPoll::WorkerFailed(error) => {
                panic!("rolled-over worker failed: {error}")
            }
            ExternalMinerPoll::Exhausted => {
                panic!("rolled-over job unexpectedly exhausted")
            }
            ExternalMinerPoll::TimeBudgetReached { .. } => {
                panic!("unbudgeted worker unexpectedly reached a time budget")
            }
        }
    }

    runtime.cancel_external_miner().unwrap();
    drop(runtime);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn live_persistent_worker_continues_after_elapsed_budget() {
    let root = std::env::temp_dir().join(format!(
        "spnd-live-budget-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut runtime = runtime_fixture(&root);
    let (frame, _) = runtime
        .publish_mining_work_frame_at_nonce(
            vec![0x51],
            100_000,
            1_700_000_001,
            1_700_000_100,
            10,
            0,
            100_000,
        )
        .unwrap();
    let mut work = decode_work(&frame).unwrap();
    work.header.target = [0; 32];
    let frame = encode_work(&work).unwrap();
    let mut config = NodeConfig::default();
    config.max_mining_cpu_millis = 1;
    let worker = Path::new(env!("CARGO_BIN_EXE_spnd-miner-worker"));
    runtime
        .start_external_miner_persistent_with_config(worker, &frame, false, &config)
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(30);
    let (job_id, attempts) = loop {
        match runtime.poll_external_miner(1_700_000_250).unwrap() {
            ExternalMinerPoll::Running => {
                assert!(
                    Instant::now() < deadline,
                    "worker did not reach elapsed budget"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            ExternalMinerPoll::TimeBudgetReached { job_id, attempts } => {
                break (job_id, attempts);
            }
            ExternalMinerPoll::WorkerFailed(error) => panic!("worker failed: {error}"),
            ExternalMinerPoll::Accepted(_, _) => {
                panic!("zero-target job unexpectedly found a candidate")
            }
            ExternalMinerPoll::Exhausted => {
                panic!("partial elapsed-budget batch was reported as exhausted")
            }
        }
    };
    assert_eq!(job_id, 10);
    assert!(attempts > 0);

    let continuation = runtime
        .continue_external_miner_after_time_budget(11)
        .unwrap();
    assert_eq!(
        continuation,
        ExternalMinerContinuation::Continued {
            job_id: 11,
            next_nonce: attempts
        }
    );

    let next_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match runtime.poll_external_miner(1_700_000_250).unwrap() {
            ExternalMinerPoll::Running => {
                assert!(
                    Instant::now() < next_deadline,
                    "worker did not resume partial work"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            ExternalMinerPoll::TimeBudgetReached {
                job_id,
                attempts: next_attempts,
            } => {
                assert_eq!(job_id, 11);
                assert!(next_attempts > 0);
                break;
            }
            ExternalMinerPoll::WorkerFailed(error) => panic!("continued worker failed: {error}"),
            ExternalMinerPoll::Accepted(_, _) => {
                break;
            }
            ExternalMinerPoll::Exhausted => {
                panic!("continued partial batch was reported as exhausted")
            }
        }
    }

    runtime.cancel_external_miner().unwrap();
    drop(runtime);
    std::fs::remove_dir_all(root).unwrap();
}


#[test]
fn supervised_runtime_shuts_down_and_persists_address_book() {
    let root = std::env::temp_dir().join(format!(
        "spnd-supervised-lifecycle-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut runtime = runtime_fixture(&root);
    let address_book_path = root.join("peers.json");
    let shutdown = ShutdownHandle::default();
    let supervisor =
        NodeSupervisor::new(Duration::from_secs(60), shutdown.clone()).unwrap();

    let (_address_book, report, shutdown_report, persistence_error) = runtime
        .run_supervised_with_loaded_address_book(
            &supervisor,
            &address_book_path,
            32,
            Duration::from_secs(1),
            Duration::from_secs(60),
            Instant::now(),
            |_runtime, _address_book| {
                shutdown.request_shutdown();
                Ok::<(), &'static str>(())
            },
        )
        .unwrap();

    assert_eq!(report.exit, NodeSupervisorExit::ShutdownRequested);
    assert_eq!(report.completed_cycles, 1);
    assert_eq!(report.cycle_error, None);
    assert_eq!(report.shutdown_error, None);
    assert!(
        shutdown_report.expect("runtime teardown must run").is_clean(),
        "runtime shutdown should complete cleanly"
    );
    assert!(
        persistence_error.is_none(),
        "address-book persistence should succeed: {persistence_error:?}"
    );
    assert!(
        address_book_path.is_file(),
        "address book must be persisted after teardown"
    );
    assert!(
        std::fs::metadata(&address_book_path).unwrap().len() > 0,
        "persisted address-book snapshot must not be empty"
    );

    drop(runtime);
    std::fs::remove_dir_all(root).unwrap();
}
