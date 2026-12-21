//! Process-wide resource accounting primitives for the node supervisor.
//!
//! These counters are deliberately policy-driven: callers must choose limits
//! and reserve/release around every resource lifecycle. They do not, by
//! themselves, make the current peer runtime globally bounded.

use std::fmt;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct BudgetState {
    limits: NodeResourceLimits,
    usage: NodeResourceUsage,
}

/// Resource classes that must be accounted for across the whole node process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeResource {
    PeerConnections,
    QueuedBytes,
    OutstandingRequests,
    ValidationUnits,
    BlockStorageBytes,
    MiningCpuMillis,
}

/// Operator-selected aggregate ceilings. Zero is a valid way to disable a
/// resource class; callers should reject configurations that cannot operate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NodeResourceLimits {
    pub peer_connections: usize,
    pub queued_bytes: usize,
    pub outstanding_requests: usize,
    pub validation_units: usize,
    pub block_storage_bytes: usize,
    pub mining_cpu_millis: usize,
}

impl NodeResourceLimits {
    fn for_resource(self, resource: NodeResource) -> usize {
        match resource {
            NodeResource::PeerConnections => self.peer_connections,
            NodeResource::QueuedBytes => self.queued_bytes,
            NodeResource::OutstandingRequests => self.outstanding_requests,
            NodeResource::ValidationUnits => self.validation_units,
            NodeResource::BlockStorageBytes => self.block_storage_bytes,
            NodeResource::MiningCpuMillis => self.mining_cpu_millis,
        }
    }
}

/// Current aggregate reservations held by the process.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NodeResourceUsage {
    pub peer_connections: usize,
    pub queued_bytes: usize,
    pub outstanding_requests: usize,
    pub validation_units: usize,
    pub block_storage_bytes: usize,
    pub mining_cpu_millis: usize,
}

impl NodeResourceUsage {
    fn for_resource(self, resource: NodeResource) -> usize {
        match resource {
            NodeResource::PeerConnections => self.peer_connections,
            NodeResource::QueuedBytes => self.queued_bytes,
            NodeResource::OutstandingRequests => self.outstanding_requests,
            NodeResource::ValidationUnits => self.validation_units,
            NodeResource::BlockStorageBytes => self.block_storage_bytes,
            NodeResource::MiningCpuMillis => self.mining_cpu_millis,
        }
    }

    fn set(&mut self, resource: NodeResource, value: usize) {
        match resource {
            NodeResource::PeerConnections => self.peer_connections = value,
            NodeResource::QueuedBytes => self.queued_bytes = value,
            NodeResource::OutstandingRequests => self.outstanding_requests = value,
            NodeResource::ValidationUnits => self.validation_units = value,
            NodeResource::BlockStorageBytes => self.block_storage_bytes = value,
            NodeResource::MiningCpuMillis => self.mining_cpu_millis = value,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeResourceBudgetError {
    LimitExceeded {
        resource: NodeResource,
        requested: usize,
        used: usize,
        limit: usize,
    },
    CounterOverflow(NodeResource),
    ReleaseExceedsUsage {
        resource: NodeResource,
        requested: usize,
        used: usize,
    },
}

impl fmt::Display for NodeResourceBudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LimitExceeded { resource, requested, used, limit } => write!(
                f,
                "{resource:?} budget exceeded: requested {requested}, used {used}, limit {limit}"
            ),
            Self::CounterOverflow(resource) => {
                write!(f, "{resource:?} usage counter overflow")
            }
            Self::ReleaseExceedsUsage { resource, requested, used } => write!(
                f,
                "cannot release {requested} {resource:?}; only {used} reserved"
            ),
        }
    }
}

impl std::error::Error for NodeResourceBudgetError {}

/// Cloneable process-wide budget handle. Clones share one synchronized ledger,
/// allowing independent resource owners to reserve and release atomically.
#[derive(Clone, Debug)]
pub struct NodeResourceBudget {
    state: Arc<Mutex<BudgetState>>,
}

impl NodeResourceBudget {
    pub fn new(limits: NodeResourceLimits) -> Self {
        Self {
            state: Arc::new(Mutex::new(BudgetState {
                limits,
                usage: NodeResourceUsage::default(),
            })),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, BudgetState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn limits(&self) -> NodeResourceLimits {
        self.lock_state().limits
    }

    pub fn usage(&self) -> NodeResourceUsage {
        self.lock_state().usage
    }

    pub fn available(&self, resource: NodeResource) -> usize {
        let state = self.lock_state();
        state.limits.for_resource(resource)
            .saturating_sub(state.usage.for_resource(resource))
    }

    pub fn reserve(
        &mut self,
        resource: NodeResource,
        amount: usize,
    ) -> Result<(), NodeResourceBudgetError> {
        let mut state = self.lock_state();
        let used = state.usage.for_resource(resource);
        let next = used.checked_add(amount)
            .ok_or(NodeResourceBudgetError::CounterOverflow(resource))?;
        let limit = state.limits.for_resource(resource);
        if next > limit {
            return Err(NodeResourceBudgetError::LimitExceeded {
                resource, requested: amount, used, limit,
            });
        }
        state.usage.set(resource, next);
        Ok(())
    }

    pub fn release(
        &mut self,
        resource: NodeResource,
        amount: usize,
    ) -> Result<(), NodeResourceBudgetError> {
        let mut state = self.lock_state();
        let used = state.usage.for_resource(resource);
        let next = used.checked_sub(amount).ok_or(
            NodeResourceBudgetError::ReleaseExceedsUsage {
                resource, requested: amount, used,
            },
        )?;
        state.usage.set(resource, next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> NodeResourceLimits {
        NodeResourceLimits {
            peer_connections: 2,
            queued_bytes: 1024,
            outstanding_requests: 4,
            validation_units: 8,
            block_storage_bytes: 4096,
            mining_cpu_millis: 100,
        }
    }

    #[test]
    fn reservations_enforce_aggregate_limits_and_release_capacity() {
        let mut budget = NodeResourceBudget::new(limits());
        budget.reserve(NodeResource::PeerConnections, 2).unwrap();
        assert_eq!(budget.available(NodeResource::PeerConnections), 0);
        assert_eq!(
            budget.reserve(NodeResource::PeerConnections, 1),
            Err(NodeResourceBudgetError::LimitExceeded {
                resource: NodeResource::PeerConnections,
                requested: 1,
                used: 2,
                limit: 2,
            })
        );

        budget.release(NodeResource::PeerConnections, 1).unwrap();
        assert_eq!(budget.available(NodeResource::PeerConnections), 1);
        budget.reserve(NodeResource::PeerConnections, 1).unwrap();
        assert_eq!(budget.usage().peer_connections, 2);
    }

    #[test]
    fn every_resource_class_has_an_independent_ceiling() {
        let mut budget = NodeResourceBudget::new(limits());
        for (resource, amount) in [
            (NodeResource::QueuedBytes, 1024),
            (NodeResource::OutstandingRequests, 4),
            (NodeResource::ValidationUnits, 8),
            (NodeResource::BlockStorageBytes, 4096),
            (NodeResource::MiningCpuMillis, 100),
        ] {
            budget.reserve(resource, amount).unwrap();
            assert_eq!(budget.available(resource), 0);
            assert!(matches!(
                budget.reserve(resource, 1),
                Err(NodeResourceBudgetError::LimitExceeded { .. })
            ));
        }
    }

    #[test]
    fn failed_release_does_not_corrupt_usage() {
        let mut budget = NodeResourceBudget::new(limits());
        budget.reserve(NodeResource::QueuedBytes, 100).unwrap();
        assert!(matches!(
            budget.release(NodeResource::QueuedBytes, 101),
            Err(NodeResourceBudgetError::ReleaseExceedsUsage { .. })
        ));
        assert_eq!(budget.usage().queued_bytes, 100);
    }

    #[test]
    fn zero_amount_is_a_noop_and_zero_limit_disables_reservations() {
        let mut configured = limits();
        configured.mining_cpu_millis = 0;
        let mut budget = NodeResourceBudget::new(configured);
        budget.reserve(NodeResource::PeerConnections, 0).unwrap();
        assert_eq!(
            budget.reserve(NodeResource::MiningCpuMillis, 1),
            Err(NodeResourceBudgetError::LimitExceeded {
                resource: NodeResource::MiningCpuMillis,
                requested: 1,
                used: 0,
                limit: 0,
            })
        );
    }
}
