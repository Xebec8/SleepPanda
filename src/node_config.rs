//! Validated operational settings for a future node process.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::time::Duration;
use crate::node_resource_budget::{NodeResourceBudget, NodeResourceLimits};
use crate::p2p_session::PeerInboundRateLimit;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeConfig {
    pub listen_addr: SocketAddr,
    pub max_peers: usize,
    pub poll_interval: Duration,
    pub max_outbound_attempts: usize,
    pub max_queued_bytes: usize,
    pub max_outstanding_requests: usize,
    pub max_validation_units: usize,
    pub max_block_storage_bytes: usize,
    pub max_mining_cpu_millis: usize,
    pub peer_inbound_rate_limit: Option<PeerInboundRateLimit>,
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            listen_addr: "127.0.0.1:18444".parse().expect("valid default"),
            max_peers: 32,
            poll_interval: Duration::from_millis(10),
            max_outbound_attempts: 8,
            // Compatibility defaults remain unbounded until deployment-specific ceilings are configured.
            max_queued_bytes: usize::MAX,
            max_outstanding_requests: usize::MAX,
            max_validation_units: usize::MAX,
            max_block_storage_bytes: usize::MAX,
            max_mining_cpu_millis: usize::MAX,
            peer_inbound_rate_limit: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeConfigError {
    ZeroMaxPeers,
    ZeroPollInterval,
    ZeroOutboundAttempts,
    OutboundAttemptsExceedPeerLimit,
    MissingArgumentValue(&'static str),
    InvalidListenAddress,
    InvalidNumber(&'static str),
    UnknownArgument(String),
    DuplicateArgument(&'static str),
    HelpRequested,
    MalformedConfigLine(usize),
    UnknownConfigKey(String),
    DuplicateConfigKey(String),
    ConfigFileReadError(String),
    DuplicateConfigPath,
}


fn parse_peer_inbound_rate(value: &str) -> Result<PeerInboundRateLimit, NodeConfigError> {
    let parts = value.split(',').collect::<Vec<_>>();
    if parts.len() != 4 {
        return Err(NodeConfigError::InvalidNumber("--peer-inbound-rate"));
    }
    let policy = PeerInboundRateLimit {
        messages_per_second: parts[0].parse().map_err(|_| NodeConfigError::InvalidNumber("--peer-inbound-rate"))?,
        message_burst: parts[1].parse().map_err(|_| NodeConfigError::InvalidNumber("--peer-inbound-rate"))?,
        bytes_per_second: parts[2].parse().map_err(|_| NodeConfigError::InvalidNumber("--peer-inbound-rate"))?,
        byte_burst: parts[3].parse().map_err(|_| NodeConfigError::InvalidNumber("--peer-inbound-rate"))?,
    };
    policy.validate().map_err(|_| NodeConfigError::InvalidNumber("--peer-inbound-rate"))
}

impl NodeConfig {
    pub fn from_args<I, S>(args: I) -> Result<Self, NodeConfigError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut config = Self::default();
        let mut seen_options = HashSet::new();
        let mut args = args.into_iter().map(Into::into);

        while let Some(option) = args.next() {
            if option == "--help" || option == "-h" {
                return Err(NodeConfigError::HelpRequested);
            }

            let option_name = match option.as_str() {
                "--listen" => Some("--listen"),
                "--max-peers" => Some("--max-peers"),
                "--poll-ms" => Some("--poll-ms"),
                "--max-outbound" => Some("--max-outbound"),
                "--max-queued-bytes" => Some("--max-queued-bytes"),
                "--max-outstanding-requests" => Some("--max-outstanding-requests"),
                "--max-validation-units" => Some("--max-validation-units"),
                "--max-block-storage-bytes" => Some("--max-block-storage-bytes"),
                "--max-mining-cpu-millis" => Some("--max-mining-cpu-millis"),
                "--peer-inbound-rate" => Some("--peer-inbound-rate"),
                _ => None,
            };
            if let Some(name) = option_name {
                if !seen_options.insert(name) {
                    return Err(NodeConfigError::DuplicateArgument(name));
                }
            }

            let value = args.next().ok_or_else(|| match option.as_str() {
                "--listen" => NodeConfigError::MissingArgumentValue("--listen"),
                "--max-peers" => NodeConfigError::MissingArgumentValue("--max-peers"),
                "--poll-ms" => NodeConfigError::MissingArgumentValue("--poll-ms"),
                "--max-outbound" => NodeConfigError::MissingArgumentValue("--max-outbound"),
                "--max-queued-bytes" => NodeConfigError::MissingArgumentValue("--max-queued-bytes"),
                "--max-outstanding-requests" => NodeConfigError::MissingArgumentValue("--max-outstanding-requests"),
                "--max-validation-units" => NodeConfigError::MissingArgumentValue("--max-validation-units"),
                "--max-block-storage-bytes" => NodeConfigError::MissingArgumentValue("--max-block-storage-bytes"),
                "--max-mining-cpu-millis" => NodeConfigError::MissingArgumentValue("--max-mining-cpu-millis"),
                "--peer-inbound-rate" => NodeConfigError::MissingArgumentValue("--peer-inbound-rate"),
                _ => NodeConfigError::UnknownArgument(option.clone()),
            })?;
            if value.starts_with("--") {
                return Err(NodeConfigError::MissingArgumentValue(match option.as_str() {
                    "--listen" => "--listen",
                    "--max-peers" => "--max-peers",
                    "--poll-ms" => "--poll-ms",
                    "--max-outbound" => "--max-outbound",
                    "--max-queued-bytes" => "--max-queued-bytes",
                    "--max-outstanding-requests" => "--max-outstanding-requests",
                    "--max-validation-units" => "--max-validation-units",
                    "--max-block-storage-bytes" => "--max-block-storage-bytes",
                    "--max-mining-cpu-millis" => "--max-mining-cpu-millis",
                    "--peer-inbound-rate" => "--peer-inbound-rate",
                    _ => return Err(NodeConfigError::UnknownArgument(option)),
                }));
            }

            match option.as_str() {
                "--listen" => {
                    config.listen_addr = value
                        .parse()
                        .map_err(|_| NodeConfigError::InvalidListenAddress)?;
                }
                "--max-peers" => {
                    config.max_peers = value
                        .parse()
                        .map_err(|_| NodeConfigError::InvalidNumber("--max-peers"))?;
                }
                "--poll-ms" => {
                    config.poll_interval = Duration::from_millis(
                        value
                            .parse()
                            .map_err(|_| NodeConfigError::InvalidNumber("--poll-ms"))?,
                    );
                }
                "--max-queued-bytes" => config.max_queued_bytes = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-queued-bytes"))?,
                "--max-outstanding-requests" => config.max_outstanding_requests = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-outstanding-requests"))?,
                "--max-validation-units" => config.max_validation_units = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-validation-units"))?,
                "--max-block-storage-bytes" => config.max_block_storage_bytes = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-block-storage-bytes"))?,
                "--max-mining-cpu-millis" => config.max_mining_cpu_millis = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-mining-cpu-millis"))?,
                "--peer-inbound-rate" => config.peer_inbound_rate_limit = Some(parse_peer_inbound_rate(&value)?),
                "--max-outbound" => {
                    config.max_outbound_attempts = value
                        .parse()
                        .map_err(|_| NodeConfigError::InvalidNumber("--max-outbound"))?;
                }
                _ => return Err(NodeConfigError::UnknownArgument(option)),
            }
        }

        config.validate()?;
        Ok(config)
    }

    /// Parse process arguments, supporting an optional --config PATH.
    /// Remaining operational options override values loaded from that file.
    pub fn from_process_args<I, S>(args: I) -> Result<Self, NodeConfigError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut args = args.into_iter().map(Into::into);
        let mut config_path = None;
        let mut operational = Vec::new();

        while let Some(option) = args.next() {
            if option == "--help" || option == "-h" {
                return Err(NodeConfigError::HelpRequested);
            }
            if option == "--config" {
                if config_path.is_some() {
                    return Err(NodeConfigError::DuplicateConfigPath);
                }
                let path = args
                    .next()
                    .ok_or(NodeConfigError::MissingArgumentValue("--config"))?;
                if path.starts_with("--") {
                    return Err(NodeConfigError::MissingArgumentValue("--config"));
                }
                config_path = Some(path);
            } else if matches!(
                option.as_str(),
                "--listen" | "--max-peers" | "--poll-ms" | "--max-outbound"
                    | "--max-queued-bytes" | "--max-outstanding-requests"
                    | "--max-validation-units" | "--max-block-storage-bytes"
                    | "--max-mining-cpu-millis" | "--peer-inbound-rate"
            ) {
                let value = args.next().ok_or_else(|| {
                    NodeConfigError::MissingArgumentValue(match option.as_str() {
                        "--listen" => "--listen",
                        "--max-peers" => "--max-peers",
                        "--poll-ms" => "--poll-ms",
                        "--max-queued-bytes" => "--max-queued-bytes",
                        "--max-outstanding-requests" => "--max-outstanding-requests",
                        "--max-validation-units" => "--max-validation-units",
                        "--max-block-storage-bytes" => "--max-block-storage-bytes",
                        "--max-mining-cpu-millis" => "--max-mining-cpu-millis",
                        "--peer-inbound-rate" => "--peer-inbound-rate",
                        _ => "--max-outbound",
                    })
                })?;
                if value.starts_with("--") {
                    return Err(NodeConfigError::MissingArgumentValue(match option.as_str() {
                        "--listen" => "--listen",
                        "--max-peers" => "--max-peers",
                        "--poll-ms" => "--poll-ms",
                        "--max-queued-bytes" => "--max-queued-bytes",
                        "--max-outstanding-requests" => "--max-outstanding-requests",
                        "--max-validation-units" => "--max-validation-units",
                        "--max-block-storage-bytes" => "--max-block-storage-bytes",
                        "--max-mining-cpu-millis" => "--max-mining-cpu-millis",
                        "--peer-inbound-rate" => "--peer-inbound-rate",
                        _ => "--max-outbound",
                    }));
                }
                operational.push(option.clone());
                operational.push(value);
            } else {
                operational.push(option);
            }
        }

        match config_path {
            Some(path) => Self::from_config_path_and_args(path, operational),
            None => Self::from_args(operational),
        }
    }

    /// Parse a simple key=value configuration file, starting from defaults.
    /// Blank lines and lines beginning with # are ignored.
    pub fn from_config_str(input: &str) -> Result<Self, NodeConfigError> {
        let mut config = Self::default();
        let mut seen_keys = HashSet::new();
        for (index, raw_line) in input.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .ok_or(NodeConfigError::MalformedConfigLine(index + 1))?;
            let key = key.trim();
            let value = value.trim();
            if !seen_keys.insert(key.to_owned()) {
                return Err(NodeConfigError::DuplicateConfigKey(key.to_owned()));
            }
            match key {
                "listen" => {
                    config.listen_addr = value
                        .parse()
                        .map_err(|_| NodeConfigError::InvalidListenAddress)?;
                }
                "max_peers" => {
                    config.max_peers = value
                        .parse()
                        .map_err(|_| NodeConfigError::InvalidNumber("max_peers"))?;
                }
                "poll_ms" => {
                    config.poll_interval = Duration::from_millis(
                        value
                            .parse()
                            .map_err(|_| NodeConfigError::InvalidNumber("poll_ms"))?,
                    );
                }
                "max_outbound" => {
                    config.max_outbound_attempts = value
                        .parse()
                        .map_err(|_| NodeConfigError::InvalidNumber("max_outbound"))?;
                }
                "max_queued_bytes" => config.max_queued_bytes = value.parse().map_err(|_| NodeConfigError::InvalidNumber("max_queued_bytes"))?,
                "max_outstanding_requests" => config.max_outstanding_requests = value.parse().map_err(|_| NodeConfigError::InvalidNumber("max_outstanding_requests"))?,
                "max_validation_units" => config.max_validation_units = value.parse().map_err(|_| NodeConfigError::InvalidNumber("max_validation_units"))?,
                "max_block_storage_bytes" => config.max_block_storage_bytes = value.parse().map_err(|_| NodeConfigError::InvalidNumber("max_block_storage_bytes"))?,
                "max_mining_cpu_millis" => config.max_mining_cpu_millis = value.parse().map_err(|_| NodeConfigError::InvalidNumber("max_mining_cpu_millis"))?,
                "peer_inbound_rate_limit" => config.peer_inbound_rate_limit = Some(parse_peer_inbound_rate(value)?),
                _ => return Err(NodeConfigError::UnknownConfigKey(key.to_owned())),
            }
        }
        config.validate()?;
        Ok(config)
    }

    /// Load file settings, then apply command-line values as overrides.
    /// The argument iterator excludes the executable and config-file path.
    pub fn from_config_and_args<I, S>(input: &str, args: I) -> Result<Self, NodeConfigError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut config = Self::from_config_str(input)?;
        let mut seen_options = HashSet::new();
        let mut args = args.into_iter().map(Into::into);
        while let Some(option) = args.next() {
            if option == "--help" || option == "-h" {
                return Err(NodeConfigError::HelpRequested);
            }
            let option_name = match option.as_str() {
                "--listen" => Some("--listen"),
                "--max-peers" => Some("--max-peers"),
                "--poll-ms" => Some("--poll-ms"),
                "--max-outbound" => Some("--max-outbound"),
                "--max-queued-bytes" => Some("--max-queued-bytes"),
                "--max-outstanding-requests" => Some("--max-outstanding-requests"),
                "--max-validation-units" => Some("--max-validation-units"),
                "--max-block-storage-bytes" => Some("--max-block-storage-bytes"),
                "--max-mining-cpu-millis" => Some("--max-mining-cpu-millis"),
                "--peer-inbound-rate" => Some("--peer-inbound-rate"),
                _ => None,
            };
            if let Some(name) = option_name {
                if !seen_options.insert(name) {
                    return Err(NodeConfigError::DuplicateArgument(name));
                }
            }

            let value = args.next().ok_or_else(|| match option.as_str() {
                "--listen" => NodeConfigError::MissingArgumentValue("--listen"),
                "--max-peers" => NodeConfigError::MissingArgumentValue("--max-peers"),
                "--poll-ms" => NodeConfigError::MissingArgumentValue("--poll-ms"),
                "--max-outbound" => NodeConfigError::MissingArgumentValue("--max-outbound"),
                "--max-queued-bytes" => NodeConfigError::MissingArgumentValue("--max-queued-bytes"),
                "--max-outstanding-requests" => NodeConfigError::MissingArgumentValue("--max-outstanding-requests"),
                "--max-validation-units" => NodeConfigError::MissingArgumentValue("--max-validation-units"),
                "--max-block-storage-bytes" => NodeConfigError::MissingArgumentValue("--max-block-storage-bytes"),
                "--max-mining-cpu-millis" => NodeConfigError::MissingArgumentValue("--max-mining-cpu-millis"),
                "--peer-inbound-rate" => NodeConfigError::MissingArgumentValue("--peer-inbound-rate"),
                _ => NodeConfigError::UnknownArgument(option.clone()),
            })?;
            if value.starts_with("--") {
                return Err(NodeConfigError::MissingArgumentValue(match option.as_str() {
                    "--listen" => "--listen",
                    "--max-peers" => "--max-peers",
                    "--poll-ms" => "--poll-ms",
                    "--max-outbound" => "--max-outbound",
                    "--max-queued-bytes" => "--max-queued-bytes",
                    "--max-outstanding-requests" => "--max-outstanding-requests",
                    "--max-validation-units" => "--max-validation-units",
                    "--max-block-storage-bytes" => "--max-block-storage-bytes",
                    "--max-mining-cpu-millis" => "--max-mining-cpu-millis",
                    "--peer-inbound-rate" => "--peer-inbound-rate",
                    _ => return Err(NodeConfigError::UnknownArgument(option)),
                }));
            }
            match option.as_str() {
                "--listen" => {
                    config.listen_addr = value
                        .parse()
                        .map_err(|_| NodeConfigError::InvalidListenAddress)?
                }
                "--max-peers" => {
                    config.max_peers = value
                        .parse()
                        .map_err(|_| NodeConfigError::InvalidNumber("--max-peers"))?
                }
                "--poll-ms" => {
                    config.poll_interval = Duration::from_millis(
                        value
                            .parse()
                            .map_err(|_| NodeConfigError::InvalidNumber("--poll-ms"))?,
                    )
                }
                "--max-queued-bytes" => config.max_queued_bytes = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-queued-bytes"))?,
                "--max-outstanding-requests" => config.max_outstanding_requests = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-outstanding-requests"))?,
                "--max-validation-units" => config.max_validation_units = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-validation-units"))?,
                "--max-block-storage-bytes" => config.max_block_storage_bytes = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-block-storage-bytes"))?,
                "--max-mining-cpu-millis" => config.max_mining_cpu_millis = value.parse().map_err(|_| NodeConfigError::InvalidNumber("--max-mining-cpu-millis"))?,
                "--peer-inbound-rate" => config.peer_inbound_rate_limit = Some(parse_peer_inbound_rate(&value)?),
                "--max-outbound" => {
                    config.max_outbound_attempts = value
                        .parse()
                        .map_err(|_| NodeConfigError::InvalidNumber("--max-outbound"))?
                }
                _ => return Err(NodeConfigError::UnknownArgument(option)),
            }
        }
        config.validate()?;
        Ok(config)
    }

    /// Read a configuration file from disk, then apply CLI overrides.
    ///
    /// The path is supplied separately; the argument iterator contains only
    /// operational options such as --listen and --max-peers.
    pub fn from_config_path_and_args<I, S>(
        path: impl AsRef<std::path::Path>,
        args: I,
    ) -> Result<Self, NodeConfigError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let input = std::fs::read_to_string(path)
            .map_err(|error| NodeConfigError::ConfigFileReadError(error.to_string()))?;
        Self::from_config_and_args(&input, args)
    }

    /// Bind the configured inbound TCP address and make the listener nonblocking.
    ///
    /// The caller owns the returned listener and should pass accepted sockets
    /// into the node runtime. Configuration validation is repeated because the
    /// fields are public and may have been modified after parsing.
    pub fn bind_listener(&self) -> std::io::Result<std::net::TcpListener> {
        self.validate().map_err(|error| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{error:?}"))
        })?;
        let listener = std::net::TcpListener::bind(self.listen_addr)?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    }

    /// Bind the configured address as the nonblocking TCP adapter consumed by
    /// NodeRuntime::accept_peer_once, avoiding a second listener setup path.
    pub fn bind_peer_listener(
        &self,
    ) -> Result<crate::p2p_tcp::PeerTcpListener, crate::p2p_tcp::PeerTcpError> {
        self.validate().map_err(|error| {
            crate::p2p_tcp::PeerTcpError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{error:?}"),
            ))
        })?;
        crate::p2p_tcp::PeerTcpListener::bind(self.listen_addr, true)
    }

    /// Construct the peer runtime with this configuration's shared resource ledger.
    /// NodeRuntime derives its request trackers from the same ledger automatically.
    pub fn build_peer_runtime(
        &self,
        local_nonce: u64,
        read_buffer_bytes: usize,
        write_chunk_bytes: usize,
    ) -> Result<crate::p2p_runtime::PeerTcpRuntime, crate::p2p_runtime::PeerRuntimeError> {
        self.validate().map_err(|error| {
            crate::p2p_runtime::PeerRuntimeError::Tcp(crate::p2p_tcp::PeerTcpError::Io(
                std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{error:?}")),
            ))
        })?;
        crate::p2p_runtime::PeerTcpRuntime::new_with_resource_budget(
            local_nonce,
            self.max_peers,
            read_buffer_bytes,
            write_chunk_bytes,
            self.resource_budget(),
        )
    }


    /// Apply explicit operator-configured inbound limits to a peer session.
    pub fn apply_peer_inbound_rate_limit(
        &self,
        session: &mut crate::p2p_session::PeerSessionConfig,
    ) {
        session.inbound_rate_limit = self.peer_inbound_rate_limit;
    }

    /// Build the approved-profile peer factory with operator transport policy applied.
    /// Profile admission still occurs inside the factory before any connection is created.
    pub fn build_profile_peer_connection_factory(
        &self,
        profile_json: &[u8],
        mut session: crate::p2p_session::PeerSessionConfig,
    ) -> Result<
        crate::p2p_peer::ProfilePeerConnectionFactory,
        crate::p2p_peer::ProfilePeerConnectionFactoryError,
    > {
        self.apply_peer_inbound_rate_limit(&mut session);
        crate::p2p_peer::ProfilePeerConnectionFactory::from_approved_profile_json(
            profile_json,
            session,
            self.max_queued_bytes,
        )
    }

    /// Return the configured per-batch mining CPU-time budget.
    ///
    /// The existing field and CLI name are retained for configuration
    /// compatibility. The unlimited default maps to None.
    pub fn mining_cpu_budget(&self) -> Option<Duration> {
        if self.max_mining_cpu_millis == usize::MAX {
            None
        } else {
            Some(Duration::from_millis(self.max_mining_cpu_millis as u64))
        }
    }

    /// Build the shared process-wide ledger from configured aggregate ceilings.
    /// max_peers supplies the peer-connection ceiling.
    pub fn resource_budget(&self) -> NodeResourceBudget {
        NodeResourceBudget::new(NodeResourceLimits {
            peer_connections: self.max_peers,
            queued_bytes: self.max_queued_bytes,
            outstanding_requests: self.max_outstanding_requests,
            validation_units: self.max_validation_units,
            block_storage_bytes: self.max_block_storage_bytes,
            mining_cpu_millis: self.max_mining_cpu_millis,
        })
    }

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
    fn inbound_rate_policy_parses_from_cli_and_config_file() {
        let cli = NodeConfig::from_process_args(["--peer-inbound-rate", "25,40,65536,131072"]).unwrap();
        assert_eq!(cli.peer_inbound_rate_limit, Some(PeerInboundRateLimit {
            messages_per_second: 25,
            message_burst: 40,
            bytes_per_second: 65536,
            byte_burst: 131072,
        }));

        let file = NodeConfig::from_config_str("peer_inbound_rate_limit=10,20,4096,8192\n").unwrap();
        assert_eq!(file.peer_inbound_rate_limit, Some(PeerInboundRateLimit {
            messages_per_second: 10,
            message_burst: 20,
            bytes_per_second: 4096,
            byte_burst: 8192,
        }));

        let overridden = NodeConfig::from_config_and_args(
            "peer_inbound_rate_limit=10,20,4096,8192\n",
            ["--peer-inbound-rate", "5,6,700,800"],
        ).unwrap();
        assert_eq!(overridden.peer_inbound_rate_limit, Some(PeerInboundRateLimit {
            messages_per_second: 5,
            message_burst: 6,
            bytes_per_second: 700,
            byte_burst: 800,
        }));
    }

    #[test]
    fn inbound_rate_policy_is_opt_in_and_rejects_invalid_or_duplicate_values() {
        assert_eq!(NodeConfig::default().peer_inbound_rate_limit, None);
        assert_eq!(
            NodeConfig::from_args(["--peer-inbound-rate", "0,1,1,1"]),
            Err(NodeConfigError::InvalidNumber("--peer-inbound-rate"))
        );
        assert_eq!(
            NodeConfig::from_args(["--peer-inbound-rate", "1,2,3"]),
            Err(NodeConfigError::InvalidNumber("--peer-inbound-rate"))
        );
        assert_eq!(
            NodeConfig::from_args(["--peer-inbound-rate", "1,2,3,4", "--peer-inbound-rate", "5,6,7,8"]),
            Err(NodeConfigError::DuplicateArgument("--peer-inbound-rate"))
        );
    }

    #[test]
    fn node_config_applies_operator_rate_policy_to_peer_session_config() {
        let config = NodeConfig::from_args(["--peer-inbound-rate", "3,4,500,600"]).unwrap();
        let mut session = crate::p2p_session::PeerSessionConfig::default();
        config.apply_peer_inbound_rate_limit(&mut session);
        assert_eq!(session.inbound_rate_limit, config.peer_inbound_rate_limit);
    }

    #[test]
    fn resource_ceilings_parse_from_cli_and_override_config_file() {
        let config = NodeConfig::from_process_args([
            "--max-queued-bytes", "1000",
            "--max-outstanding-requests", "20",
            "--max-validation-units", "30",
            "--max-block-storage-bytes", "4000",
            "--max-mining-cpu-millis", "500",
        ]).unwrap();
        assert_eq!(config.max_queued_bytes, 1000);
        assert_eq!(config.max_outstanding_requests, 20);
        assert_eq!(config.max_validation_units, 30);
        assert_eq!(config.max_block_storage_bytes, 4000);
        assert_eq!(config.max_mining_cpu_millis, 500);

        let overridden = NodeConfig::from_config_and_args(
            "max_queued_bytes=10",
            ["--max-queued-bytes", "99"],
        ).unwrap();
        assert_eq!(overridden.max_queued_bytes, 99);
    }

    #[test]
    fn configured_peer_runtime_uses_the_full_shared_resource_budget() {
        let config = NodeConfig::from_config_str(
            "max_peers=7\nmax_outbound=7\nmax_queued_bytes=4096\nmax_outstanding_requests=12\nmax_validation_units=24\nmax_block_storage_bytes=8192\nmax_mining_cpu_millis=500\n",
        ).unwrap();
        let runtime = config.build_peer_runtime(123, 1024, 512).unwrap();
        assert_eq!(runtime.peer_manager().resource_budget().limits(), config.resource_budget().limits());
    }

    #[test]
    fn config_file_sets_shared_process_resource_ceilings() {
        let config = NodeConfig::from_config_str(
            "max_peers=7\nmax_outbound=7\nmax_queued_bytes=4096\nmax_outstanding_requests=12\nmax_validation_units=24\nmax_block_storage_bytes=8192\nmax_mining_cpu_millis=500\n",
        ).unwrap();
        assert_eq!(config.resource_budget().limits(), NodeResourceLimits {
            peer_connections: 7,
            queued_bytes: 4096,
            outstanding_requests: 12,
            validation_units: 24,
            block_storage_bytes: 8192,
            mining_cpu_millis: 500,
        });
    }

    #[test]
    fn mining_cpu_budget_maps_legacy_millis_setting_and_unlimited_default() {
        assert_eq!(NodeConfig::default().mining_cpu_budget(), None);
        let config = NodeConfig::from_args(["--max-mining-cpu-millis", "250"]).unwrap();
        assert_eq!(
            config.mining_cpu_budget(),
            Some(Duration::from_millis(250))
        );
    }

    #[test]
    fn defaults_are_valid_and_loopback_only() {
        let c = NodeConfig::default();
        assert_eq!(c.validate(), Ok(()));
        assert!(c.listen_addr.ip().is_loopback());
        assert_eq!(c.max_peers, 32);
        assert_eq!(c.max_outbound_attempts, 8);
    }

    #[test]
    fn binds_configured_listener_as_nonblocking() {
        let config = NodeConfig {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            ..NodeConfig::default()
        };
        let listener = config.bind_listener().unwrap();
        assert!(listener.local_addr().unwrap().port() != 0);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn binds_runtime_peer_listener_as_nonblocking() {
        let config = NodeConfig {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            ..NodeConfig::default()
        };
        let listener = config.bind_peer_listener().unwrap();
        assert_ne!(listener.local_addr().unwrap().port(), 0);
        assert!(matches!(
            listener.accept(),
            Err(crate::p2p_tcp::PeerTcpError::WouldBlock)
        ));
    }

    #[test]
    fn parses_options() {
        let c = NodeConfig::from_args([
            "--listen",
            "0.0.0.0:19000",
            "--max-peers",
            "12",
            "--poll-ms",
            "25",
            "--max-outbound",
            "4",
        ])
        .unwrap();
        assert_eq!(c.listen_addr, "0.0.0.0:19000".parse().unwrap());
        assert_eq!(c.max_peers, 12);
        assert_eq!(c.poll_interval, Duration::from_millis(25));
        assert_eq!(c.max_outbound_attempts, 4);
    }

    #[test]
    fn rejects_option_tokens_as_missing_values_in_all_cli_parsers() {
        assert_eq!(
            NodeConfig::from_args(["--poll-ms", "--max-peers", "8"]),
            Err(NodeConfigError::MissingArgumentValue("--poll-ms"))
        );
        assert_eq!(
            NodeConfig::from_config_and_args(
                "max_peers=8\n",
                ["--poll-ms", "--max-peers", "4"],
            ),
            Err(NodeConfigError::MissingArgumentValue("--poll-ms"))
        );
        assert_eq!(
            NodeConfig::from_config_and_args(
                "max_peers=8\n",
                ["--max-queued-bytes", "--max-validation-units", "4"],
            ),
            Err(NodeConfigError::MissingArgumentValue("--max-queued-bytes"))
        );
    }

    #[test]
    fn rejects_bad_values() {
        assert_eq!(
            NodeConfig::from_args(["--listen"]),
            Err(NodeConfigError::MissingArgumentValue("--listen"))
        );
        assert_eq!(
            NodeConfig::from_args(["--max-peers", "nope"]),
            Err(NodeConfigError::InvalidNumber("--max-peers"))
        );
        assert_eq!(
            NodeConfig::from_args(["--listen", "bad"]),
            Err(NodeConfigError::InvalidListenAddress)
        );
    }

    #[test]
    fn rejects_unknown_and_help() {
        assert_eq!(
            NodeConfig::from_args(["--mystery", "x"]),
            Err(NodeConfigError::UnknownArgument("--mystery".into()))
        );
        assert_eq!(
            NodeConfig::from_args(["--help"]),
            Err(NodeConfigError::HelpRequested)
        );
    }

    #[test]
    fn rejects_zero_peer_limit() {
        let c = NodeConfig {
            max_peers: 0,
            ..NodeConfig::default()
        };
        assert_eq!(c.validate(), Err(NodeConfigError::ZeroMaxPeers));
    }

    #[test]
    fn rejects_zero_poll_interval() {
        let c = NodeConfig {
            poll_interval: Duration::ZERO,
            ..NodeConfig::default()
        };
        assert_eq!(c.validate(), Err(NodeConfigError::ZeroPollInterval));
    }

    #[test]
    fn rejects_zero_outbound_attempts() {
        let c = NodeConfig {
            max_outbound_attempts: 0,
            ..NodeConfig::default()
        };
        assert_eq!(c.validate(), Err(NodeConfigError::ZeroOutboundAttempts));
    }

    #[test]
    fn process_args_preserves_help_and_rejects_missing_or_duplicate_config_paths() {
        assert_eq!(
            NodeConfig::from_process_args(["--help"]),
            Err(NodeConfigError::HelpRequested)
        );
        assert_eq!(
            NodeConfig::from_process_args(["--config"]),
            Err(NodeConfigError::MissingArgumentValue("--config"))
        );
        assert_eq!(
            NodeConfig::from_process_args(["--config", "first.conf", "--config", "second.conf"]),
            Err(NodeConfigError::DuplicateConfigPath)
        );
    }

    #[test]
    fn config_file_values_are_overridden_by_cli_and_validated_together() {
        let config = NodeConfig::from_config_and_args(
            "listen=127.0.0.1:20000\nmax_peers=10\npoll_ms=50\nmax_outbound=3\n",
            ["--poll-ms", "15", "--max-outbound", "2"],
        )
        .unwrap();
        assert_eq!(config.listen_addr, "127.0.0.1:20000".parse().unwrap());
        assert_eq!(config.max_peers, 10);
        assert_eq!(config.poll_interval, Duration::from_millis(15));
        assert_eq!(config.max_outbound_attempts, 2);

        assert_eq!(
            NodeConfig::from_config_and_args(
                "max_peers=2\nmax_outbound=1\n",
                ["--max-outbound", "3"],
            ),
            Err(NodeConfigError::OutboundAttemptsExceedPeerLimit)
        );
    }

    #[test]
    fn rejects_repeated_cli_options_instead_of_silently_overriding() {
        assert_eq!(
            NodeConfig::from_args(["--max-peers", "8", "--max-peers", "16"]),
            Err(NodeConfigError::DuplicateArgument("--max-peers"))
        );
        assert_eq!(
            NodeConfig::from_config_and_args(
                "max_peers=8\n",
                ["--max-peers", "12", "--max-peers", "16"],
            ),
            Err(NodeConfigError::DuplicateArgument("--max-peers"))
        );
    }

    #[test]
    fn rejects_repeated_cli_options_for_every_operational_setting() {
        let cases: [(&str, &str, &str); 4] = [
            ("--listen", "127.0.0.1:19001", "127.0.0.1:19002"),
            ("--max-peers", "8", "16"),
            ("--poll-ms", "10", "20"),
            ("--max-outbound", "2", "4"),
        ];

        for (option, first, second) in cases {
            assert_eq!(
                NodeConfig::from_args([option, first, option, second]),
                Err(NodeConfigError::DuplicateArgument(match option {
                    "--listen" => "--listen",
                    "--max-peers" => "--max-peers",
                    "--poll-ms" => "--poll-ms",
                    _ => "--max-outbound",
                }))
            );
            assert_eq!(
                NodeConfig::from_config_and_args(
                    "max_peers=32\n",
                    [option, first, option, second],
                )
                .unwrap_err(),
                NodeConfigError::DuplicateArgument(match option {
                    "--listen" => "--listen",
                    "--max-peers" => "--max-peers",
                    "--poll-ms" => "--poll-ms",
                    _ => "--max-outbound",
                })
            );
        }
    }

    #[test]
    fn process_args_loads_config_file_and_applies_cli_overrides() {
        let path = std::env::temp_dir().join(format!(
            "sleeppanda-node-config-{}.conf",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "listen=127.0.0.1:19000\nmax_peers=12\npoll_ms=40\nmax_outbound=3\n",
        )
        .unwrap();

        let config = NodeConfig::from_process_args([
            "--config".to_owned(),
            path.to_string_lossy().into_owned(),
            "--poll-ms".to_owned(),
            "15".to_owned(),
            "--max-outbound".to_owned(),
            "2".to_owned(),
        ])
        .unwrap();

        std::fs::remove_file(&path).unwrap();
        assert_eq!(config.listen_addr, "127.0.0.1:19000".parse().unwrap());
        assert_eq!(config.max_peers, 12);
        assert_eq!(config.poll_interval, Duration::from_millis(15));
        assert_eq!(config.max_outbound_attempts, 2);
    }

    #[test]
    fn process_args_rejects_duplicate_operational_options_with_config_file() {
        let path = std::env::temp_dir().join(format!(
            "sleeppanda-node-config-duplicate-{}.conf",
            std::process::id()
        ));
        std::fs::write(&path, "max_peers=16\nmax_outbound=4\n").unwrap();

        let result = NodeConfig::from_process_args([
            "--config".to_owned(),
            path.to_string_lossy().into_owned(),
            "--max-peers".to_owned(),
            "8".to_owned(),
            "--max-peers".to_owned(),
            "12".to_owned(),
        ]);

        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            result,
            Err(NodeConfigError::DuplicateArgument("--max-peers"))
        );
    }

    #[test]
    fn config_file_rejects_duplicate_keys_instead_of_silently_overriding() {
        assert_eq!(
            NodeConfig::from_config_str("max_peers=8\nmax_peers=16\n"),
            Err(NodeConfigError::DuplicateConfigKey("max_peers".into()))
        );
    }

    #[test]
    fn outbound_limit_cannot_exceed_peer_limit() {
        let c = NodeConfig {
            max_peers: 4,
            max_outbound_attempts: 5,
            ..NodeConfig::default()
        };
        assert_eq!(
            c.validate(),
            Err(NodeConfigError::OutboundAttemptsExceedPeerLimit)
        );
    }
}
