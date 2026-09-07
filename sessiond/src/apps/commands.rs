// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Command implementations for the node shell.
//!
//! Each `cmd_*` function returns a structured data type from
//! [`crate::apps::command`] rather than a pre-formatted string.  Callers
//! invoke these directly; the transport layer handles presentation
//! (text formatting, HTML rendering).

use crate::types::port;
use crate::types::station;
use jiff::SignedDuration;

use crate::apps::command::{
    DumpData, DumpSessionEntry, FwdStatData, InfoData, LinkedEntry, LinksData, MheardEntry,
    NeighbourEntry, NodeCtext, NodeName, NodeRoutes, NodesData, RoutesData, StatsData, SystemStats,
    WpRecord, WpResult,
};
use crate::core::sessions::{Origin, SessionRecord, SessionsView};
use crate::core::transport::Protocol;

use crate::store::mheard as mheard_store;

// Store traits must be in scope for method dispatch on concrete Handle types.
use crate::store::hadr::Store as _;
use crate::store::wp::Store as _;

/// Build structured user entries for the `USERS` command.
pub(crate) fn build_user_entries(sessions: &SessionsView) -> Vec<crate::apps::command::UserEntry> {
    use crate::apps::command::UserEntry;

    let snap = sessions.snapshot();
    let mut entries = Vec::new();

    for entry in &snap {
        let session = &entry.record;
        let lhs = format_circuit_record(session);

        if let Some(partner_key) = session.crosslink {
            if let Some(partner) = snap.iter().find(|e| e.key == partner_key) {
                let arrow = if partner.record.state.is_connected() { "<-->" } else { "<~~>" };
                let rhs = format_circuit_record(&partner.record);
                entries.push(UserEntry {
                    local: lhs,
                    arrow: Some(arrow.to_string()),
                    remote: Some(rhs),
                });
            } else {
                entries.push(UserEntry { local: lhs, arrow: None, remote: None });
            }
        } else {
            entries.push(UserEntry { local: lhs, arrow: None, remote: None });
        }
    }

    entries
}

/// Format a session description for USERS display from a [`SessionRecord`].
fn format_circuit_record(session: &SessionRecord) -> String {
    let user = session.user.to_string();
    let user = user.trim();

    let with_remote = |name: &str| match &session.remote {
        Some(remote) => format!("{name}({remote} {user})"),
        None => format!("{name}({user})"),
    };
    match session.origin {
        Origin::Terminal => format!("Terminal({user})"),
        Origin::Engine(Protocol::Ax25) => format!("Uplink({user})"),
        Origin::Engine(Protocol::Arngll) => format!("ARNGLL({user})"),
        Origin::Engine(Protocol::Netrom | Protocol::Inp3) => with_remote("Circuit"),
        Origin::Engine(Protocol::Rose) => with_remote("ROSE"),
    }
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

pub fn cmd_help() -> &'static str {
    "\x20 AGWSTATUS   AGW interface status\n\
     \x20 APRS        APRS station list\n\
     \x20 ARP         ARP table\n\
     \x20 ATTACH      Attach session to a modem port\n\
     \x20 AXMHEARD    AXIP heard table\n\
     \x20 AXRESOLVER  AXIP routing table\n\
     \x20 BBS         Enter BBS/mail\n\
     \x20 BYE         Disconnect\n\
     \x20 CAL         Show date/time (UTC)\n\
     \x20 CHAT        Enter chat mode\n\
     \x20 CMS         CMS server status\n\
     \x20 CONNECT     Connect to a station\n\
     \x20 CQ          Send CQ on a port\n\
     \x20 DUMP        Node state diagnostic dump\n\
     \x20 EXCLUDE     Excluded callsigns\n\
     \x20 EXTRESTART  Restart extended port driver (sysop)\n\
     \x20 FINDBUFFS   Buffer/resource statistics\n\
     \x20 FLMSG       FLMSG integration status\n\
     \x20 FRACK       Shortcut for PORTVAL FRACK (sysop)\n\
     \x20 GETPORTCTEXT Get CTEXT for a port\n\
     \x20 HELP        Show this help\n\
     \x20 IDLETIME    Set session idle time\n\
     \x20 INFO        Node information\n\
     \x20 IPROUTE     IP route table\n\
     \x20 KISS        KISS TNC parameters (sysop)\n\
     \x20 LINKED      Show linked sessions\n\
     \x20 LINKS       Active L2 links (RESET sysop)\n\
     \x20 LISTEN      Toggle listen mode on a port\n\
     \x20 MAINT       Run housekeeping now\n\
     \x20 MAXFRAME    Shortcut for PORTVAL MAXFRAME (sysop)\n\
     \x20 MHEARD      Heard station list\n\
     \x20 MONTOFILE   Toggle monitor output to file (sysop)\n\
     \x20 NAT         NAT table entries\n\
     \x20 NC          Alias for CONNECT\n\
     \x20 NODES       Routing table\n\
     \x20 NRR         NETROM record route\n\
     \x20 PACLEN      Set session paclen\n\
     \x20 PASSWORD    Sysop authentication\n\
     \x20 PING        Ping a station\n\
     \x20 POLLNODES   Send NODES poll on a port (sysop)\n\
     \x20 PORTS       Port list\n\
     \x20 PORTVAL     Get/set per-port parameters\n\
     \x20 QTSM        QTS modem status\n\
     \x20 RADIO       CAT command to rig controller\n\
     \x20 REBOOT      Restart node (sysop)\n\
     \x20 RESPTIME    Shortcut for PORTVAL RESPTIME (sysop)\n\
     \x20 RESTART     Restart node (sysop)\n\
     \x20 RESTARTTNC  Restart TNC on a port (sysop)\n\
     \x20 RETRIES     Shortcut for PORTVAL RETRIES (sysop)\n\
     \x20 RIGRECONFIG Reconfigure rig controller (sysop)\n\
     \x20 ROUTES      Neighbor routes (SET/LOCK/CLEAR sysop)\n\
     \x20 SAVEMH      Save MHeard table (sysop)\n\
     \x20 SAVENODES   Save NETROM nodes (sysop)\n\
     \x20 SENDNODES   Broadcast NODES on all ports (sysop)\n\
     \x20 SENDRIF     Broadcast RIF on ports (sysop)\n\
     \x20 STARTCMS    Start CMS server (sysop)\n\
     \x20 STARTPORT   Start a stopped port (sysop)\n\
     \x20 STATS       Node statistics\n\
     \x20 STOPCMS     Stop CMS server (sysop)\n\
     \x20 STOPPORT    Stop a port (sysop)\n\
     \x20 SWITCHVAL   Get/set global parameters\n\
     \x20 TELRECONFIG Reconfigure telnet (sysop)\n\
     \x20 TELSTATUS   Telnet session status\n\
     \x20 TXDELAY     Shortcut for PORTVAL TXDELAY (sysop)\n\
     \x20 UNPROTO     Set unproto mode on a port\n\
     \x20 USERS       Connected users\n\
     \x20 UZ7HO       UZ7HO/AGW driver status\n\
     \x20 VALIDCALLS  Per-port valid callsigns (sysop)\n\
     \x20 VERSION     Show version\n\
     \x20 WL2KSYSOP   WL2K sysop reporting config (sysop)\n\
     \x20 WP          White Pages lookup\n"
}

/// Convert a store [`mheard::Entry`] into a command [`MheardEntry`].
fn store_to_mheard_entry(entry: crate::types::mheard::Entry) -> MheardEntry {
    MheardEntry {
        id: entry.id,
        port: port::Num::try_from(entry.port).unwrap_or(port::Num::new(1).unwrap()),
        last_heard: entry.last_heard,
        count: entry.count,
        mode: entry.mode,
        digis: entry.digis,
        frequency: entry.frequency,
        locator: entry.locator,
    }
}

pub fn cmd_mheard(mheard: &mheard_store::Handle) -> Vec<MheardEntry> {
    mheard.all_entries().unwrap_or_default().into_iter().map(store_to_mheard_entry).collect()
}

pub fn cmd_mheard_ext(
    mheard: &mheard_store::Handle,
    port_filter: Option<port::Num>,
) -> Vec<MheardEntry> {
    let all = mheard.all_entries().unwrap_or_default();
    all.into_iter()
        .filter(|entry| port_filter.is_none_or(|pf| entry.port == pf.get()))
        .map(store_to_mheard_entry)
        .collect()
}

pub fn cmd_wp(
    fallback_id: &station::Id,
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
    match wp.lookup(&call).ok().flatten() {
        Some(rec) => Ok(WpResult::Found(WpRecord {
            id: station::Id::parse(&rec.callsign).unwrap_or_else(|_| fallback_id.clone()),
            wp_type: rec.wp_type.as_char().to_string(),
            name: rec.name.clone(),
            homebbs: rec.first_homebbs.clone(),
            qth: rec.first_qth.clone(),
            zip: rec.first_zip.clone(),
            seen_count: rec.seen_count as u32,
        })),
        None => Ok(WpResult::NotFound { query: call }),
    }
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

/// Compute the expected challenge checksum for a set of indices into the password.
///
/// For each 1-based index `i`, takes the ASCII byte value at position `i-1`
/// in the password and sums them as `u16` values.
///
/// The user's response is also checksummed: sum the first 5 ASCII bytes of
/// whatever they type. If the sums match, the user is authenticated.
pub fn compute_challenge_checksum(password: &str, indices: &[usize]) -> u16 {
    let pw_bytes = password.as_bytes();
    let mut sum: u16 = 0;
    for &idx in indices {
        // indices are 1-based
        if idx >= 1 && idx <= pw_bytes.len() {
            sum = sum.wrapping_add(pw_bytes[idx - 1] as u16);
        }
    }
    sum
}

/// Verify a sysop password challenge response.
///
/// The user types 5 characters selected from the password at the given
/// positions. We sum the first 5 bytes of the response and compare
/// against the expected checksum.
///
/// Returns `true` if the response is correct.
pub fn verify_challenge_response(password: &str, indices: &[usize], response: &str) -> bool {
    let expected = compute_challenge_checksum(password, indices);
    let resp_bytes = response.as_bytes();
    let mut resp_sum: u16 = 0;
    let n = resp_bytes.len().min(5);
    for &b in &resp_bytes[..n] {
        resp_sum = resp_sum.wrapping_add(b as u16);
    }
    expected == resp_sum
}

/// Generate `count` distinct random 1-based indices in `1..=max`.
///
/// Uses a cryptographically secure RNG to prevent an adversary from
/// predicting which password characters will be challenged.
/// Number of password positions to challenge during sysop authentication.
const CHALLENGE_POSITION_COUNT: usize = 5;

/// Generate a sysop password challenge.
///
/// Returns position indices (1-based) for the challenge, or an error
/// if no sysop password is configured.
pub fn sysop_challenge(
    sysop_password: &str,
) -> Result<Vec<usize>, crate::apps::command::error::NoSysopPassword> {
    if sysop_password.is_empty() {
        Err(crate::apps::command::error::NoSysopPassword)
    } else {
        Ok(generate_challenge_indices(sysop_password.len(), CHALLENGE_POSITION_COUNT))
    }
}

/// Query active user session data.
pub fn query_users(
    node_id: &crate::types::station::Id,
    sessions: &SessionsView,
) -> crate::apps::command::UsersData {
    crate::apps::command::UsersData {
        node_id: node_id.to_string(),
        session_count: sessions.len(),
        sessions: build_user_entries(sessions),
    }
}

/// Generate `count` distinct random 1-based indices in `1..=max`.
///
/// Uses a cryptographically secure RNG to prevent an adversary from
/// predicting which password characters will be challenged.
pub(crate) fn generate_challenge_indices(max: usize, count: usize) -> Vec<usize> {
    if max == 0 {
        return Vec::new();
    }
    let actual = count.min(max);
    let mut rng = rand::thread_rng();
    rand::seq::index::sample(&mut rng, max, actual)
        .into_iter()
        .map(|i| i + 1) // 1-based
        .collect()
}

pub fn cmd_telstatus(sessions: &SessionsView) -> usize {
    sessions
        .snapshot()
        .iter()
        .filter(|e| e.record.origin == Origin::Terminal && e.record.remote.is_none())
        .count()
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

/// CAL command -- returns the current UTC date/time as a formatted string.
pub fn cmd_cal() -> String {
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
        dest.station.to_string() == name
            || dest.alias.as_ref().is_some_and(|alias| alias.as_str().eq_ignore_ascii_case(name))
    };
    let mut routes: Vec<_> = tables.destinations.iter().filter(|d| named(d)).cloned().collect();
    let node = node_name(routes.first()?);
    routes.sort_by_key(|route| std::cmp::Reverse(route.quality));
    Some(NodeRoutes { node, routes })
}

pub fn cmd_routes(tables: &crate::types::netrom::routing::Tables) -> RoutesData {
    let mut neighbours: Vec<NeighbourEntry> = tables
        .neighbours
        .iter()
        .map(|neighbour| {
            let mut via: Vec<&station::Id> = tables
                .destinations
                .iter()
                .filter(|d| d.neighbour == neighbour.station && d.port == neighbour.port)
                .map(|d| &d.station)
                .collect();
            via.sort();
            via.dedup();
            NeighbourEntry { neighbour: neighbour.clone(), nodes: via.len() }
        })
        .collect();
    neighbours.sort_by(|a, b| {
        (a.neighbour.port, &a.neighbour.station).cmp(&(b.neighbour.port, &b.neighbour.station))
    });
    RoutesData { neighbours }
}

pub fn cmd_links(status: &crate::core::transport::Status, now: jiff::Timestamp) -> LinksData {
    let mut circuits = status.circuits.clone();
    circuits.sort_by_key(|c| c.circuit);
    LinksData { now, circuits }
}

/// Returns the node-global CTEXT.
pub fn cmd_ctext(cfg: &station::Config) -> NodeCtext {
    let ctext = if cfg.beacons.ctext.is_empty() { None } else { Some(cfg.beacons.ctext.clone()) };
    NodeCtext { ctext }
}

/// FWDSTAT command — returns HADR forwarding statistics.
pub fn cmd_fwdstat(cfg: &station::Config, hadr: &crate::store::hadr::Handle) -> FwdStatData {
    let mut destinations = hadr.destinations().unwrap_or_else(|e| {
        log::error!("HADR destinations error: {e}");
        Vec::new()
    });
    destinations.sort_by(|a, b| a.dst.cmp(&b.dst));
    let enabled = cfg.mail.as_ref().is_some_and(|m| m.autofwd.enabled);
    FwdStatData { enabled, destinations }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_names_a_rose_far_end_by_number_and_an_arngll_session_as_arngll() {
        use crate::core::sessions::SessionStats;
        use crate::core::transport::Address;
        let id = |s: &str| station::Id::parse(s).unwrap();
        let rose = SessionRecord::circuit(
            id("VK2DOT"),
            id("N7LEM"),
            Address::X121(crate::types::rose::Address::parse("2080110001").unwrap()),
            Protocol::Rose,
            SessionStats::new(),
        );
        assert_eq!(format_circuit_record(&rose), "ROSE(2080110001 VK2DOT)");
        let arngll = SessionRecord {
            remote: Some(Address::Ham(crate::types::arngll::Address::parse("VK2DOT-7").unwrap())),
            ..SessionRecord::new(id("VK2DOT-7"), id("N7LEM"), Origin::Engine(Protocol::Arngll))
        };
        assert_eq!(format_circuit_record(&arngll), "ARNGLL(VK2DOT-7)");
        let netrom = SessionRecord::circuit(
            id("VK2DOT"),
            id("N7LEM"),
            Address::Station(id("VK2RZA")),
            Protocol::Inp3,
            SessionStats::new(),
        );
        assert_eq!(format_circuit_record(&netrom), "Circuit(VK2RZA VK2DOT)");
        let link = SessionRecord::link(id("W1AW"), id("N7LEM"), None);
        assert_eq!(format_circuit_record(&link), "Uplink(W1AW)");
    }

    #[test]
    fn generate_challenge_indices_correct_count() {
        let indices = generate_challenge_indices(20, 5);
        assert_eq!(indices.len(), 5);
    }

    #[test]
    fn generate_challenge_indices_all_in_range() {
        let indices = generate_challenge_indices(10, 5);
        for &idx in &indices {
            assert!((1..=10).contains(&idx));
        }
    }

    #[test]
    fn generate_challenge_indices_all_distinct() {
        let indices = generate_challenge_indices(10, 5);
        let mut sorted = indices.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 5);
    }

    #[test]
    fn generate_challenge_indices_small_password() {
        // Password of length 3, requesting 5 -- can only produce 3 distinct
        let indices = generate_challenge_indices(3, 5);
        assert_eq!(indices.len(), 3);
    }

    #[test]
    fn compute_checksum_basic() {
        // Password "ABCDEFGHIJ", indices [1, 2, 3, 4, 5]
        // Characters: A=65, B=66, C=67, D=68, E=69 => sum = 335
        let sum = compute_challenge_checksum("ABCDEFGHIJ", &[1, 2, 3, 4, 5]);
        assert_eq!(sum, 65 + 66 + 67 + 68 + 69);
    }

    #[test]
    fn compute_checksum_various_positions() {
        // Password "ABCDEFGHIJ", indices [1, 3, 5, 7, 9]
        // Characters: A=65, C=67, E=69, G=71, I=73 => sum = 345
        let sum = compute_challenge_checksum("ABCDEFGHIJ", &[1, 3, 5, 7, 9]);
        assert_eq!(sum, 65 + 67 + 69 + 71 + 73);
    }

    #[test]
    fn verify_correct_response() {
        // Password "ABCDEFGHIJ", indices [1, 2, 3, 4, 5]
        // Correct response = "ABCDE" (chars at positions 1-5)
        assert!(verify_challenge_response("ABCDEFGHIJ", &[1, 2, 3, 4, 5], "ABCDE"));
    }

    #[test]
    fn verify_wrong_response() {
        // Password "ABCDEFGHIJ", indices [1, 2, 3, 4, 5]
        // Wrong response = "ZZZZZ"
        assert!(!verify_challenge_response("ABCDEFGHIJ", &[1, 2, 3, 4, 5], "ZZZZZ"));
    }

    #[test]
    fn verify_empty_response_fails() {
        assert!(!verify_challenge_response("ABCDEFGHIJ", &[1, 2, 3, 4, 5], ""));
    }

    #[test]
    fn verify_case_sensitive() {
        // The checksum compares raw ASCII byte sums, so "abcde" != "ABCDE".
        assert!(!verify_challenge_response("ABCDEFGHIJ", &[1, 2, 3, 4, 5], "abcde"));
    }
}
