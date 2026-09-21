// SPDX-License-Identifier: MIT

//! Command implementations for the node shell.
//!
//! Each `cmd_*` function returns a structured data type from
//! [`crate::apps::command`] rather than a pre-formatted string.  Callers
//! invoke these directly; the transport layer handles presentation
//! (text formatting, HTML rendering).

use crate::types::station;
use jiff::SignedDuration;

use crate::apps::command::{
    DumpData, DumpSessionEntry, FwdStatData, InfoData, LinkedEntry, LinksData, MheardEntry,
    NeighborEntry, NodeCtext, NodeName, NodeRoutes, NodesData, RoutesData, StatsData, SystemStats,
    WpRecord, WpResult,
};
use crate::core::sessions::{Origin, Placed, SessionRecord, SessionsView};
use crate::core::transport::Address;

use crate::store::mheard as mheard_store;

// Store traits must be in scope for method dispatch on concrete Handle types.
use crate::store::hadr::Store as _;
use crate::store::wp::Store as _;

/// Build structured user entries for the `USERS` command.
pub(crate) fn build_user_entries(sessions: &SessionsView) -> Vec<crate::apps::command::UserEntry> {
    sessions
        .snapshot()
        .iter()
        .map(|entry| crate::apps::command::UserEntry {
            local: arrival(&entry.record),
            placed: entry.record.placed.as_ref().map(call_placed),
            doing: entry.record.doing.as_ref().map(ToString::to_string),
            on_for: entry.record.connect_time.map(|since| since.elapsed()),
        })
        .collect()
}

/// Format a session description for USERS display from a [`SessionRecord`].
pub(crate) fn arrival(session: &SessionRecord) -> String {
    let how = match session.origin {
        Origin::Terminal => "HTTP terminal".to_owned(),
        Origin::Engine(protocol) => {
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

pub fn cmd_info(
    node_id: &station::Id,
    alias: &str,
    info_msg: &str,
    sessions: &SessionsView,
) -> InfoData {
    InfoData {
        node_id: node_id.clone(),
        alias: alias.to_string(),
        info_msg: info_msg.to_string(),
        session_count: sessions.len(),
    }
}

/// Convert a store [`mheard::Entry`] into a command [`MheardEntry`].
fn store_to_mheard_entry(entry: crate::types::mheard::Entry) -> MheardEntry {
    MheardEntry {
        id: entry.id,
        port: entry.port,
        last_heard: entry.last_heard,
        count: entry.count,
        mode: entry.mode,
        digis: entry.digis,
        frequency: Some(entry.frequency).filter(|s| !s.is_empty()),
        locator: Some(entry.locator).filter(|s| !s.is_empty()),
    }
}

pub fn cmd_mheard(mheard: &mheard_store::Handle) -> Vec<MheardEntry> {
    mheard.all_entries().unwrap_or_default().into_iter().map(store_to_mheard_entry).collect()
}

pub fn cmd_mheard_ext(
    mheard: &mheard_store::Handle,
    port_filter: Option<&str>,
) -> Vec<MheardEntry> {
    let all = mheard.all_entries().unwrap_or_default();
    all.into_iter()
        .filter(|entry| port_filter.is_none_or(|name| entry.port.as_deref() == Some(name)))
        .map(store_to_mheard_entry)
        .collect()
}

pub fn cmd_wp(
    wp: &crate::store::wp::Handle,
    query: &str,
) -> Result<WpResult, crate::apps::command::error::WpDisabled> {
    if !wp.enabled().unwrap_or_else(|e| {
        log::error!("WP store error: {e}");
        false
    }) {
        return Err(crate::apps::command::error::WpDisabled);
    }
    if query.is_empty() {
        let record_count = wp.record_count().unwrap_or_else(|e| {
            log::error!("WP record_count error: {e}");
            0
        });
        return Ok(WpResult::Summary { record_count });
    }
    let call = query.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
    let found = wp.lookup(&call).unwrap_or_else(|e| {
        log::error!("WP lookup error: {e}");
        None
    });
    let Some(rec) = found else {
        return Ok(WpResult::NotFound { query: call });
    };
    let id = match station::Id::parse(&rec.callsign) {
        Ok(id) => id,
        Err(e) => {
            log::error!("WP record {:?} holds no callsign: {e}", rec.callsign);
            return Ok(WpResult::NotFound { query: call });
        }
    };
    Ok(WpResult::Found(WpRecord {
        id,
        wp_type: rec.wp_type.as_char().to_string(),
        name: rec.name.clone(),
        homebbs: rec.first_homebbs.clone(),
        qth: rec.first_qth.clone(),
        zip: rec.first_zip.clone(),
        seen_count: rec.seen_count as u32,
    }))
}

#[allow(clippy::too_many_arguments)]
pub fn cmd_stats(uptime: SignedDuration, sessions: &SessionsView) -> StatsData {
    StatsData {
        system: Some(SystemStats {
            uptime,
            sessions: sessions.len(),
            streams: sessions.stream_count(),
        }),
    }
}

/// Query active user session data.
pub fn query_users(sessions: &SessionsView) -> crate::apps::command::UsersData {
    crate::apps::command::UsersData { sessions: build_user_entries(sessions) }
}

/// DUMP command -- returns a diagnostic dump of node state.
#[allow(clippy::too_many_arguments)]
pub fn cmd_dump(
    node_id: &station::Id,
    alias: &str,
    monitor_log: &crate::core::monitor::MonitorLog,
    sessions: &SessionsView,
    mheard: &mheard_store::Handle,
) -> DumpData {
    let snap = sessions.snapshot();
    let session_entries = snap
        .iter()
        .map(|entry| DumpSessionEntry {
            user: entry.record.user.clone(),
            my_id: entry.record.my_id.clone(),
        })
        .collect();

    DumpData {
        node_id: node_id.clone(),
        alias: alias.to_string(),
        session_count: sessions.len(),
        stream_count: sessions.stream_count(),
        monitor_log: monitor_log.lock().unwrap().len(),
        mheard_count: mheard.count().unwrap_or(0),
        sessions: session_entries,
    }
}

pub fn cmd_version() -> String {
    format!("noded {}\n", env!("CARGO_PKG_VERSION"))
}

/// DATE command -- returns the current UTC date and time as a formatted string.
pub fn cmd_date() -> String {
    jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .strftime("%d %b %Y %H:%M:%S UTC")
        .to_string()
}

/// LINKED command -- returns linked (gateway) session entries.
pub fn cmd_linked(sessions: &SessionsView) -> Vec<LinkedEntry> {
    sessions
        .snapshot()
        .iter()
        .map(|entry| LinkedEntry {
            user: entry.record.user.clone(),
            my_id: entry.record.my_id.clone(),
        })
        .collect()
}

fn node_name(dest: &crate::types::netrom::routing::Destination) -> NodeName {
    NodeName { alias: dest.alias.clone(), station: dest.station.clone() }
}

pub fn cmd_nodes(tables: &crate::types::netrom::routing::Tables) -> NodesData {
    let mut nodes: Vec<NodeName> = tables.destinations.iter().map(node_name).collect();
    nodes.sort_by_key(ToString::to_string);
    nodes.dedup();
    NodesData { nodes }
}

pub fn cmd_node(tables: &crate::types::netrom::routing::Tables, name: &str) -> Option<NodeRoutes> {
    let named = |dest: &crate::types::netrom::routing::Destination| {
        dest.station.to_string().eq_ignore_ascii_case(name)
            || dest.alias.as_ref().is_some_and(|alias| alias.as_str().eq_ignore_ascii_case(name))
    };
    let mut routes: Vec<_> = tables.destinations.iter().filter(|d| named(d)).cloned().collect();
    let node = node_name(routes.first()?);
    routes.sort_by_key(|route| std::cmp::Reverse(route.quality));
    Some(NodeRoutes { node, routes })
}

pub fn cmd_routes(tables: &crate::types::netrom::routing::Tables) -> RoutesData {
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

pub fn cmd_links(status: &crate::core::transport::Status, now: jiff::Timestamp) -> LinksData {
    let mut circuits = status.circuits.clone();
    circuits.sort_by_key(|c| c.circuit);
    LinksData { now, circuits }
}

/// Returns the node-global CTEXT.
pub fn cmd_ctext(cfg: &station::Config) -> NodeCtext {
    let ctext = if cfg.station.ctext.is_empty() { None } else { Some(cfg.station.ctext.clone()) };
    NodeCtext { ctext }
}

/// FWDSTAT command — returns HADR forwarding statistics.
pub fn cmd_fwdstat(cfg: &station::Config, hadr: &crate::store::hadr::Handle) -> FwdStatData {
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
    use crate::core::transport::Protocol;

    #[test]
    fn users_counts_the_sessions_and_names_each_user_with_how_it_arrived() {
        use crate::core::sessions::{SessionStats, Sessions};
        let id = |s: &str| station::Id::parse(s).unwrap();
        let sessions = Sessions::new();
        {
            let mut table = sessions.inner().write().unwrap();
            table.insert(SessionRecord {
                remote: Some(Address::Socket("127.0.0.1:42466".parse().unwrap())),
                ..SessionRecord::new(id("KZ2X"), id("N7LEM"), Origin::Engine(Protocol::Telnet))
            });
            table.insert(SessionRecord::circuit(
                id("KZ2X"),
                id("VK2DOT"),
                Address::Station(id("N7LEM")),
                Protocol::Netrom,
                SessionStats::new(),
            ));
            table.insert(SessionRecord {
                remote: Some(Address::Station(id("N7LEM"))),
                port: Some("vhf0".to_owned()),
                ..SessionRecord::new(id("N7LEM"), id("VK2DOT"), Origin::Engine(Protocol::Ax25))
            });
            table.insert(SessionRecord::circuit(
                id("VK2DOT-7"),
                id("N7LEM"),
                Address::X121(crate::types::rose::Address::parse("2080110001").unwrap()),
                Protocol::Rose,
                SessionStats::new(),
            ));
            table.insert(SessionRecord::new(id("N7LEM"), id("N7LEM"), Origin::Terminal));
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
        assert!(
            entries.iter().all(|e| e.on_for.is_some()),
            "every session says how long it has been on: {entries:?}"
        );
    }

    #[test]
    fn users_names_an_inp3_circuit_by_its_node_and_a_link_by_its_caller() {
        use crate::core::sessions::SessionStats;
        let id = |s: &str| station::Id::parse(s).unwrap();
        let netrom = SessionRecord::circuit(
            id("VK2DOT"),
            id("N7LEM"),
            Address::Station(id("VK2RZA")),
            Protocol::Inp3,
            SessionStats::new(),
        );
        assert_eq!(arrival(&netrom), "VK2DOT (INP3 VK2RZA)");
        let link = SessionRecord::link(id("W1AW"), id("N7LEM"), None);
        assert_eq!(arrival(&link), "W1AW (AX.25)");
    }
}
