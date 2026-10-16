// SPDX-License-Identifier: ISC

//! Command implementations for the node shell.
//!
//! Callers invoke these directly; the transport layer handles
//! presentation (text formatting, HTML rendering).

use jiff::SignedDuration;
use urf::types::station;

use crate::command::DumpData;

use crate::command::DumpSessionEntry;

use crate::command::FwdStatData;

use crate::command::InfoData;

use crate::command::LinkedEntry;

use crate::command::LinksData;

use crate::command::MheardEntry;

use crate::command::NeighborEntry;

use crate::command::NodeCtext;

use crate::command::NodeName;

use crate::command::NodeRoutes;

use crate::command::NodesData;

use crate::command::RoutesData;

use crate::command::StatsData;

use crate::command::SystemStats;

use crate::command::WpRecord;

use crate::command::WpResult;
use urf::sessions::Origin;
use urf::sessions::Placed;
use urf::sessions::SessionRecord;
use urf::sessions::SessionsView;
use urf::transport::Address;

use urf::store::mheard as mheard_store;

/// Build structured user entries for the `USERS` command.
pub(crate) fn build_user_entries(sessions: &SessionsView) -> Vec<crate::command::UserEntry> {
    sessions
        .snapshot()
        .iter()
        .map(|entry| crate::command::UserEntry {
            local: arrival(&entry.record),
            placed: entry.record.placed.as_ref().map(call_placed),
            doing: entry.record.doing.as_ref().map(ToString::to_string),
            on_for: entry.record.connect_time.elapsed(),
        })
        .collect()
}

/// Format a session description for USERS display from a [`SessionRecord`].
pub(crate) fn arrival(session: &SessionRecord) -> String {
    let how = match session.origin {
        Origin::Terminal => "HTTP terminal".to_owned(),
        Origin::Circuit(protocol) => {
            let port =
                session.port.as_ref().map(|port| format!(" port {port}")).unwrap_or_default();
            let remote = match &session.remote {
                Some(Address::Station(id)) if *id == session.user => String::new(),
                Some(remote) => format!(" {remote}"),
                None => String::new(),
            };
            format!("{protocol}{port}{remote}")
        }
    };
    format!("{} ({how})", session.user)
}

pub(crate) fn call_placed(placed: &Placed) -> String {
    let port = placed.port.as_ref().map(|port| format!(" port {port}")).unwrap_or_default();
    format!("{} ({}{port})", placed.called, placed.protocol)
}

pub(crate) fn cmd_info(
    node_id: &station::Id,
    alias: Option<&urf::types::netrom::Alias>,
    info_msg: &str,
    sessions: &SessionsView,
) -> InfoData {
    InfoData {
        node_id: *node_id,
        alias: alias.cloned(),
        info_msg: info_msg.to_string(),
        session_count: sessions.len(),
    }
}

/// Convert a store [`mheard::Entry`] into a command [`MheardEntry`].
fn store_to_mheard_entry(entry: urf::types::mheard::Entry) -> MheardEntry {
    MheardEntry {
        id: entry.id,
        port: entry.port,
        last_heard: entry.last_heard,
        count: entry.count,
        mode: entry.mode,
        digis: entry.digis,
        frequency: entry.frequency,
        locator: entry.locator,
    }
}

pub(crate) fn cmd_mheard_ext(
    mheard: &mheard_store::Handle,
    port_filter: Option<&urf::types::port::Name>,
) -> Vec<MheardEntry> {
    let entries = match port_filter {
        Some(port) => mheard.entries_for_port(port),
        None => mheard.all_entries(),
    };
    entries.unwrap_or_default().into_iter().map(store_to_mheard_entry).collect()
}

pub(crate) fn cmd_wp(wp: &urf::store::wp::Handle, call: Option<&station::Callsign>) -> WpResult {
    let Some(call) = call else {
        let record_count = wp.record_count().unwrap_or_else(|e| {
            log::error!("WP record_count error: {e}");
            0
        });
        return WpResult::Summary { record_count };
    };
    let found = wp.lookup(call).unwrap_or_else(|e| {
        log::error!("WP lookup error: {e}");
        None
    });
    let Some(rec) = found else {
        return WpResult::NotFound { call: *call };
    };
    WpResult::Found(WpRecord {
        id: rec.callsign.into(),
        wp_type: rec.wp_type,
        name: rec.name.clone(),
        homebbs: rec.first_homebbs.clone(),
        qth: rec.first_qth.clone(),
        zip: rec.first_zip.clone(),
        seen_count: u32::from(rec.seen_count),
    })
}

pub(crate) fn cmd_stats(
    uptime: SignedDuration,
    sessions: &SessionsView,
    engine: urf::packet::Attachment,
) -> StatsData {
    StatsData { system: SystemStats { uptime, sessions: sessions.len() }, engine }
}

/// Query active user session data.
pub(crate) fn station_users(
    listed: &[urf::station::sessions::Session],
    now: jiff::Timestamp,
) -> crate::command::UsersData {
    let sessions = listed
        .iter()
        .map(|session| crate::command::UserEntry {
            local: format!("{} ({})", session.caller, session.protocol),
            placed: None,
            doing: Some(session.service.clone()),
            on_for: now.duration_since(session.since).unsigned_abs(),
        })
        .collect();
    crate::command::UsersData { sessions }
}

pub(crate) fn query_users(sessions: &SessionsView) -> crate::command::UsersData {
    crate::command::UsersData { sessions: build_user_entries(sessions) }
}

/// DUMP command -- returns a diagnostic dump of node state.
pub(crate) fn cmd_dump(
    node_id: &station::Id,
    alias: Option<&urf::types::netrom::Alias>,
    monitor_log: &urf::monitor::MonitorLog,
    sessions: &SessionsView,
    mheard: &mheard_store::Handle,
    engine: urf::packet::Attachment,
) -> DumpData {
    let snap = sessions.snapshot();
    let session_entries = snap
        .iter()
        .map(|entry| DumpSessionEntry { user: entry.record.user, my_id: entry.record.my_id })
        .collect();

    DumpData {
        node_id: *node_id,
        alias: alias.cloned(),
        session_count: sessions.len(),
        monitor_log: monitor_log.len(),
        mheard_count: mheard.count().unwrap_or(0),
        sessions: session_entries,
        engine,
    }
}

pub(crate) fn cmd_version(name: &str) -> String {
    format!("{name} {}\n", env!("CARGO_PKG_VERSION"))
}

/// DATE command -- returns the current UTC date and time as a formatted string.
pub(crate) fn cmd_date(now: jiff::Timestamp) -> String {
    urf::types::time::utc(now, "%d %b %Y %H:%M:%S UTC")
}

/// LINKED command -- returns linked (gateway) session entries.
pub(crate) fn cmd_linked(sessions: &SessionsView) -> Vec<LinkedEntry> {
    sessions
        .snapshot()
        .iter()
        .map(|entry| LinkedEntry { user: entry.record.user, my_id: entry.record.my_id })
        .collect()
}

fn node_name(dest: &urf::types::netrom::routing::Destination) -> NodeName {
    NodeName { alias: dest.alias, station: dest.station }
}

pub(crate) fn cmd_nodes(tables: &urf::types::netrom::routing::Tables) -> NodesData {
    let mut nodes: Vec<NodeName> = tables.destinations.iter().map(node_name).collect();
    nodes.sort_by_key(ToString::to_string);
    nodes.dedup();
    NodesData { nodes }
}

pub(crate) fn cmd_node(
    tables: &urf::types::netrom::routing::Tables,
    name: &str,
) -> Option<NodeRoutes> {
    let named = |dest: &urf::types::netrom::routing::Destination| {
        dest.station.to_string().eq_ignore_ascii_case(name)
            || dest.alias.as_ref().is_some_and(|alias| alias.as_str().eq_ignore_ascii_case(name))
    };
    let mut routes: Vec<_> = tables.destinations.iter().filter(|d| named(d)).cloned().collect();
    let node = node_name(routes.first()?);
    routes.sort_by_key(|route| std::cmp::Reverse(route.quality));
    Some(NodeRoutes { node, routes })
}

pub(crate) fn cmd_routes(tables: &urf::types::netrom::routing::Tables) -> RoutesData {
    let mut neighbors: Vec<NeighborEntry> = tables
        .neighbors
        .iter()
        .map(|neighbor| {
            let mut via: Vec<&station::Id> = tables
                .destinations
                .iter()
                .filter(|d| d.neighbor == neighbor.station && d.port == neighbor.port)
                .map(|d| &d.station)
                .collect();
            via.sort();
            via.dedup();
            NeighborEntry { neighbor: neighbor.clone(), nodes: via.len() }
        })
        .collect();
    neighbors.sort_by(|a, b| {
        (&a.neighbor.port, &a.neighbor.station).cmp(&(&b.neighbor.port, &b.neighbor.station))
    });
    RoutesData { neighbors }
}

pub(crate) fn cmd_links(status: &urf::transport::Status, now: jiff::Timestamp) -> LinksData {
    let mut circuits = status.circuits.clone();
    circuits.sort_by_key(|c| c.circuit);
    LinksData { now, circuits }
}

/// Returns the node-global CTEXT.
pub(crate) fn cmd_ctext(cfg: &urf::config::Config) -> NodeCtext {
    NodeCtext { ctext: cfg.station.ctext.clone() }
}

/// FWDSTAT command — returns HADR forwarding statistics.
pub(crate) fn cmd_fwdstat(
    cfg: &urf::config::Config,
    hadr: &urf::store::hadr::Handle,
) -> FwdStatData {
    let mut destinations = hadr.destinations().unwrap_or_else(|e| {
        log::error!("HADR destinations error: {e}");
        Vec::new()
    });
    destinations.sort_by(|a, b| a.dst.cmp(&b.dst));
    let enabled = cfg.mail().is_some_and(|m| m.autofwd.enabled);
    FwdStatData { enabled, destinations }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::transport::Protocol;

    #[test]
    fn the_white_pages_answer_while_they_are_not_broadcast() {
        let wp = urf::store::wp::Handle::open(std::path::Path::new(":memory:")).unwrap();
        assert_eq!(cmd_wp(&wp, None), WpResult::Summary { record_count: 0 });
    }

    #[test]
    fn users_counts_the_sessions_and_names_each_user_with_how_it_arrived() {
        use urf::sessions::Sessions;
        let id = |s: &str| station::Id::parse(s).unwrap();
        let sessions = Sessions::new();
        {
            sessions.insert(SessionRecord {
                remote: Some(Address::Socket("127.0.0.1:42466".parse().unwrap())),
                ..SessionRecord::new(
                    id("KZ2X"),
                    id("N7LEM"),
                    Origin::Circuit(Protocol::Telnet),
                    std::time::Instant::now(),
                )
            });
            sessions.insert(SessionRecord::circuit(
                id("KZ2X"),
                id("VK2DOT"),
                Address::Station(id("N7LEM")),
                Protocol::Netrom,
            ));
            sessions.insert(SessionRecord {
                remote: Some(Address::Station(id("N7LEM"))),
                port: Some(urf::types::port::Name::parse("vhf0").unwrap()),
                ..SessionRecord::new(
                    id("N7LEM"),
                    id("VK2DOT"),
                    Origin::Circuit(Protocol::Ax25),
                    std::time::Instant::now(),
                )
            });
            sessions.insert(SessionRecord::circuit(
                id("VK2DOT-7"),
                id("N7LEM"),
                Address::X121(urf::types::rose::Address::parse("2080110001").unwrap()),
                Protocol::Rose,
            ));
            sessions.insert(SessionRecord::new(
                id("N7LEM"),
                id("N7LEM"),
                Origin::Terminal,
                std::time::Instant::now(),
            ));
        }
        let entries = build_user_entries(&sessions.view());
        assert_eq!(
            entries.iter().map(|e| e.local.as_str()).collect::<Vec<_>>(),
            [
                "KZ2X (Telnet 127.0.0.1:42466)",
                "KZ2X (NET/ROM N7LEM)",
                "N7LEM (AX.25 port vhf0)",
                "VK2DOT-7 (ROSE 2080110001)",
                "N7LEM (HTTP terminal)",
            ]
        );
    }

    #[test]
    fn users_names_an_inp3_circuit_by_its_node_and_a_link_by_its_caller() {
        let id = |s: &str| station::Id::parse(s).unwrap();
        let netrom = SessionRecord::circuit(
            id("VK2DOT"),
            id("N7LEM"),
            Address::Station(id("VK2RZA")),
            Protocol::Inp3,
        );
        assert_eq!(arrival(&netrom), "VK2DOT (INP3 VK2RZA)");
        let link = SessionRecord::link(id("W1AW"), id("N7LEM"), std::time::Instant::now());
        assert_eq!(arrival(&link), "W1AW (AX.25)");
    }
}
