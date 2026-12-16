// SPDX-License-Identifier: ISC

//! Command implementations for the node shell.
//!
//! Callers invoke these directly; the transport layer handles
//! presentation (text formatting, HTML rendering).

use jiff::SignedDuration;
use urf::types::netrom::routing::Destination;
use urf::types::station;

use crate::command::DumpData;

use crate::command::DumpSessionEntry;

use crate::command::FwdStatData;

use crate::command::InfoData;

use crate::command::LinkedEntry;

use crate::command::LinksData;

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
use urf::station::sessions::Session;

use urf::store::mheard as mheard_store;

pub(crate) fn cmd_info(
    node_id: &station::Id,
    alias: Option<&urf::types::netrom::Alias>,
    info_msg: &str,
    sessions: &[Session],
) -> InfoData {
    InfoData {
        node_id: *node_id,
        alias: alias.cloned(),
        info_msg: info_msg.to_string(),
        session_count: sessions.len(),
    }
}

pub(crate) fn cmd_mheard_ext(
    mheard: &mheard_store::Handle,
    port_filter: Option<&urf::types::port::Name>,
) -> Vec<urf::types::mheard::Entry> {
    let entries = match port_filter {
        Some(port) => mheard.entries_for_port(port),
        None => mheard.all_entries(),
    };
    entries.unwrap_or_default()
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
    sessions: &[Session],
    packetd: urf::packetd::Attachment,
) -> StatsData {
    StatsData { system: SystemStats { uptime, sessions: sessions.len() }, packetd }
}

pub(crate) fn users(listed: &[Session], now: jiff::Timestamp) -> crate::command::UsersData {
    let sessions = listed
        .iter()
        .map(|session| crate::command::UserEntry {
            local: session.arrival(),
            placed: session.placed.as_ref().map(ToString::to_string),
            doing: session.doing.clone(),
            on_for: now.duration_since(session.since).unsigned_abs(),
        })
        .collect();
    crate::command::UsersData { sessions }
}

/// DUMP command -- returns a diagnostic dump of node state.
pub(crate) fn cmd_dump(
    node_id: &station::Id,
    alias: Option<&urf::types::netrom::Alias>,
    monitor_log: &urf::monitor::MonitorLog,
    sessions: &[Session],
    mheard: &mheard_store::Handle,
    packetd: urf::packetd::Attachment,
) -> DumpData {
    let session_entries = sessions
        .iter()
        .map(|session| DumpSessionEntry {
            caller: session.caller,
            service: session.service.clone(),
        })
        .collect();

    DumpData {
        node_id: *node_id,
        alias: alias.cloned(),
        session_count: sessions.len(),
        monitor_log: monitor_log.len(),
        mheard_count: mheard.count().unwrap_or(0),
        sessions: session_entries,
        packetd,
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
pub(crate) fn cmd_linked(sessions: &[Session]) -> Vec<LinkedEntry> {
    sessions
        .iter()
        .filter_map(|session| {
            let placed = session.placed.as_ref()?;
            Some(LinkedEntry { caller: session.caller, called: placed.called.clone() })
        })
        .collect()
}

fn node_names(dest: &Destination) -> Vec<NodeName> {
    let station = dest.station;
    if dest.aliases.is_empty() {
        return vec![NodeName { alias: None, station }];
    }
    dest.aliases.iter().map(|&alias| NodeName { alias: Some(alias), station }).collect()
}

pub(crate) fn cmd_nodes(tables: &urf::types::netrom::routing::Tables) -> NodesData {
    let mut nodes: Vec<NodeName> = tables.destinations.iter().flat_map(node_names).collect();
    nodes.sort_by_key(ToString::to_string);
    nodes.dedup();
    NodesData { nodes }
}

fn called(dest: &Destination, name: &str) -> Option<NodeName> {
    let is_the_call = dest.station.to_string().eq_ignore_ascii_case(name);
    node_names(dest).into_iter().find(|node| {
        is_the_call || node.alias.is_some_and(|alias| alias.as_str().eq_ignore_ascii_case(name))
    })
}

pub(crate) fn cmd_node(
    tables: &urf::types::netrom::routing::Tables,
    name: &str,
) -> Option<NodeRoutes> {
    let node = tables.destinations.iter().find_map(|dest| called(dest, name))?;
    let of_node = |dest: &&Destination| called(dest, name).is_some();
    let mut routes: Vec<_> = tables.destinations.iter().filter(of_node).cloned().collect();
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

    #[test]
    fn the_white_pages_answer_while_they_are_not_broadcast() {
        let wp = urf::store::wp::Handle::open(std::path::Path::new(":memory:")).unwrap();
        assert_eq!(cmd_wp(&wp, None), WpResult::Summary { record_count: 0 });
    }

    fn session(number: u64, caller: &str, protocol: urf::transport::Protocol) -> Session {
        Session {
            number,
            caller: station::Id::parse(caller).unwrap(),
            protocol,
            service: "NODE".to_owned(),
            pid: 4000 + u32::try_from(number).unwrap(),
            since: jiff::Timestamp::constant(1_760_000_000, 0),
            remote: None,
            port: None,
            doing: None,
            placed: None,
        }
    }

    #[test]
    fn users_counts_the_sessions_and_names_each_user_with_how_it_arrived() {
        use urf::station::sessions::Placed;
        use urf::transport::Address;
        use urf::transport::Protocol;
        let id = |s: &str| station::Id::parse(s).unwrap();
        let now = jiff::Timestamp::constant(1_760_000_065, 0);
        let listed = [
            Session {
                remote: Some(Address::Socket("127.0.0.1:42466".parse().unwrap())),
                doing: Some("BBS".to_owned()),
                ..session(1, "KZ2X", Protocol::Telnet)
            },
            Session {
                remote: Some(Address::Station(id("N7LEM"))),
                ..session(2, "KZ2X", Protocol::Netrom)
            },
            Session {
                remote: Some(Address::Station(id("N7LEM"))),
                port: Some(urf::types::port::Name::parse("vhf0").unwrap()),
                doing: Some("call".to_owned()),
                placed: Some(Placed {
                    protocol: Protocol::Ax25,
                    called: Address::Station(id("VK2DOT")),
                    port: Some(urf::types::port::Name::parse("vhf0").unwrap()),
                }),
                ..session(3, "N7LEM", Protocol::Ax25)
            },
            Session {
                remote: Some(Address::X121(
                    urf::types::rose::Address::parse("2080110001").unwrap(),
                )),
                ..session(4, "VK2DOT-7", Protocol::Rose)
            },
            session(5, "N7LEM", Protocol::Http),
        ];
        let entries = users(&listed, now).sessions;
        assert_eq!(
            entries
                .iter()
                .map(|e| (e.local.as_str(), e.placed.as_deref(), e.doing.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("KZ2X (Telnet 127.0.0.1:42466)", None, Some("BBS")),
                ("KZ2X (NET/ROM N7LEM)", None, None),
                ("N7LEM (AX.25 port vhf0)", Some("VK2DOT (AX.25 port vhf0)"), Some("call")),
                ("VK2DOT-7 (ROSE 2080110001)", None, None),
                ("N7LEM (HTTP)", None, None),
            ]
        );
        assert!(entries.iter().all(|e| e.on_for == std::time::Duration::from_secs(65)));
        assert_eq!(
            cmd_linked(&listed),
            [LinkedEntry { caller: id("N7LEM"), called: Address::Station(id("VK2DOT")) }]
        );
    }
}
