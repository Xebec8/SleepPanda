//! Validated operational settings for a future node process.
//!
//! These settings deliberately do not include consensus parameters, genesis,
//! storage backend, or peer handshake policy. Those must be selected from a
//! trusted network profile rather than inferred from user-facing CLI input.

use std::net::SocketAddr;
use std::time::Duration;

/// Process-level limits and listener settings that are safe to tune operationally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeConfig {
    /// TCP address for inbound peer connections.
    pub listen_addr: SocketAddr,
    /// Maximum number of concurrently registered peers.
    pub max_peers: usize,
    /// Cadence for the caller-owned event loop.
    pub poll_interval: Duration,
    /// Upper bound for the number of outbound connection attempts in flight.
    pub max_outbound_attempts: usize,
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            listen_addr: "127.0.0.1:18444"
                .parse()
                .expect("static default socket address is valid"),
            max_peers: 32,
            poll_interval: Duration::from_millis(10),
            max_outbound_attempts: 8,
        }
    }
}

/// A configuration value outside the accepted operational bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeConfigError {
    ZeroMaxPeers,
    ZeroPollInterval,
    ZeroOutboundAttempts,
    OutboundAttemptsExceedPeerLimit,
}

impl NodeConfig {
    /// Validate limits before creating listeners or scheduling peer activity.
    pub fn validate(&self) -> Result<(), NodeConfigError> {
        if self.max_peers == 0 {
            return Err(NodeConfigError::ZeroMaxPeers);
        }
        if self.poll_interval.is_zero() {
            return Err(NodeConfigError::ZeroPollInterval);
        }
        if self.max_outbound_attempts == 0 {
            return Err(NodeConfigError::ZeroOutboundAttempts);
        }
        if self.max_outbound_attempts > self.max_peers {
            return Err(NodeConfigError::OutboundAttemptsExceedPeerLimit);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_loopback_only() {
        let config = NodeConfig::default();
        assert_eq!(config.validate(), Ok(()));
        assert!(config.listen_addr.ip().is_loopback());
        assert_eq!(config.max_peers, 32);
        assert_eq!(config.max_outbound_attempts, 8);
    }

    #[test]
    fn rejects_zero_peer_limit() {
        let config = NodeConfig {
            max_peers: 0,
            ..NodeConfig::default()
        };
        assert_eq!(config.validate(), Err(NodeConfigError::ZeroMaxPeers));
    }

    #[test]
    fn rejects_zero_poll_interval() {
        let config = NodeConfig {
            poll_interval: Duration::ZERO,
            ..NodeConfig::default()
        };
        assert_eq!(config.validate(), Err(NodeConfigError::ZeroPollInterval));
    }

    #[test]
    fn rejects_zero_outbound_attempts() {
        let config = NodeConfig {
            max_outbound_attempts: 0,
            ..NodeConfig::default()
        };
        assert_eq!(
            config.validate(),
            Err(NodeConfigError::ZeroOutboundAttempts)
        );
    }

    #[test]
    fn outbound_limit_cannot_exceed_peer_limit() {
        let config = NodeConfig {
            max_peers: 4,
            max_outbound_attempts: 5,
            ..NodeConfig::default()
        };
        assert_eq!(
            config.validate(),
            Err(NodeConfigError::OutboundAttemptsExceedPeerLimit)
        );
    }
}
