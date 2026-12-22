//! Profile-bound outbound dialing for the node runtime.
//!
//! Address discovery and nonce generation remain caller-owned. This adapter
//! keeps retry bookkeeping in the address book while ensuring every dial uses
//! protocol identity admitted by the trusted network profile.

use crate::node_config::NodeConfig;
use crate::node_runtime::{NodeRuntime, NodeRuntimeError};
use crate::p2p_address_book::PeerAddressBook;
use crate::p2p_peer::ProfilePeerConnectionFactory;
use crate::p2p_runtime::OutboundConnectReport;
use crate::pow_engine::PowEngine;
use std::collections::BTreeSet;
use std::net::SocketAddr;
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
