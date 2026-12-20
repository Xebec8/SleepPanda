//! Node-side lifecycle management for one-shot external miner workers.
//!
//! A worker is launched for exactly one immutable work frame. Replacing or
//! invalidating that work kills and reaps the old child process; the worker
//! cannot consume a replacement job while it is hashing. Returned bytes are
//! still untrusted and must be passed to NodeRuntime's full result-validation
//! path. This module does not create or choose consensus work.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

const FRAME_HEADER_SIZE: usize = 10;
const MAX_WORKER_FRAME_SIZE: usize = FRAME_HEADER_SIZE + 256;

struct ActiveWorker {
    child: Child,
    output: Receiver<Result<Vec<u8>, String>>,
    pending_output: Option<Result<Vec<u8>, String>>,
}

/// Result of polling the currently active worker.
#[derive(Debug, PartialEq, Eq)]
pub enum WorkerPoll {
    /// The worker is still running and has not produced a complete result.
    Running,
    /// One bounded result frame is ready for NodeRuntime validation.
    Result(Vec<u8>),
    /// The worker failed, exited unsuccessfully, or emitted invalid output.
    Failed(String),
}

/// Owns at most one external miner process.
///
/// The executable should be the repository's `spnd-miner-worker` binary.
/// A fresh process is started for each work frame so cancellation is an
/// operating-system process operation, not a best-effort protocol message.
#[derive(Default)]
pub struct MinerProcessSupervisor {
    active: Option<ActiveWorker>,
}

impl MinerProcessSupervisor {
    /// Start a one-shot worker for an already node-built and encoded work frame.
    /// Any previous worker is killed and reaped before the replacement starts.
    pub fn start(
        &mut self,
        executable: &Path,
        work_frame: &[u8],
        full_memory: bool,
    ) -> io::Result<()> {
        self.cancel()?;

        let mut command = Command::new(executable);
        if full_memory {
            command.arg("--fast");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        let write_result = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("worker stdin was not piped"))
            .and_then(|mut input| input.write_all(work_frame));

        if let Err(error) = write_result {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }

        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("worker stdout was not piped"));
        };
        let (sender, output) = mpsc::channel();
        let reader = thread::Builder::new()
            .name("spnd-miner-output".into())
            .spawn(move || {
                let result = read_bounded_worker_result(&mut stdout);
                let _ = sender.send(result);
            });
        if let Err(error) = reader {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }

        self.active = Some(ActiveWorker {
            child,
            output,
            pending_output: None,
        });
        Ok(())
    }

    /// Poll without blocking the node event loop.
    ///
    /// Once stdout closes, the child is reaped and its exit status checked
    /// before a result is returned. A successful process with no result frame
    /// is treated as a worker failure.
    pub fn poll(&mut self) -> WorkerPoll {
        let Some(active) = self.active.as_mut() else {
            return WorkerPoll::Failed("no miner worker is active".into());
        };

        if active.pending_output.is_none() {
            match active.output.try_recv() {
                Ok(output) => active.pending_output = Some(output),
                Err(TryRecvError::Disconnected) => {
                    if let Some(mut active) = self.active.take() {
                        match active.child.try_wait() {
                            Ok(Some(_)) => {}
                            Ok(None) => {
                                let _ = active.child.kill();
                                let _ = active.child.wait();
                            }
                            Err(_) => {
                                let _ = active.child.kill();
                                let _ = active.child.wait();
                            }
                        }
                    }
                    return WorkerPoll::Failed("miner worker output thread stopped".into());
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        // A malformed/truncated result or stdout read failure is terminal.
        // Do not leave a child running indefinitely after it has closed or
        // corrupted its output stream while retaining the process handle.
        if let Some(Err(error)) = active.pending_output.as_ref() {
            let error = error.clone();
            if let Some(mut active) = self.active.take() {
                let _ = active.child.kill();
                let _ = active.child.wait();
            }
            return WorkerPoll::Failed(error);
        }

        match active.child.try_wait() {
            Ok(Some(status)) => {
                // The child may have exited just before the reader thread has
                // delivered its final frame. Never wait synchronously here:
                // poll() is called from the node event loop, and inherited pipe
                // handles can otherwise keep recv() blocked indefinitely.
                let output = match active.pending_output.take() {
                    Some(output) => Some(output),
                    None => match active.output.try_recv() {
                        Ok(output) => Some(output),
                        Err(TryRecvError::Empty) => return WorkerPoll::Running,
                        Err(TryRecvError::Disconnected) => None,
                    },
                };
                let _active = self.active.take().expect("active worker exists");
                match (output, status.success()) {
                    (Some(Ok(frame)), true) => WorkerPoll::Result(frame),
                    (Some(Ok(_)), false) => {
                        WorkerPoll::Failed(format!("miner worker exited with {status}"))
                    }
                    (Some(Err(error)), _) => WorkerPoll::Failed(error),
                    (None, _) => WorkerPoll::Failed(format!(
                        "miner worker exited with {status} and produced no result"
                    )),
                }
            }
            Ok(None) => WorkerPoll::Running,
            Err(error) => {
                // A child whose status cannot be inspected must not remain
                // detached from the supervisor's lifecycle. Take ownership,
                // attempt to stop it, and reap it before reporting failure.
                if let Some(mut active) = self.active.take() {
                    let _ = active.child.kill();
                    let _ = active.child.wait();
                }
                WorkerPoll::Failed(format!("could not inspect miner worker: {error}"))
            }
        }
    }

    /// Kill and reap the active worker, if any. Safe to call repeatedly.
    pub fn cancel(&mut self) -> io::Result<()> {
        if let Some(mut active) = self.active.take() {
            match active.child.try_wait() {
                Ok(Some(_)) => {}
                Ok(None) => {
                    if let Err(kill_error) = active.child.kill() {
                        let _ = active.child.wait();
                        return Err(kill_error);
                    }
                    let _ = active.child.wait()?;
                }
                Err(wait_error) => {
                    // Do not drop an owned child merely because its status
                    // could not be inspected; make a best-effort stop/reap.
                    let _ = active.child.kill();
                    let _ = active.child.wait();
                    return Err(wait_error);
                }
            }
        }
        Ok(())
    }

    /// Whether a child process is currently owned by this supervisor.
    pub fn is_active(&mut self) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        matches!(active.child.try_wait(), Ok(None))
    }
}

impl Drop for MinerProcessSupervisor {
    fn drop(&mut self) {
        let _ = self.cancel();
    }
}

/// Read exactly one bounded result frame and require EOF immediately after it.
fn read_bounded_worker_result<R: Read>(input: &mut R) -> Result<Vec<u8>, String> {
    let mut header = [0u8; FRAME_HEADER_SIZE];
    input
        .read_exact(&mut header)
        .map_err(|error| format!("missing or truncated worker result header: {error}"))?;
    if &header[..4] != b"SPNW" || header[4] != 1 || header[5] != 3 {
        return Err("worker emitted an invalid result frame header".into());
    }
    let payload_len =
        u32::from_le_bytes(header[6..10].try_into().expect("fixed frame header")) as usize;
    if payload_len > MAX_WORKER_FRAME_SIZE - FRAME_HEADER_SIZE {
        return Err("worker result exceeds the protocol size limit".into());
    }

    let mut frame = Vec::with_capacity(FRAME_HEADER_SIZE + payload_len);
    frame.extend_from_slice(&header);
    frame.resize(FRAME_HEADER_SIZE + payload_len, 0);
    input
        .read_exact(&mut frame[FRAME_HEADER_SIZE..])
        .map_err(|error| format!("truncated worker result payload: {error}"))?;

    let mut trailing = [0u8; 1];
    match input.read(&mut trailing) {
        Ok(0) => Ok(frame),
        Ok(_) => Err("worker emitted trailing bytes after its result".into()),
        Err(error) => Err(format!("could not verify worker output EOF: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work_protocol::{encode_worker_result, WorkerResult};

    fn exhaustion_frame() -> Vec<u8> {
        encode_worker_result(&WorkerResult::Exhausted {
            job_id: 9,
            attempts: 10,
        })
        .unwrap()
    }

    #[test]
    fn bounded_reader_accepts_one_complete_result_and_eof() {
        let frame = exhaustion_frame();
        assert_eq!(read_bounded_worker_result(&mut frame.as_slice()), Ok(frame));
    }

    #[test]
    fn bounded_reader_rejects_truncated_and_trailing_output() {
        let mut truncated = exhaustion_frame();
        truncated.pop();
        assert!(read_bounded_worker_result(&mut truncated.as_slice()).is_err());

        let mut trailing = exhaustion_frame();
        trailing.push(0);
        assert!(read_bounded_worker_result(&mut trailing.as_slice()).is_err());
    }

    #[test]
    fn bounded_reader_rejects_oversized_payload_before_allocation() {
        let mut header = *b"SPNW\x01\x03\x00\x00\x00\x00";
        header[6..10].copy_from_slice(&257u32.to_le_bytes());
        assert!(read_bounded_worker_result(&mut header.as_slice()).is_err());
    }

    #[test]
    fn bounded_reader_rejects_wrong_message_kind() {
        let mut frame = exhaustion_frame();
        frame[5] = 1;
        assert!(read_bounded_worker_result(&mut frame.as_slice()).is_err());
    }
}
