// SPDX-License-Identifier: ISC

//! Finger protocol server (RFC 1288).
//!
//! A client sends an optional username followed by `\r\n`, and the server
//! responds with station/user information and closes the connection.
//!
//! - An **empty query** lists all currently connected users.
//! - A **callsign query** returns the profile for that user (name, QTH,
//!   home BBS, last login, etc.).

use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use winnow::ascii::space1;
use winnow::combinator::{opt, preceded};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::rest;

use bstr::BString;
use futures_util::StreamExt;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_util::codec::{AnyDelimiterCodec, Framed};

use urf::silence::unless_silent;
use urf::station;
use urf_mail::octets;
use userd_client::profile;
use userd_client::sessions::Sessions;

/// Maximum query line length to accept (bytes).
const MAX_QUERY_LEN: usize = 256;

const SILENCE: Duration = Duration::from_secs(60);

/// A parsed Finger query.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Query {
    /// Empty query — list online users.
    ListUsers,
    /// Specific callsign query.
    User(station::Callsign),
}

/// Parse a Finger query line (the part before `\r\n`).
fn parse_query(line: &[u8]) -> Option<Query> {
    let mut input = line.trim_ascii();
    let call = preceded(opt(("/W", space1)), rest::<_, ContextError>)
        .parse_next(&mut input)
        .unwrap_or_default();
    if call.is_empty() {
        Some(Query::ListUsers)
    } else {
        octets::parse::<station::Id>(call.trim_ascii()).map(|id| Query::User(id.callsign()))
    }
}

/// An online user, as listed in the answer to an empty query.
#[derive(Debug, Clone)]
struct OnlineUser {
    pub description: String,
}

/// Format the Finger response for a user: their profile and whether they
/// are online, or a line that says there is no such user.
fn format_user_response(
    node_id: &station::Id,
    found: Option<(&profile::Profile, bool)>,
) -> BString {
    let Some((profile, online)) = found else {
        return "User not found.\r\n".into();
    };

    let last_on = match profile.last_connected {
        None => "Never".to_owned(),
        Some(at) => urf::time::utc(at, "%Y-%m-%d %H:%M UTC"),
    };

    let status = if online { "Online" } else { "Offline" };

    let known = |label: &str, text: &[u8]| {
        if text.is_empty() { BString::default() } else { octets::between(label, text, "\r\n") }
    };
    bstr::concat([
        format!("[{call}] at {node_id}\r\n", call = profile.call).into(),
        known("Name:     ", &profile.name),
        known("QTH:      ", &profile.qth),
        known("Home BBS: ", profile.homebbs.as_deref().unwrap_or_default()),
        known("Hier:     ", profile.hier.as_deref().unwrap_or_default()),
        format!("Last on:  {last_on}\r\nStatus:   {status}\r\n").into(),
    ])
    .into()
}

/// Format a Finger response listing all online users.
fn format_users_response(node_id: &station::Id, users: &[OnlineUser]) -> String {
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

/// The handles that the Finger server needs.
pub struct State {
    pub node_id: station::Id,
    pub sessions: Sessions,
    pub profiles: profile::Handle,
}

async fn answer(query: &Query, addr: SocketAddr, state: &State) -> Option<BString> {
    let sessions =
        state.sessions.list().await.inspect_err(|e| log::error!("Finger {addr}: {e}")).ok()?;
    match query {
        Query::ListUsers => {
            let users: Vec<OnlineUser> = sessions
                .into_iter()
                .map(|session| OnlineUser {
                    description: format!(
                        "{} {} {}",
                        session.caller, session.protocol, session.service
                    ),
                })
                .collect();
            Some(format_users_response(&state.node_id, &users).into())
        }
        Query::User(operator) => {
            let profile = state
                .profiles
                .get(operator)
                .await
                .inspect_err(|e| log::error!("Finger {addr}: profile store: {e}"))
                .ok()?;
            let online =
                sessions.iter().any(|session| session.caller.callsign() == operator.as_str());
            Some(format_user_response(&state.node_id, profile.as_ref().map(|p| (p, online))))
        }
    }
}

/// Handle a single Finger connection.
pub async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    addr: SocketAddr,
    state: &State,
) -> io::Result<()> {
    let codec =
        AnyDelimiterCodec::new_with_max_length(b"\n".to_vec(), b"\r\n".to_vec(), MAX_QUERY_LEN);
    let mut framed = Framed::new(stream, codec);

    let line = match unless_silent("the client", SILENCE, framed.next()).await? {
        Some(Ok(line)) => line,
        Some(Err(_)) => {
            // Line too long or I/O error.
            framed.get_mut().write_all(b"Query too long.\r\n").await?;
            return Ok(());
        }
        None => return Ok(()), // EOF before any data.
    };

    let Some(query) = parse_query(&line) else {
        log::debug!("Finger {addr}: {line:?} is not a query");
        let refused = octets::between("", line.trim_ascii(), ": not a callsign.\r\n");
        framed.get_mut().write_all(&refused).await?;
        return framed.get_mut().shutdown().await;
    };
    log::debug!("Finger {addr}: {query:?}");

    let response = answer(&query, addr, state).await.unwrap_or_else(|| "Server error.\r\n".into());

    let writer = framed.get_mut();
    writer.write_all(&response).await?;
    writer.shutdown().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use urf::station::testing::who;
    use userd_client::sessions::Opening;

    async fn asked(sessions: Sessions, query: impl AsRef<[u8]>) -> BString {
        let state = State {
            node_id: "W1AW".parse::<station::Id>().unwrap(),
            sessions,
            profiles: userd::test_util::served().client.profiles,
        };
        let (mut client, server) = tokio::io::duplex(1024);
        client.write_all(query.as_ref()).await.unwrap();
        serve(server, SocketAddr::from(([127, 0, 0, 1], 79)), &state).await.unwrap();
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).await.unwrap();
        answer.into()
    }

    #[tokio::test]
    async fn a_query_that_is_no_callsign_is_answered_with_its_octets() {
        for (query, answer) in [
            (&b"JOHN.DOE\r\n"[..], &b"JOHN.DOE: not a callsign.\r\n"[..]),
            (b"M\xDCLLER\r\n", b"M\xDCLLER: not a callsign.\r\n"),
            (b"/W Ren\xE9\r\n", b"/W Ren\xE9: not a callsign.\r\n"),
        ] {
            let answered = asked(userd::test_util::sessions(), query).await;
            assert_eq!(answered, answer, "{}", query.escape_ascii());
        }
    }

    #[tokio::test]
    async fn a_query_longer_than_256_octets_is_too_long() {
        let query = [&[b'A'; 257][..], b"\r\n"].concat();
        assert_eq!(asked(userd::test_util::sessions(), query).await, "Query too long.\r\n");
    }

    #[tokio::test]
    async fn an_empty_query_lists_the_sessions_that_userd_has() {
        let sessions = userd::test_util::sessions();
        let opening = Opening {
            number: None,
            caller: "G8BPQ-2".parse::<station::Id>().unwrap(),
            protocol: urf::transport::Protocol::Telnet,
            service: "node".to_owned(),
            pid: None,
            since: jiff::Timestamp::UNIX_EPOCH,
            remote: None,
            port: None,
            terminal: userd_client::sessions::Terminal::Holder,
        };
        let _opened = sessions.open(&opening).await.unwrap();
        assert_eq!(
            asked(sessions, "\r\n").await,
            "Online users at W1AW:\r\n  G8BPQ-2 Telnet node\r\n"
        );
    }

    #[tokio::test]
    async fn a_query_that_userd_does_not_answer_is_a_server_error() {
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        assert_eq!(asked(Sessions::at(&nowhere), "\r\n").await, "Server error.\r\n");
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_asks_nothing_for_a_minute_is_hung_up_on() {
        let served = userd::test_util::served();
        let state = State {
            node_id: "W1AW".parse::<station::Id>().unwrap(),
            sessions: userd::test_util::sessions(),
            profiles: served.client.profiles,
        };
        let (mut client, server) = tokio::io::duplex(1024);
        let start = tokio::time::Instant::now();
        let served = serve(server, SocketAddr::from(([127, 0, 0, 1], 79)), &state);
        let served = tokio::time::timeout(std::time::Duration::from_secs(3600), served)
            .await
            .expect("the server gives the client up");
        assert_eq!(served.unwrap_err().to_string(), "the client has sent nothing for 1m");
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(60));
        let mut answer = String::new();
        client.read_to_string(&mut answer).await.unwrap();
        assert_eq!(answer, "");
    }

    #[test]
    fn parse_empty_query() {
        assert_eq!(parse_query(b""), Some(Query::ListUsers));
        assert_eq!(parse_query(b"\r\n"), Some(Query::ListUsers));
        assert_eq!(parse_query(b"  \t  "), Some(Query::ListUsers));
    }

    #[test]
    fn parse_callsign_query() {
        assert_eq!(parse_query(b"G8BPQ\r\n"), Some(Query::User(who("G8BPQ"))));
        assert_eq!(parse_query(b"  g8bpq  "), Some(Query::User(who("G8BPQ"))));
        assert_eq!(parse_query(b"not a call"), None);
        assert_eq!(parse_query(b"M\xDCLLER"), None);
    }

    #[test]
    fn parse_verbose_flag() {
        assert_eq!(parse_query(b"/W G8BPQ\r\n"), Some(Query::User(who("G8BPQ"))));
    }

    #[test]
    fn format_user_found() {
        let at = jiff::Timestamp::from_second(1709568000).unwrap();
        let mut profile = profile::Profile::new(&who("G8BPQ"), at);
        profile.name = "John Wiseman".into();
        profile.qth = "Northampton".into();
        profile.homebbs = urf_mail::message::At::new("G8BPQ");
        profile.last_connected = Some(at);
        assert_eq!(
            format_user_response(&"W1AW".parse::<station::Id>().unwrap(), Some((&profile, true))),
            "[G8BPQ] at W1AW\r\nName:     John Wiseman\r\nQTH:      Northampton\r\n\
             Home BBS: G8BPQ\r\nLast on:  2024-03-04 16:00 UTC\r\nStatus:   Online\r\n"
        );
    }

    #[test]
    fn a_users_hierarchical_address_is_answered_after_their_home_bbs() {
        let mut profile = profile::Profile::new(&who("KZ2X"), jiff::Timestamp::UNIX_EPOCH);
        profile.homebbs = urf_mail::message::At::new("KZ2X.AMPR.ORG");
        profile.hier = urf_mail::ha::Bbs::new("KZ2X.#EMA.MA.USA.NOAM");
        assert_eq!(
            format_user_response(&"W1AW".parse::<station::Id>().unwrap(), Some((&profile, false))),
            "[KZ2X] at W1AW\r\nHome BBS: KZ2X.AMPR.ORG\r\nHier:     KZ2X.#EMA.MA.USA.NOAM\r\n\
             Last on:  Never\r\nStatus:   Offline\r\n"
        );
    }

    #[test]
    fn what_a_user_says_of_themselves_is_answered_as_the_octets_they_are() {
        let mut profile = profile::Profile::new(&who("G8BPQ"), jiff::Timestamp::UNIX_EPOCH);
        profile.name = b"Ren\xE9".into();
        profile.qth = b"M\xFCnchen".into();
        profile.homebbs = urf_mail::message::At::new(b"M\xDCLLER");
        assert_eq!(
            format_user_response(&"W1AW".parse::<station::Id>().unwrap(), Some((&profile, false))),
            b"[G8BPQ] at W1AW\r\nName:     Ren\xE9\r\nQTH:      M\xFCnchen\r\n\
              Home BBS: M\xDCLLER\r\nLast on:  Never\r\nStatus:   Offline\r\n"
        );
    }

    #[test]
    fn format_user_not_found() {
        assert_eq!(
            format_user_response(&"W1AW".parse::<station::Id>().unwrap(), None),
            "User not found.\r\n"
        );
    }

    #[test]
    fn format_user_never_connected() {
        let profile = profile::Profile::new(&who("NEW"), jiff::Timestamp::UNIX_EPOCH);
        assert_eq!(
            format_user_response(&"W1AW".parse::<station::Id>().unwrap(), Some((&profile, false))),
            "[NEW] at W1AW\r\nLast on:  Never\r\nStatus:   Offline\r\n"
        );
    }

    #[test]
    fn format_users_empty() {
        assert_eq!(
            format_users_response(&"W1AW".parse::<station::Id>().unwrap(), &[]),
            "Online users at W1AW:\r\n  (none)\r\n"
        );
    }

    #[test]
    fn format_users_list() {
        let users = vec![
            OnlineUser { description: "G8BPQ-2 Telnet".into() },
            OnlineUser { description: "M0ABC-1 RF Port 1".into() },
        ];
        assert_eq!(
            format_users_response(&"W1AW".parse::<station::Id>().unwrap(), &users),
            "Online users at W1AW:\r\n  G8BPQ-2 Telnet\r\n  M0ABC-1 RF Port 1\r\n"
        );
    }
}
