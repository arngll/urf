// SPDX-License-Identifier: MIT

//! Finger protocol server (RFC 1288).
//!
//! Listens on a configurable TCP port. A client sends an optional username
//! followed by `\r\n`, and the server responds with station/user information
//! and closes the connection.
//!
//! - An **empty query** lists all currently connected users.
//! - A **callsign query** returns the profile for that user (name, QTH,
//!   home BBS, last login, etc.).

use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;

use crate::store::profile::Store as _;
use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::codec::{Framed, LinesCodec};
use tokio_util::sync::CancellationToken;

use crate::core::sessions::SessionsView;
use crate::types::{station, user};

use crate::apps::util;

/// Maximum query line length to accept (bytes).
const MAX_QUERY_LEN: usize = 256;

/// A parsed Finger query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    /// Empty query — list online users.
    ListUsers,
    /// Specific callsign query.
    User(station::Callsign),
}

/// Parse a Finger query line (the part before `\r\n`).
pub fn parse_query(line: &str) -> Result<Query, station::Error> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        Ok(Query::ListUsers)
    } else {
        // Strip optional `/W` verbose flag (RFC 1288 §3.2.1).
        let call = trimmed.strip_prefix("/W ").unwrap_or(trimmed);
        station::Callsign::of(call.trim()).map(Query::User)
    }
}

/// Data gathered from the node for a list-users query.
#[derive(Debug, Clone)]
pub struct OnlineUser {
    pub description: String,
}

/// Format a Finger response for a specific user: their profile and
/// whether they are on the node now, or nothing.
pub fn format_user_response(node_id: &str, found: Option<(&user::Profile, bool)>) -> String {
    let Some((profile, online)) = found else {
        return "User not found.\r\n".to_string();
    };

    let last_on = if profile.last_connected == jiff::Timestamp::UNIX_EPOCH {
        "Never".into()
    } else {
        profile
            .last_connected
            .to_zoned(jiff::tz::TimeZone::UTC)
            .strftime("%Y-%m-%d %H:%M UTC")
            .to_string()
    };

    let status = if online { "Online" } else { "Offline" };

    let mut out = String::new();
    let _ = writeln!(out, "[{call}] at {node_id}", call = profile.call);
    if !profile.name.is_empty() {
        let _ = writeln!(out, "Name:     {}", profile.name);
    }
    if !profile.qth.is_empty() {
        let _ = writeln!(out, "QTH:      {}", profile.qth);
    }
    if !profile.homebbs.is_empty() {
        let _ = writeln!(out, "Home BBS: {}", profile.homebbs);
    }
    let _ = writeln!(out, "Last on:  {last_on}");
    let _ = writeln!(out, "Status:   {status}");

    // Convert to CRLF for the wire.
    out.replace('\n', "\r\n")
}

/// Format a Finger response listing all online users.
pub fn format_users_response(node_id: &str, users: &[OnlineUser]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Online users at {node_id}:");

    if users.is_empty() {
        let _ = writeln!(out, "  (none)");
    } else {
        for u in users {
            let _ = writeln!(out, "  {}", u.description);
        }
    }

    out.replace('\n', "\r\n")
}

/// Decomposed state for the Finger server.
///
/// Holds only the handles the Finger server needs.
#[derive(Clone)]
pub struct FingerState {
    pub node_id: station::Id,
    pub sessions: SessionsView,
    pub profiles: crate::store::profile::Handle,
}

/// Start the Finger server as a background tokio task.
pub async fn start_finger_server(
    addr: std::net::SocketAddr,
    state: FingerState,
    cancel: CancellationToken,
) -> Result<JoinHandle<()>, io::Error> {
    let listener = TcpListener::bind(addr).await?;
    log::info!("Finger server listening on {}", listener.local_addr().unwrap_or(addr));

    Ok(util::tcp_accept_loop(listener, "FINGER", cancel, move |stream, addr, permit| {
        let state = state.clone();
        async move {
            log::info!("Finger: connection from {addr}");
            if let Err(e) = handle_connection(stream, addr, &state).await {
                log::debug!("Finger {addr}: {e}");
            }
            log::info!("Finger: {addr} disconnected");
            drop(permit);
        }
    }))
}

/// Handle a single Finger connection.
async fn handle_connection(
    stream: TcpStream,
    addr: SocketAddr,
    state: &FingerState,
) -> io::Result<()> {
    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_QUERY_LEN));

    // Read the single query line.
    let line = match framed.next().await {
        Some(Ok(line)) => line,
        Some(Err(_)) => {
            // Line too long or I/O error.
            framed.get_mut().write_all(b"Query too long.\r\n").await?;
            return Ok(());
        }
        None => return Ok(()), // EOF before any data.
    };

    let query = match parse_query(&line) {
        Ok(query) => query,
        Err(e) => {
            log::debug!("Finger {addr}: {line:?} is not a query: {e}");
            framed
                .get_mut()
                .write_all(format!("{}: not a callsign.\r\n", line.trim()).as_bytes())
                .await?;
            return framed.get_mut().shutdown().await;
        }
    };
    log::debug!("Finger {addr}: {query:?}");

    let response = match query {
        Query::ListUsers => {
            let node_id = state.node_id.to_string();
            let users_data = crate::apps::commands::query_users(&state.sessions);

            let users: Vec<OnlineUser> = users_data
                .sessions
                .into_iter()
                .map(|entry| {
                    let desc = match entry.placed {
                        Some(placed) => format!("{} <--> {placed}", entry.local),
                        None => entry.local,
                    };
                    OnlineUser { description: desc }
                })
                .collect();

            format_users_response(&node_id, &users)
        }
        Query::User(ref operator) => {
            let node_id = state.node_id.to_string();
            let profile = match state.profiles.get(operator) {
                Ok(profile) => profile,
                Err(e) => {
                    log::error!("Finger {addr}: profile store: {e}");
                    framed.get_mut().write_all(b"Server error.\r\n").await?;
                    return framed.get_mut().shutdown().await;
                }
            };
            let online = state
                .sessions
                .snapshot()
                .iter()
                .any(|e| e.record.user.callsign() == operator.as_str());
            format_user_response(&node_id, profile.as_ref().map(|p| (p, online)))
        }
    };

    let writer = framed.get_mut();
    writer.write_all(response.as_bytes()).await?;
    writer.shutdown().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::who;

    #[test]
    fn parse_empty_query() {
        assert_eq!(parse_query(""), Ok(Query::ListUsers));
        assert_eq!(parse_query("\r\n"), Ok(Query::ListUsers));
        assert_eq!(parse_query("  \t  "), Ok(Query::ListUsers));
    }

    #[test]
    fn parse_callsign_query() {
        assert_eq!(parse_query("G8BPQ\r\n"), Ok(Query::User(who("G8BPQ"))));
        assert_eq!(parse_query("  g8bpq  "), Ok(Query::User(who("G8BPQ"))));
        assert!(parse_query("not a call").is_err());
    }

    #[test]
    fn parse_verbose_flag() {
        assert_eq!(parse_query("/W G8BPQ\r\n"), Ok(Query::User(who("G8BPQ"))));
    }

    #[test]
    fn format_user_found() {
        let at = jiff::Timestamp::from_second(1709568000).unwrap();
        let mut profile = user::Profile::new(&who("G8BPQ"), at);
        profile.name = "John Wiseman".into();
        profile.qth = "Northampton".into();
        profile.homebbs = "G8BPQ".into();
        profile.last_connected = at;
        assert_eq!(
            format_user_response("W1AW", Some((&profile, true))),
            "[G8BPQ] at W1AW\r\nName:     John Wiseman\r\nQTH:      Northampton\r\n\
             Home BBS: G8BPQ\r\nLast on:  2024-03-04 16:00 UTC\r\nStatus:   Online\r\n"
        );
    }

    #[test]
    fn format_user_not_found() {
        assert_eq!(format_user_response("W1AW", None), "User not found.\r\n");
    }

    #[test]
    fn format_user_never_connected() {
        let mut profile = user::Profile::new(&who("NEW"), jiff::Timestamp::UNIX_EPOCH);
        profile.last_connected = jiff::Timestamp::UNIX_EPOCH;
        assert_eq!(
            format_user_response("W1AW", Some((&profile, false))),
            "[NEW] at W1AW\r\nLast on:  Never\r\nStatus:   Offline\r\n"
        );
    }

    #[test]
    fn format_users_empty() {
        let resp = format_users_response("W1AW", &[]);
        assert!(resp.contains("Online users at W1AW"));
        assert!(resp.contains("(none)"));
    }

    #[test]
    fn format_users_list() {
        let users = vec![
            OnlineUser { description: "G8BPQ-2 Telnet".into() },
            OnlineUser { description: "M0ABC-1 RF Port 1".into() },
        ];
        let resp = format_users_response("W1AW", &users);
        assert!(resp.contains("G8BPQ-2 Telnet"));
        assert!(resp.contains("M0ABC-1 RF Port 1"));
    }
}
