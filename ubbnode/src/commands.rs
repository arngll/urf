// SPDX-License-Identifier: ISC

//! Command implementations for the node shell.

use jiff::{SignedDuration, Timestamp};
use urf::netrom::routing::Destination;
use urf::station;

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
use userd_client::sessions::Session;

use urf::stationd::heard;

pub(crate) fn cmd_info(
    node_id: &station::Id,
    alias: Option<&urf::netrom::Alias>,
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

pub(crate) async fn cmd_mheard_ext(
    mheard: &heard::List,
    port_filter: Option<&urf::port::Name>,
) -> Option<Vec<heard::Entry>> {
    let entries = mheard.entries(port_filter).await;
    entries.inspect_err(|e| log::warn!("cannot read the heard list: {e}")).ok()
}

pub(crate) async fn cmd_wp(
    wp: &userd_client::wp::Handle,
    call: Option<&station::Callsign>,
) -> Result<WpResult, userd_client::Error> {
    let Some(call) = call else {
        return Ok(WpResult::Summary { record_count: wp.record_count().await? });
    };
    let Some(rec) = wp.lookup(call).await? else {
        return Ok(WpResult::NotFound { call: *call });
    };
    Ok(WpResult::Found(WpRecord {
        id: rec.callsign.into(),
        wp_type: rec.wp_type,
        name: rec.name.clone(),
        homebbs: rec.first_homebbs.clone(),
        qth: rec.first_qth.clone(),
        zip: rec.first_zip.clone(),
        seen_count: u32::from(rec.seen_count),
    }))
}

pub(crate) fn cmd_stats(
    station_started: Option<Timestamp>,
    session_started: Timestamp,
    sessions: &[Session],
    packetd: urf::packetd::Attachment,
    now: Timestamp,
) -> StatsData {
    let age = |started: Timestamp| now.duration_since(started).max(SignedDuration::ZERO);
    let system = SystemStats {
        uptime: station_started.map(age),
        session_age: age(session_started),
        sessions: sessions.len(),
    };
    StatsData { system, packetd }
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

/// Returns a diagnostic dump of node state, for the DUMP command.
pub(crate) fn cmd_dump(
    node_id: &station::Id,
    alias: Option<&urf::netrom::Alias>,
    sessions: &[Session],
    mheard: Option<&[heard::Entry]>,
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
        mheard_count: mheard.map(<[_]>::len),
        sessions: session_entries,
        packetd,
    }
}

pub(crate) fn cmd_version() -> String {
    format!("ubbnode {}\n", env!("CARGO_PKG_VERSION"))
}

/// Returns the current UTC date and time as text, for the DATE command.
pub(crate) fn cmd_date(now: jiff::Timestamp) -> String {
    urf::time::utc(now, "%d %b %Y %H:%M:%S UTC")
}

/// Returns the sessions that have placed a call, for the LINKED command.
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

pub(crate) fn cmd_nodes(tables: &urf::netrom::routing::Tables) -> NodesData {
    let mut nodes: Vec<NodeName> = tables.destinations.iter().flat_map(node_names).collect();
    nodes.sort_by_key(ToString::to_string);
    nodes.dedup();
    NodesData { nodes }
}

fn called(dest: &Destination, name: &[u8]) -> Option<NodeName> {
    let is_the_call = dest.station.to_string().as_bytes().eq_ignore_ascii_case(name);
    node_names(dest).into_iter().find(|node| {
        is_the_call
            || node.alias.is_some_and(|alias| alias.as_str().as_bytes().eq_ignore_ascii_case(name))
    })
}

pub(crate) fn cmd_node(tables: &urf::netrom::routing::Tables, name: &[u8]) -> Option<NodeRoutes> {
    let node = tables.destinations.iter().find_map(|dest| called(dest, name))?;
    let of_node = |dest: &&Destination| called(dest, name).is_some();
    let mut routes: Vec<_> = tables.destinations.iter().filter(of_node).cloned().collect();
    routes.sort_by_key(|route| std::cmp::Reverse(route.quality));
    Some(NodeRoutes { node, routes })
}

pub(crate) fn cmd_routes(tables: &urf::netrom::routing::Tables) -> RoutesData {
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
pub(crate) fn cmd_ctext(cfg: &urf_config::Config) -> NodeCtext {
    NodeCtext { ctext: cfg.station.ctext.clone() }
}

/// Returns the HADR forwarding statistics, for the FWDSTAT command.
pub(crate) async fn cmd_fwdstat(
    cfg: &urf_config::Config,
    hadr: &messagesd_client::hadr::Handle,
) -> Result<FwdStatData, messagesd_client::Error> {
    let mut destinations = hadr.destinations().await?;
    destinations.sort_by(|a, b| a.dst.cmp(&b.dst));
    let enabled = cfg.mail().is_some_and(|m| m.autofwd.enabled);
    Ok(FwdStatData { enabled, destinations })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_white_pages_answer_while_they_are_not_broadcast() {
        let wp = userd::test_util::served().client.wp;
        assert_eq!(cmd_wp(&wp, None).await.unwrap(), WpResult::Summary { record_count: 0 });
    }

    fn session(number: u64, caller: &str, protocol: urf::transport::Protocol) -> Session {
        Session {
            number: userd_client::sessions::Number::new(number).unwrap(),
            caller: caller.parse::<station::Id>().unwrap(),
            protocol,
            service: "NODE".to_owned(),
            pid: None,
            since: jiff::Timestamp::constant(1_760_000_000, 0),
            remote: None,
            port: None,
            doing: None,
            placed: None,
        }
    }

    #[test]
    fn users_counts_the_sessions_and_names_each_user_with_how_it_arrived() {
        use urf::transport::Address;
        use urf::transport::Protocol;
        use userd_client::sessions::Placed;
        let id = |s: &str| s.parse::<station::Id>().unwrap();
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
                port: Some("vhf0".parse::<urf::port::Name>().unwrap()),
                doing: Some("call".to_owned()),
                placed: Some(Placed {
                    protocol: Protocol::Ax25,
                    called: Address::Station(id("VK2DOT")),
                    port: Some("vhf0".parse::<urf::port::Name>().unwrap()),
                }),
                ..session(3, "N7LEM", Protocol::Ax25)
            },
            Session {
                remote: Some(Address::X121("2080110001".parse::<urf::rose::Address>().unwrap())),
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
