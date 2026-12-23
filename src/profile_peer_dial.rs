//! Profile-bound outbound dialing for the node runtime.
//!
//! Address discovery and nonce generation remain caller-owned. This adapter
//! keeps retry bookkeeping in the address book while ensuring every dial uses
//! protocol identity admitted by the trusted network profile.

use crate::node_config::NodeConfig;
use crate::node_runtime::{NodeRuntime, NodeRuntimeError, NodeShutdownReport};
use crate::node_supervisor::{NodeSupervisor, NodeSupervisorReport};
use crate::p2p_address_book::PeerAddressBook;
use crate::p2p_peer::ProfilePeerConnectionFactory;
use crate::p2p_runtime::OutboundConnectReport;
use crate::pow_engine::PowEngine;
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

/// Dial due addresses using only connections created by an admitted profile.
///
/// Connected addresses are suppressed before nonce generation or connection
/// construction. Successful and failed attempts update retry state exactly as
/// the legacy address-book path does.
pub fn connect_due_outbound_addresses<E, N>(
    runtime: &mut NodeRuntime<E>,
    address_book: &mut PeerAddressBook,
    now: Instant,
    timeout: Duration,
    config: &NodeConfig,
    factory: &ProfilePeerConnectionFactory,
    mut nonce_for: N,
) -> Result<OutboundConnectReport, NodeRuntimeError>
where
    E: PowEngine,
    N: FnMut(SocketAddr) -> u64,
{
    let dial_budget = config.max_outbound_attempts.min(runtime.peers().available_slots());
    let due = address_book.due_addresses(now, dial_budget);
    let connected_addresses: BTreeSet<_> = runtime
        .peers()
        .peer_manager()
        .peer_ids()
        .filter_map(|peer_id| runtime.peers().peer_manager().address(peer_id))
        .collect();

    let mut candidates = Vec::with_capacity(due.len());
    let mut skipped_duplicates = Vec::new();
    for address in due {
        if connected_addresses.contains(&address) {
            skipped_duplicates.push(address);
        } else {
            candidates.push((address, nonce_for(address)));
        }
    }

    let mut report = runtime.connect_outbound_batch_with_profile_factory(
        candidates,
        timeout,
        config,
        factory,
    )?;
    report.skipped_duplicates.extend(skipped_duplicates);

    for (address, _) in &report.connected {
        address_book.record_success(*address);
    }
    for (address, _) in &report.failed {
        address_book.record_failure(*address, now);
    }
    for address in &report.skipped_duplicates {
        address_book.record_success(*address);
    }
    Ok(report)
}

/// Run the profile-bound outbound dialer under the process supervisor.
///
/// The address book is loaded before the first cycle and persisted after
/// runtime teardown. Signal handling and listener ownership remain with the
/// executable; this helper never opens a listener or admits a profile itself.
pub fn run_supervised_outbound_dialer<E, N>(
    runtime: &mut NodeRuntime<E>,
    supervisor: &NodeSupervisor,
    address_book_path: impl AsRef<Path>,
    address_book_capacity: usize,
    base_retry_delay: Duration,
    max_retry_delay: Duration,
    timeout: Duration,
    config: &NodeConfig,
    factory: &ProfilePeerConnectionFactory,
    mut nonce_for: N,
) -> std::io::Result<(
    PeerAddressBook,
    NodeSupervisorReport<NodeRuntimeError>,
    Option<NodeShutdownReport>,
    Option<std::io::Error>,
)>
where
    E: PowEngine,
    N: FnMut(SocketAddr) -> u64,
{
    runtime.run_supervised_with_loaded_address_book(
        supervisor,
        address_book_path,
        address_book_capacity,
        base_retry_delay,
        max_retry_delay,
        Instant::now(),
        |runtime, address_book| {
            connect_due_outbound_addresses(
                runtime,
                address_book,
                Instant::now(),
                timeout,
                config,
                factory,
                &mut nonce_for,
            )?;
            Ok(())
        },
    )
}

/// Run inbound acceptance and outbound dialing in one supervised profile-bound cycle.
///
/// The listener must already have been bound by the caller after trusted
/// profile admission and locked chainstate recovery. Each accepted socket and
/// outbound dial is constructed from the same admitted profile factory.
pub fn run_supervised_peer_connections<E, IN, OUT>(
    runtime: &mut NodeRuntime<E>,
    supervisor: &NodeSupervisor,
    listener: &crate::p2p_tcp::PeerTcpListener,
    address_book_path: impl AsRef<Path>,
    address_book_capacity: usize,
    base_retry_delay: Duration,
    max_retry_delay: Duration,
    timeout: Duration,
    config: &NodeConfig,
    factory: &ProfilePeerConnectionFactory,
    mut inbound_nonce: IN,
    mut outbound_nonce: OUT,
) -> std::io::Result<(
    PeerAddressBook,
    NodeSupervisorReport<NodeRuntimeError>,
    Option<NodeShutdownReport>,
    Option<std::io::Error>,
)>
where
    E: PowEngine,
    IN: FnMut() -> u64,
    OUT: FnMut(SocketAddr) -> u64,
{
    runtime.run_supervised_with_loaded_address_book(
        supervisor,
        address_book_path,
        address_book_capacity,
        base_retry_delay,
        max_retry_delay,
        Instant::now(),
        |runtime, address_book| {
            let inbound_budget = runtime.peers().available_slots();
            runtime
                .accept_inbound_batch_with_profile_factory(
                    listener,
                    factory,
                    std::iter::repeat_with(&mut inbound_nonce).take(inbound_budget),
                )?;

            connect_due_outbound_addresses(
                runtime,
                address_book,
                Instant::now(),
                timeout,
                config,
                factory,
                &mut outbound_nonce,
            )?;
            Ok(())
        },
    )
}


/// Run profile-bound connection management and bounded application I/O under
/// the same supervisor. Each cycle accepts/dials peers first, then reads,
/// dispatches, admits, and flushes at most `max_io_peers` sockets.
pub fn run_supervised_peer_service<E, IN, OUT, F>(
    runtime: &mut NodeRuntime<E>,
    supervisor: &NodeSupervisor,
    listener: &crate::p2p_tcp::PeerTcpListener,
    address_book_path: impl AsRef<Path>,
    address_book_capacity: usize,
    base_retry_delay: Duration,
    max_retry_delay: Duration,
    timeout: Duration,
    config: &NodeConfig,
    factory: &ProfilePeerConnectionFactory,
    poll_config: &crate::node_runtime::NodeNetworkPollConfig,
    max_io_peers: usize,
    mut inbound_nonce: IN,
    mut outbound_nonce: OUT,
    block_id: F,
) -> std::io::Result<(
    PeerAddressBook,
    Vec<crate::node_runtime::PeerPollReport>,
    NodeSupervisorReport<NodeRuntimeError>,
    Option<NodeShutdownReport>,
    Option<std::io::Error>,
)>
where
    E: PowEngine,
    IN: FnMut() -> u64,
    OUT: FnMut(SocketAddr) -> u64,
    F: Fn(&crate::block::Block) -> crate::pow::Hash256,
{
    // Refuse to attach a peer identity/profile to a chainstate recovered under
    // different trusted network or transaction-consensus parameters. Resource
    // clamping alone is insufficient: it cannot repair a mismatched chainstate.
    let profile_limits = factory.resource_limits();
    let (_, profile_transaction_limits) = profile_limits.runtime_limits()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("invalid approved profile resource limits: {error:?}")))?;
    let profile_coinbase_limit = usize::try_from(profile_limits.max_coinbase_transaction_bytes)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "approved profile coinbase limit does not fit this platform"))?;
    let chainstate_validation = runtime.chainstate().validation_params();
    let profile_difficulty = factory.difficulty_params();
    let profile_timestamps = factory.timestamp_params();
    if runtime.chainstate().network_id() != &factory.network_id()
        || chainstate_validation.transaction_limits != profile_transaction_limits
        || chainstate_validation.max_coinbase_transaction_bytes != profile_coinbase_limit
        || chainstate_validation.network_pow_limit != profile_difficulty.network_pow_limit
        || chainstate_validation.retarget_interval != profile_difficulty.retarget_interval
        || chainstate_validation.target_timespan_seconds != profile_difficulty.target_timespan_seconds
        || chainstate_validation.max_timespan_factor != profile_difficulty.max_timespan_factor
        || runtime.chainstate().timestamp_params() != profile_timestamps
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "peer profile does not match the recovered chainstate network or consensus parameters",
        ));
    }

    let mut effective_poll_config = *poll_config;
    effective_poll_config.apply_approved_profile_resource_limits(factory.resource_limits())
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("invalid approved profile resource limits: {error:?}")))?;
    let poll_config = &effective_poll_config;
    let mut poll_reports = Vec::new();
    let (address_book, supervisor_report, shutdown, persistence_error) =
        runtime.run_supervised_with_loaded_address_book(
            supervisor,
            address_book_path,
            address_book_capacity,
            base_retry_delay,
            max_retry_delay,
            Instant::now(),
            |runtime, address_book| {
                // Run lifecycle timers before admitting or dialing more peers:
                // expired handshakes/idle connections must release peer slots,
                // and timed-out transaction requests must be retried against
                // the currently established peer set.
                let now = Instant::now();
                runtime.expire_peers_with_address_book(
                    address_book,
                    now,
                    poll_config.handshake_timeout,
                    poll_config.idle_timeout,
                );
                runtime.retry_expired_transaction_requests(
                    now,
                    poll_config.transaction_request_timeout,
                );

                let inbound_budget = runtime.peers().available_slots();
                runtime.accept_inbound_batch_with_profile_factory(
                    listener,
                    factory,
                    std::iter::repeat_with(&mut inbound_nonce).take(inbound_budget),
                )?;

                connect_due_outbound_addresses(
                    runtime,
                    address_book,
                    now,
                    timeout,
                    config,
                    factory,
                    &mut outbound_nonce,
                )?;

                let report = runtime.poll_peers_bounded_once(
                    max_io_peers,
                    poll_config.max_block_bytes,
                    poll_config.max_block_response_bytes,
                    poll_config.block_limits,
                    poll_config.download_limits,
                    poll_config.transaction_limits,
                    poll_config.max_transaction_bytes,
                    poll_config.max_request_entries,
                    poll_config.max_transaction_response_bytes,
                    poll_config.adjusted_time,
                    &block_id,
                );
                poll_reports.push(report);
                Ok(())
            },
        )?;
    Ok((
        address_book,
        poll_reports,
        supervisor_report,
        shutdown,
        persistence_error,
    ))
}

/// Run the supervised peer service with Ctrl-C/termination handling installed.
///
/// The handler only requests shutdown; the existing supervisor remains
/// responsible for peer teardown and address-book persistence. Use this
/// entry point when the process has not installed a Ctrl-C handler elsewhere.
pub fn run_supervised_peer_service_with_signal_handler<E, IN, OUT, F>(
    runtime: &mut NodeRuntime<E>,
    supervisor: &NodeSupervisor,
    listener: &crate::p2p_tcp::PeerTcpListener,
    address_book_path: impl AsRef<Path>,
    address_book_capacity: usize,
    base_retry_delay: Duration,
    max_retry_delay: Duration,
    timeout: Duration,
    config: &NodeConfig,
    factory: &ProfilePeerConnectionFactory,
    poll_config: &crate::node_runtime::NodeNetworkPollConfig,
    max_io_peers: usize,
    inbound_nonce: IN,
    outbound_nonce: OUT,
    block_id: F,
) -> std::io::Result<(
    PeerAddressBook,
    Vec<crate::node_runtime::PeerPollReport>,
    NodeSupervisorReport<NodeRuntimeError>,
    Option<NodeShutdownReport>,
    Option<std::io::Error>,
)>
where
    E: PowEngine,
    IN: FnMut() -> u64,
    OUT: FnMut(SocketAddr) -> u64,
    F: Fn(&crate::block::Block) -> crate::pow::Hash256,
{
    supervisor
        .shutdown_handle()
        .install_signal_handler()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::Other, error))?;

    run_supervised_peer_service(
        runtime,
        supervisor,
        listener,
        address_book_path,
        address_book_capacity,
        base_retry_delay,
        max_retry_delay,
        timeout,
        config,
        factory,
        poll_config,
        max_io_peers,
        inbound_nonce,
        outbound_nonce,
        block_id,
    )
}
