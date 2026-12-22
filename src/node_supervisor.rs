//! Small, synchronous process supervisor for bounded node-runtime cycles.
//!
//! This module deliberately owns no consensus or network configuration. The
//! caller supplies one bounded cycle and the shutdown action; the supervisor
//! provides cadence, an interruptible wait, and exactly-once teardown.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Errors while registering an operating-system interrupt handler.
pub type ShutdownSignalError = ctrlc::Error;

/// Cloneable shutdown request shared by the process entry point and supervisor.
#[derive(Clone, Debug, Default)]
pub struct ShutdownHandle {
    state: Arc<(Mutex<bool>, Condvar)>,
}

impl ShutdownHandle {
    /// Request shutdown and wake a supervisor blocked between polling cycles.
    pub fn request_shutdown(&self) {
        let (requested, wake) = &*self.state;
        let mut requested = requested
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *requested = true;
        wake.notify_all();
    }

    /// Register an OS signal handler that requests shutdown through this handle.
    ///
    /// On supported platforms, Ctrl-C and termination signals wake the supervisor
    /// immediately, allowing its normal exactly-once teardown path to run. The
    /// handler performs no cleanup itself; all teardown remains on the supervisor
    /// thread. Register this once during process startup.
    pub fn install_signal_handler(&self) -> Result<(), ShutdownSignalError> {
        let shutdown = self.clone();
        ctrlc::set_handler(move || shutdown.request_shutdown())
    }

    /// Whether shutdown has been requested.
    pub fn is_requested(&self) -> bool {
        let (requested, _) = &*self.state;
        *requested
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wait_for_request(&self, timeout: Duration) -> bool {
        let (requested, wake) = &*self.state;
        let requested = requested
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *requested {
            return true;
        }

        let (requested, _) = wake
            .wait_timeout_while(requested, timeout, |requested| !*requested)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *requested
    }
}

/// Work requested from an action-driven supervisor callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeSupervisorAction {
    /// Execute one bounded network/miner service cycle.
    Cycle,
    /// Perform teardown exactly once after the loop exits.
    Shutdown,
}

/// Why the supervised polling loop stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeSupervisorExit {
    ShutdownRequested,
    CycleFailed,
}

/// Outcome of one supervisor run. Teardown is attempted for both exit reasons.
#[derive(Debug)]
pub struct NodeSupervisorReport<E> {
    pub completed_cycles: u64,
    pub exit: NodeSupervisorExit,
    pub cycle_error: Option<E>,
    pub shutdown_error: Option<E>,
}

/// Validated cadence controller for a caller-owned bounded node cycle.
#[derive(Clone, Debug)]
pub struct NodeSupervisor {
    shutdown: ShutdownHandle,
    poll_interval: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeSupervisorConfigError {
    ZeroPollInterval,
}

impl NodeSupervisor {
    pub fn new(
        poll_interval: Duration,
        shutdown: ShutdownHandle,
    ) -> Result<Self, NodeSupervisorConfigError> {
        if poll_interval.is_zero() {
            return Err(NodeSupervisorConfigError::ZeroPollInterval);
        }
        Ok(Self {
            shutdown,
            poll_interval,
        })
    }

    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.shutdown.clone()
    }

    /// Run cycles and teardown through one callback, allowing a caller to
    /// safely borrow a runtime mutably for both actions without overlapping
    /// callback captures.
    pub fn run_with_action<F, E>(&self, mut action: F) -> NodeSupervisorReport<E>
    where
        F: FnMut(NodeSupervisorAction) -> Result<(), E>,
    {
        let mut completed_cycles = 0u64;
        let (exit, cycle_error) = loop {
            if self.shutdown.is_requested() {
                break (NodeSupervisorExit::ShutdownRequested, None);
            }

            match action(NodeSupervisorAction::Cycle) {
                Ok(()) => {
                    completed_cycles = completed_cycles.saturating_add(1);
                    if self.shutdown.wait_for_request(self.poll_interval) {
                        break (NodeSupervisorExit::ShutdownRequested, None);
                    }
                }
                Err(error) => break (NodeSupervisorExit::CycleFailed, Some(error)),
            }
        };

        let shutdown_error = action(NodeSupervisorAction::Shutdown).err();
        NodeSupervisorReport {
            completed_cycles,
            exit,
            cycle_error,
            shutdown_error,
        }
    }

    /// Run bounded cycles until shutdown is requested or a cycle fails.
    ///
    /// The first cycle runs immediately. Subsequent cycles are separated by
    /// an interruptible wait, so a shutdown request never has to wait for the
    /// full polling interval. The supplied shutdown callback runs exactly once
    /// after the loop exits, including when a cycle returns an error.
    pub fn run<C, S, E>(&self, mut cycle: C, shutdown: S) -> NodeSupervisorReport<E>
    where
        C: FnMut() -> Result<(), E>,
        S: FnOnce() -> Result<(), E>,
    {
        let mut completed_cycles = 0u64;
        let (exit, cycle_error) = loop {
            if self.shutdown.is_requested() {
                break (NodeSupervisorExit::ShutdownRequested, None);
            }

            match cycle() {
                Ok(()) => {
                    completed_cycles = completed_cycles.saturating_add(1);
                    if self.shutdown.wait_for_request(self.poll_interval) {
                        break (NodeSupervisorExit::ShutdownRequested, None);
                    }
                }
                Err(error) => break (NodeSupervisorExit::CycleFailed, Some(error)),
            }
        };

        let shutdown_error = shutdown().err();
        NodeSupervisorReport {
            completed_cycles,
            exit,
            cycle_error,
            shutdown_error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn rejects_zero_poll_interval() {
        assert_eq!(
            NodeSupervisor::new(Duration::ZERO, ShutdownHandle::default()).err(),
            Some(NodeSupervisorConfigError::ZeroPollInterval)
        );
    }

    #[test]
    fn request_interrupts_wait_and_runs_shutdown_once() {
        let shutdown = ShutdownHandle::default();
        let supervisor =
            NodeSupervisor::new(Duration::from_secs(60), shutdown.clone()).unwrap();
        let cycles = AtomicUsize::new(0);
        let teardowns = AtomicUsize::new(0);

        let report = supervisor.run(
            || {
                cycles.fetch_add(1, Ordering::SeqCst);
                shutdown.request_shutdown();
                Ok::<(), ()>(())
            },
            || {
                teardowns.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        );

        assert_eq!(report.exit, NodeSupervisorExit::ShutdownRequested);
        assert_eq!(report.completed_cycles, 1);
        assert_eq!(report.cycle_error, None);
        assert_eq!(report.shutdown_error, None);
        assert_eq!(cycles.load(Ordering::SeqCst), 1);
        assert_eq!(teardowns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn shutdown_requested_before_run_skips_cycles_but_tears_down_once() {
        let shutdown = ShutdownHandle::default();
        shutdown.request_shutdown();
        shutdown.request_shutdown();

        let supervisor =
            NodeSupervisor::new(Duration::from_secs(60), shutdown).unwrap();
        let cycles = AtomicUsize::new(0);
        let teardowns = AtomicUsize::new(0);

        let report = supervisor.run(
            || {
                cycles.fetch_add(1, Ordering::SeqCst);
                Ok::<(), ()>(())
            },
            || {
                teardowns.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        );

        assert_eq!(report.exit, NodeSupervisorExit::ShutdownRequested);
        assert_eq!(report.completed_cycles, 0);
        assert_eq!(report.cycle_error, None);
        assert_eq!(report.shutdown_error, None);
        assert_eq!(cycles.load(Ordering::SeqCst), 0);
        assert_eq!(teardowns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cycle_failure_still_runs_shutdown() {
        let supervisor =
            NodeSupervisor::new(Duration::from_millis(1), ShutdownHandle::default()).unwrap();
        let teardowns = AtomicUsize::new(0);

        let report = supervisor.run(
            || Err::<(), _>("poll failed"),
            || {
                teardowns.fetch_add(1, Ordering::SeqCst);
                Ok::<(), &'static str>(())
            },
        );

        assert_eq!(report.exit, NodeSupervisorExit::CycleFailed);
        assert_eq!(report.completed_cycles, 0);
        assert_eq!(report.cycle_error, Some("poll failed"));
        assert_eq!(report.shutdown_error, None);
        assert_eq!(teardowns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn action_callback_runs_teardown_once_after_shutdown_request() {
        let shutdown = ShutdownHandle::default();
        let supervisor =
            NodeSupervisor::new(Duration::from_secs(60), shutdown.clone()).unwrap();
        let actions = std::sync::Mutex::new(Vec::new());

        let report = supervisor.run_with_action(|action| {
            actions.lock().unwrap().push(action);
            if action == NodeSupervisorAction::Cycle {
                shutdown.request_shutdown();
            }
            Ok::<(), ()>(())
        });

        assert_eq!(report.exit, NodeSupervisorExit::ShutdownRequested);
        assert_eq!(report.completed_cycles, 1);
        assert_eq!(
            *actions.lock().unwrap(),
            vec![NodeSupervisorAction::Cycle, NodeSupervisorAction::Shutdown]
        );
    }

    #[test]
    fn action_callback_tears_down_after_cycle_error() {
        let supervisor =
            NodeSupervisor::new(Duration::from_millis(1), ShutdownHandle::default()).unwrap();
        let actions = std::sync::Mutex::new(Vec::new());

        let report = supervisor.run_with_action(|action| {
            actions.lock().unwrap().push(action);
            match action {
                NodeSupervisorAction::Cycle => Err("cycle failed"),
                NodeSupervisorAction::Shutdown => Ok(()),
            }
        });

        assert_eq!(report.exit, NodeSupervisorExit::CycleFailed);
        assert_eq!(report.cycle_error, Some("cycle failed"));
        assert_eq!(report.shutdown_error, None);
        assert_eq!(
            *actions.lock().unwrap(),
            vec![NodeSupervisorAction::Cycle, NodeSupervisorAction::Shutdown]
        );
    }

    #[test]
    fn reports_shutdown_failure_without_losing_cycle_count() {
        let shutdown = ShutdownHandle::default();
        let supervisor =
            NodeSupervisor::new(Duration::from_millis(1), shutdown.clone()).unwrap();

        let report = supervisor.run(
            || {
                shutdown.request_shutdown();
                Ok::<(), &'static str>(())
            },
            || Err("teardown failed"),
        );

        assert_eq!(report.completed_cycles, 1);
        assert_eq!(report.exit, NodeSupervisorExit::ShutdownRequested);
        assert_eq!(report.shutdown_error, Some("teardown failed"));
    }
}
