// SPDX-License-Identifier: MIT

//! Transport-agnostic interactive command session.
//!
//! Design: [session-modes](/docs/design/session-modes.md)
//!
//! Provides two layers of abstraction:
//!
//! - [`State`] — per-connection state (callsign, sysop, idle timeout,
//!   session-local parameters). Used directly by SSH and HTTP transports
//!   that manage their own IO.
//!
//! - [`Session`] — a unified command/mode state machine generic over
//!   [`Io`]. Owns a [`State`], a [`Maker`](mode::Maker) for machinery
//!   modes, and an [`AppModes`](mode::AppModes) registry for
//!   application modes, implementing the full command → chat → BBS →
//!   connected mode lifecycle. Telnet and radio transports provide
//!   [`Io`] adapters and delegate all mode logic to `Session::run()`.
//!
//! Sessions created with [`State::open`] register in the node's session
//! table (visible in `USERS` output) and are deregistered when dropped.

pub mod mode;

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::core::sessions::{Origin, SessionRecord, Sessions};
use crate::types::keys::SessionKey;
use crate::types::station;

use crate::apps::tty::Tty;

pub(crate) fn calling_as(
    arrived: Option<Origin>,
    user: &station::Id,
    station: &station::Id,
    ax25_callsign: Option<&station::Id>,
) -> station::Id {
    use crate::core::transport::Protocol;
    let over_the_air = match arrived {
        Some(Origin::Engine(
            Protocol::Ax25 | Protocol::Netrom | Protocol::Inp3 | Protocol::Rose,
        )) => true,
        Some(
            Origin::Engine(Protocol::Telnet | Protocol::Ssh | Protocol::Sftp) | Origin::Terminal,
        )
        | None => false,
    };
    if over_the_air {
        user.with_ssid(user.ssid().flipped())
    } else if user == station {
        ax25_callsign.cloned().unwrap_or_else(|| station.clone())
    } else {
        user.clone()
    }
}

// ── Error ─────────────────────────────────────────────────────────

/// Errors that terminate a session.
#[derive(Debug)]
pub enum Error {
    /// The underlying IO connection was lost.
    Disconnected,
    /// The node's main loop has shut down.
    StationGone,
    /// The session exceeded its idle timeout.
    IdleTimeout,
    /// A transport-specific IO error.
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected => write!(f, "Disconnected"),
            Self::StationGone => write!(f, "Station unavailable"),
            Self::IdleTimeout => write!(f, "Idle timeout"),
            Self::Io(msg) => write!(f, "IO error: {msg}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

impl From<Box<dyn std::error::Error + Send + Sync>> for Error {
    fn from(e: Box<dyn std::error::Error + Send + Sync>) -> Self {
        Self::Io(e.to_string())
    }
}

// ── Unified Session ────────────────────────────────────────────────

/// Transport-agnostic session lifecycle wrapper.
///
/// Generic over [`Io`], this struct implements the mode-switching loop.
/// It owns IO, per-session state, a [`Maker`](mode::Maker) for
/// machinery modes, an [`AppModes`](mode::AppModes) registry for
/// application modes, and a mode cache.  Individual modes (Node, BBS,
/// Chat, Gateway) own their own command loops, parsing, and state.
///
/// Transports provide an [`Io`] adapter and call [`Session::run`] to
/// enter the lifecycle loop.
pub struct Session {
    /// Transport IO adapter.
    pub tty: Tty,
    /// Per-connection session state.
    pub state: State,
    /// Factory for constructing machinery modes (gateway, spawn, …).
    maker: mode::Maker,
    /// Registry of application mode factories (Node, BBS, Chat).
    app_modes: Arc<mode::AppModes>,
    /// Which mode to start in.
    initial: mode::Next,
}

impl Session {
    /// Create a new session.
    ///
    /// `maker` constructs machinery modes; `app_modes` is the
    /// binary-assembled registry of application modes; `initial`
    /// selects the starting mode (typically
    /// [`Next::Node`](mode::Next::Node) for interactive sessions).
    pub fn new(
        tty: Tty,
        state: State,
        maker: mode::Maker,
        app_modes: Arc<mode::AppModes>,
        initial: mode::Next,
    ) -> Self {
        Self { tty, state, maker, app_modes, initial }
    }

    /// Run the session until it ends.
    ///
    /// Enters the initial mode, then loops: each mode runs until it
    /// returns a transition ([`Some(Next)`](mode::Next)) or disconnect
    /// (`None`).  On transition, the current mode is suspended and the
    /// next mode is fetched from the cache (or created via the
    /// [`AppModes`](mode::AppModes) registry or [`Maker`](mode::Maker)).
    pub async fn run(&mut self) -> Result<(), Error> {
        let mut cache = mode::Cache::new();
        let mut next = self.initial.clone();
        loop {
            log::debug!("session loop: entering mode {:?}", next);
            self.state.doing(crate::core::sessions::Doing::from(&next));
            let fallback = next.kind().map(|_| mode::Next::Node);
            let mode = cache
                .get_or_create(
                    &next,
                    &self.maker,
                    &self.app_modes,
                    &self.state,
                    fallback,
                    &mut self.tty,
                )
                .await;
            match mode.run(&mut self.tty, &mut self.state).await {
                Some(n) => {
                    log::debug!("session loop: mode returned Some({n:?})");
                    mode.suspend(&mut self.tty);
                    next = n;
                }
                None => {
                    log::debug!("session loop: mode returned None → disconnecting");
                    return Err(Error::Disconnected);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Proven {
    pub authenticated: bool,
    pub sysop: bool,
    pub may_transmit: bool,
}

impl Default for Proven {
    fn default() -> Self {
        Self::nothing()
    }
}

impl Proven {
    pub fn nothing() -> Self {
        Self { authenticated: false, sysop: false, may_transmit: true }
    }

    pub fn callsign() -> Self {
        Self { authenticated: true, sysop: false, may_transmit: true }
    }

    pub fn sysop() -> Self {
        Self { authenticated: true, sysop: true, may_transmit: true }
    }

    pub fn listening_only() -> Self {
        Self { authenticated: false, sysop: false, may_transmit: false }
    }
}

/// Per-connection session state tied to an authenticated user.
pub struct State {
    /// Authenticated station identity.
    pub id: station::Id,
    /// Whether this user has sysop privileges.
    pub sysop: bool,
    pub may_transmit: bool,
    pub authenticated: bool,
    /// Time of last command activity.
    pub last_activity: Instant,
    /// Cached node identity (for prompt formatting).
    node_id: station::Id,
    registered: Option<Registered>,
    /// Per-session listen mask (bitmask of ports to monitor).
    pub listen_mask: u16,
    /// Per-session packet length override.
    pub paclen: u16,
    /// Per-session idle timeout in seconds (0 = use default).
    pub idle_timeout_secs: u16,
}

#[derive(Debug)]
struct Registered {
    key: SessionKey,
    sessions: Sessions,
    id: station::Id,
}

impl Drop for Registered {
    fn drop(&mut self) {
        self.sessions.inner().write().unwrap_or_else(|e| e.into_inner()).remove(self.key);
        log::info!("Session closed: {}", self.id);
    }
}

impl State {
    /// Create a session without registering in the node's session table.
    ///
    /// Suitable for unit tests or contexts where node registration is
    /// unnecessary.
    pub fn new(id: station::Id, proven: Proven, node_id: station::Id) -> Self {
        Self {
            id,
            sysop: proven.sysop,
            authenticated: proven.authenticated,
            may_transmit: proven.may_transmit,
            last_activity: Instant::now(),
            node_id,
            registered: None,
            listen_mask: 0,
            paclen: 0,
            idle_timeout_secs: 0,
        }
    }

    /// Wrap an existing session key without re-registering.
    ///
    /// Suitable for radio sessions where the L2 layer has already
    /// registered the session in the node's table.
    pub fn from_key(
        id: station::Id,
        proven: Proven,
        node_id: station::Id,
        session_key: SessionKey,
        sessions: &Sessions,
    ) -> Self {
        Self {
            registered: Some(Registered {
                key: session_key,
                sessions: sessions.clone(),
                id: id.clone(),
            }),
            id,
            sysop: proven.sysop,
            authenticated: proven.authenticated,
            may_transmit: proven.may_transmit,
            last_activity: Instant::now(),
            node_id,
            listen_mask: 0,
            paclen: 0,
            idle_timeout_secs: 0,
        }
    }

    /// Create a session and register it in the session registry.
    ///
    /// The session appears in `USERS` output as `{id} (HTTP terminal)`.
    pub fn open(
        id: station::Id,
        proven: Proven,
        node_id: station::Id,
        sessions: &Sessions,
    ) -> Self {
        let record = SessionRecord::new(id.clone(), node_id.clone(), Origin::Terminal);
        let session_key = sessions.inner().write().unwrap().insert(record);
        log::info!("Session opened: {id}");
        Self::from_key(id, proven, node_id, session_key, sessions)
    }

    /// Return the session key, if this session is registered.
    pub fn session_key(&self) -> Option<SessionKey> {
        self.registered.as_ref().map(|r| r.key)
    }

    pub fn sessions(&self) -> Option<crate::core::sessions::SessionsView> {
        self.registered.as_ref().map(|r| r.sessions.view())
    }

    pub fn doing(&self, doing: crate::core::sessions::Doing) {
        let Some(registered) = &self.registered else { return };
        let mut table = registered.sessions.inner().write().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = table.get_mut(registered.key) {
            record.doing = Some(doing);
        }
    }

    pub fn roles(&self) -> Vec<crate::identity::Role> {
        let mut held = Vec::new();
        if self.sysop {
            held.push(crate::identity::Role::Sysop);
        }
        held
    }

    pub fn environment(&self) -> Vec<(&'static str, String)> {
        let roles: Vec<&str> = self.roles().iter().map(|role| role.name()).collect();
        let mut env = vec![
            ("CALLSIGN", self.id.to_string()),
            ("NODE", self.node_id.to_string()),
            ("AUTHENTICATED", self.authenticated.to_string()),
            ("ROLES", roles.join(",")),
            ("PACLEN", self.paclen.to_string()),
        ];
        if let Some(registered) = &self.registered {
            let table = registered.sessions.inner().read().unwrap_or_else(|e| e.into_inner());
            if let Some(record) = table.get(registered.key) {
                env.push((
                    "PROTOCOL",
                    match record.origin {
                        Origin::Engine(protocol) => protocol.word().to_owned(),
                        Origin::Terminal => "TERMINAL".to_owned(),
                    },
                ));
                if let Some(remote) = &record.remote {
                    env.push(("REMOTE", remote.to_string()));
                }
                if let Some(port) = &record.port {
                    env.push(("PORT", port.clone()));
                }
            }
        }
        env
    }

    /// Generate the command prompt string.
    pub fn prompt(&self) -> String {
        format!("{} > ", self.node_id)
    }

    /// The station this session reached, which is what a call it
    /// places on the caller's behalf is placed from.
    pub fn node_id(&self) -> &station::Id {
        &self.node_id
    }

    /// Record activity (resets idle timeout).
    pub fn touch(&mut self) {
        self.last_activity = Instant::now();
    }

    /// Default idle timeout when no session-local override is set.
    const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 300;

    /// Return the configured idle timeout as a [`Duration`].
    pub fn idle_limit(&self) -> Duration {
        let secs = if self.idle_timeout_secs > 0 {
            u64::from(self.idle_timeout_secs)
        } else {
            Self::DEFAULT_IDLE_TIMEOUT_SECS
        };
        Duration::from_secs(secs)
    }

    /// Return the remaining time before the idle timeout expires.
    ///
    /// Returns [`Duration::ZERO`] if the session has already timed out.
    pub fn remaining_idle_time(&self) -> Duration {
        self.idle_limit().saturating_sub(self.last_activity.elapsed())
    }

    /// Check if the session has exceeded its idle timeout.
    pub fn idle_timeout(&self) -> bool {
        self.remaining_idle_time().is_zero()
    }

    /// Set or clear sysop privilege on this session.
    pub fn set_sysop(&mut self, is_sysop: bool) {
        self.sysop = is_sysop;
    }

    /// Apply a listen mask update and return a formatted confirmation.
    pub fn apply_listen_mask(&mut self, mask: u16) -> String {
        self.listen_mask = mask;
        self.listen_status()
    }

    /// The listen mask as the LISTEN command shows it.
    pub fn listen_status(&self) -> String {
        let mask = self.listen_mask;
        if mask == 0 {
            "Listen mode OFF\n".to_string()
        } else {
            let ports: Vec<String> =
                (0..16).filter(|i| mask & (1 << i) != 0).map(|i| (i + 1).to_string()).collect();
            format!("Listen mode ON for port(s): {}\n", ports.join(", "))
        }
    }

    /// Apply a paclen update and return a formatted confirmation.
    pub fn apply_paclen(&mut self, val: u16) -> String {
        self.paclen = val;
        format!("Paclen: {val}\n")
    }

    /// Apply an idle timeout update and return a formatted confirmation.
    pub fn apply_idletime(&mut self, val: u16) -> String {
        self.idle_timeout_secs = val;
        if val == 0 {
            "Idle timeout: default (300s)\n".to_string()
        } else {
            format!("Idle timeout: {val} seconds\n")
        }
    }
}

#[cfg(test)]
#[allow(dead_code)]
/// A real TTY, driven by a test.
///
/// Not a double: `MockIo` was one, and it implemented the trait this
/// module no longer has.  A session under test runs the TTY every
/// other session runs, fed through the same channel a transport
/// feeds, so a test exercises the line discipline rather than a
/// second implementation of it.
pub(crate) mod mock_io {
    use std::sync::{Arc, Mutex};

    use bytes::Bytes;
    use tokio::sync::mpsc;

    use crate::apps::tty::{self, Config, LineEnding, Mode, NetworkHandle, Tty};

    /// What the TTY wrote, as a transport would have seen it.
    type Written = Arc<Mutex<Vec<Vec<u8>>>>;

    struct Loopback(Written);

    impl NetworkHandle for Loopback {
        async fn write(&mut self, data: &[u8]) {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).push(data.to_vec());
        }
        async fn flush(&mut self) {}
        fn set_raw(&mut self, _raw: bool) {}
    }

    /// A TTY and the ends of it a test holds.
    pub struct MockIo {
        tty: Option<Tty>,
        feed: Option<mpsc::Sender<Bytes>>,
        written: Written,
        writer: crate::apps::tty::TtyWriter,
    }

    impl MockIo {
        /// A TTY with nothing fed to it yet.
        pub fn new() -> Self {
            Self::shaped(Config { echo: None, line_ending: LineEnding::Lf, mode: Mode::Cooked })
        }

        /// A TTY set up as a given transport's is: a terminal echoes
        /// and ends lines CRLF, a radio circuit does neither.
        pub fn shaped(config: Config) -> Self {
            let echo = config.echo;
            let written: Written = Arc::new(Mutex::new(Vec::new()));
            let (reader, writer, feed) = tty::spawn(config, Loopback(Arc::clone(&written)));
            Self {
                tty: Some(Tty::new(reader, writer.clone(), echo)),
                feed: Some(feed),
                written,
                writer,
            }
        }

        /// A TTY fed exactly these bytes, then closed.
        pub fn with_bytes(chunks: Vec<&[u8]>) -> Self {
            let mut this = Self::new();
            for chunk in chunks {
                this.push_bytes(chunk);
            }
            this.hang_up();
            this
        }

        /// A TTY fed these lines, and closed after them: a read past
        /// the last one is a disconnect, as a caller hanging up is.
        pub fn with_input(lines: Vec<&str>) -> Self {
            let mut this = Self::new();
            for line in lines {
                this.push_input(line);
            }
            this.hang_up();
            this
        }

        /// A TTY nothing is ever fed and which is never closed, so a
        /// read on it waits forever.
        pub fn stalling() -> Self {
            Self::new()
        }

        /// Feed exactly these bytes, as a transport delivering them
        /// would.  What a raw read sees is what was sent.
        pub fn push_bytes(&self, bytes: &[u8]) {
            self.feed
                .as_ref()
                .expect("the feed is open")
                .try_send(Bytes::copy_from_slice(bytes))
                .expect("the feed has room");
        }

        /// Feed a typed line, terminator and all.
        pub fn push_input(&self, line: &str) {
            let mut bytes = line.as_bytes().to_vec();
            bytes.push(b'\r');
            self.feed
                .as_ref()
                .expect("the feed is open")
                .try_send(Bytes::from(bytes))
                .expect("the feed has room");
        }

        /// Take the channel a transport feeds, for a test that
        /// delivers input while the session is already reading.
        ///
        /// The harness keeps no sender of its own afterwards, so
        /// dropping this one is the caller hanging up.
        pub fn feed(&mut self) -> mpsc::Sender<Bytes> {
            self.feed.take().expect("the feed is taken once")
        }

        /// Close the input, so the next read disconnects.
        pub fn hang_up(&mut self) {
            self.feed = None;
        }

        /// The TTY the session runs on.
        pub fn tty(&mut self) -> &mut Tty {
            self.tty.as_mut().expect("the TTY is still here")
        }

        /// Give the TTY to a session, keeping the ends a test reads.
        pub fn take_tty(&mut self) -> Tty {
            self.tty.take().expect("the TTY is taken once")
        }

        /// What was written, once the TTY has written it.
        ///
        /// A real TTY writes on its own task, so a test that reads
        /// the wire without flushing races the last write.
        pub async fn take_output(&self) -> Vec<String> {
            let _ = self.writer.flush().await;
            self.written()
        }

        /// What was written, without waiting.
        pub fn written(&self) -> Vec<String> {
            let mut held = self.written.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *held)
                .into_iter()
                .map(|w| String::from_utf8_lossy(&w).into_owned())
                .collect()
        }

        /// What was written, as bytes.
        pub fn take_raw_output(&mut self) -> Vec<u8> {
            let mut held = self.written.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *held).concat()
        }

        /// A handle on the written bytes, for a test watching from
        /// outside the session.
        pub fn output_handle(&self) -> Written {
            Arc::clone(&self.written)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[test]
    fn a_caller_off_the_air_calls_on_as_themselves_with_the_ssid_flipped() {
        use crate::core::transport::Protocol;
        assert_eq!(
            calling_as(Some(Origin::Engine(Protocol::Ax25)), &id("W1AW-1"), &id("KZ2X"), None),
            id("W1AW-14")
        );
    }

    #[test]
    fn a_caller_who_logged_in_calls_on_as_themselves() {
        assert_eq!(calling_as(Some(Origin::Terminal), &id("W1AW"), &id("KZ2X"), None), id("W1AW"));
        assert_eq!(
            calling_as(Some(Origin::Terminal), &id("W1AW"), &id("KZ2X"), Some(&id("KZ2X-7"))),
            id("W1AW"),
            "the station's own calling address is not theirs to borrow"
        );
    }

    #[test]
    fn the_station_calling_as_itself_uses_the_callsign_it_is_configured_to_call_on() {
        assert_eq!(
            calling_as(Some(Origin::Terminal), &id("KZ2X"), &id("KZ2X"), Some(&id("KZ2X-7"))),
            id("KZ2X-7")
        );
        assert_eq!(calling_as(Some(Origin::Terminal), &id("KZ2X"), &id("KZ2X"), None), id("KZ2X"));
    }

    #[test]
    fn prompt_format() {
        let session = State::new(id("N7LEM"), Proven::sysop(), id("N7LEM"));
        assert_eq!(session.prompt(), "N7LEM > ");
    }

    #[test]
    fn idle_timeout_fresh() {
        let session = State::new(id("N7LEM"), Proven::sysop(), id("N7LEM"));
        assert!(!session.idle_timeout());
    }

    #[test]
    fn touch_resets_activity() {
        let mut session = State::new(id("N7LEM"), Proven::sysop(), id("N7LEM"));
        session.touch();
        assert!(!session.idle_timeout());
    }

    #[test]
    fn new_has_no_session_key() {
        let session = State::new(id("N7LEM"), Proven::nothing(), id("N7LEM"));
        assert!(session.session_key().is_none());
    }

    #[test]
    fn a_session_row_goes_when_the_session_is_dropped() {
        let sessions = Sessions::new();
        let view = sessions.view();
        let session = State::open(id("N7LEM"), Proven::nothing(), id("N7LEM"), &sessions);
        assert_eq!(view.len(), 1, "the session is registered while it lives");
        drop(session);
        assert_eq!(view.len(), 0, "and gone once it is dropped");
    }

    #[test]
    fn a_session_row_goes_when_its_task_panics() {
        let sessions = Sessions::new();
        let view = sessions.view();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _session = State::open(id("N7LEM"), Proven::nothing(), id("N7LEM"), &sessions);
            assert_eq!(view.len(), 1);
            panic!("the session task fell over");
        }));
        assert!(caught.is_err(), "the panic should have been caught");
        assert_eq!(view.len(), 0, "a panicked session leaves no row");
    }

    #[test]
    fn a_row_registered_elsewhere_is_owned_by_the_session_it_is_given_to() {
        let sessions = Sessions::new();
        let view = sessions.view();
        let key = sessions.inner().write().unwrap().insert(SessionRecord::new(
            id("N7LEM"),
            id("N7LEM"),
            Origin::Terminal,
        ));
        let session = State::from_key(id("N7LEM"), Proven::nothing(), id("N7LEM"), key, &sessions);
        assert_eq!(view.len(), 1);
        drop(session);
        assert_eq!(view.len(), 0, "the session it was given to removed it");
    }

    #[test]
    fn apply_listen_mask_sets_field() {
        let mut session = State::new(id("N7LEM"), Proven::nothing(), id("N7LEM"));
        assert_eq!(session.listen_mask, 0);
        let text = session.apply_listen_mask(0b0000_0000_0000_0101);
        assert_eq!(session.listen_mask, 5);
        assert!(text.contains("1"));
        assert!(text.contains("3"));
    }

    #[test]
    fn apply_listen_mask_off() {
        let mut session = State::new(id("N7LEM"), Proven::nothing(), id("N7LEM"));
        session.listen_mask = 0xFF;
        let text = session.apply_listen_mask(0);
        assert_eq!(session.listen_mask, 0);
        assert!(text.contains("OFF"));
    }

    #[test]
    fn apply_paclen_sets_field() {
        let mut session = State::new(id("N7LEM"), Proven::nothing(), id("N7LEM"));
        let text = session.apply_paclen(236);
        assert_eq!(session.paclen, 236);
        assert!(text.contains("236"));
    }

    #[test]
    fn apply_idletime_sets_field() {
        let mut session = State::new(id("N7LEM"), Proven::nothing(), id("N7LEM"));
        let text = session.apply_idletime(600);
        assert_eq!(session.idle_timeout_secs, 600);
        assert!(text.contains("600"));
    }

    #[test]
    fn apply_idletime_zero_shows_default() {
        let mut session = State::new(id("N7LEM"), Proven::nothing(), id("N7LEM"));
        session.idle_timeout_secs = 500;
        let text = session.apply_idletime(0);
        assert_eq!(session.idle_timeout_secs, 0);
        assert!(text.contains("default"));
    }

    #[test]
    fn defaults_are_zero() {
        let session = State::new(id("N7LEM"), Proven::nothing(), id("N7LEM"));
        assert_eq!(session.listen_mask, 0);
        assert_eq!(session.paclen, 0);
        assert_eq!(session.idle_timeout_secs, 0);
    }

    // ── Session tests ──────────────────────────────────────

    use super::mock_io::MockIo;
    use super::mode;
    use crate::apps::test_helpers::spawn_station;

    fn make_session_parts(io: &mut MockIo) -> Session {
        let (mut ts, _cancel) = spawn_station();
        ts.connector = std::sync::Arc::new(crate::core::transport::Unattached);
        let state = State::new(id("VK2DOT"), Proven::nothing(), id("N7LEM"));
        Session::new(io.take_tty(), state, ts.maker(), ts.app_modes(), mode::Next::Node)
    }

    /// The property the split exists for, which `TtyIo` could not
    /// have: a clone of the writer reaches the session while the
    /// session is blocked reading.  An offered call needs it
    /// (usrv-vpx.4).
    #[tokio::test]
    async fn a_writer_clone_reaches_a_session_that_is_blocked_reading() {
        let mut io = MockIo::new();
        let interrupt = io.tty().writer();
        let feed = io.feed();
        let written = io.output_handle();
        let mut tty = io.take_tty();

        let read = tty.read_line();
        tokio::pin!(read);

        // The read is pending: nothing has been typed.
        tokio::select! {
            _ = &mut read => panic!("nothing was typed, so the read cannot be done"),
            () = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
        }

        // The clone writes anyway, which is what an offer does.
        interrupt.write_str("*** W1AW wants to talk\n").await.unwrap();
        interrupt.flush().await.unwrap();

        // And the read is still waiting for its line, undisturbed.
        feed.send(bytes::Bytes::from_static(b"yes\r")).await.unwrap();
        let line = read.await.expect("the line the operator then typed");
        assert_eq!(&line[..], b"yes");

        let said = written.lock().unwrap().concat();
        assert_eq!(String::from_utf8_lossy(&said), "*** W1AW wants to talk\n");
    }

    /// The same, reached by session key rather than by holding the
    /// writer: what a caller has is a number from `USERS`.
    ///
    /// Proven on both transports, because their line endings and echo
    /// differ and the notice goes through the same conversion as any
    /// other write (usrv-vpx.4).
    #[tokio::test]
    async fn a_session_is_told_something_by_key_while_it_waits_in_a_read() {
        use crate::apps::tty::{Config, EchoPolicy, LineEnding, Mode};
        use crate::core::sessions::{Origin, SessionRecord, Sessions};
        use crate::core::transport::Protocol;

        for (what, config, expected) in [
            (
                "a terminal",
                Config {
                    echo: Some(EchoPolicy::Character),
                    line_ending: LineEnding::CrLf,
                    mode: Mode::Cooked,
                },
                "\r\n*** KZ2X: call from VK2DOT?\r\n",
            ),
            (
                "a radio circuit",
                Config { echo: None, line_ending: LineEnding::Cr, mode: Mode::Cooked },
                "\r*** KZ2X: call from VK2DOT?\r",
            ),
        ] {
            let mut io = MockIo::shaped(config);
            let feed = io.feed();
            let written = io.output_handle();

            // The session registers the write half, as a live one does.
            let sessions = Sessions::new();
            let id = station::Id::parse("W1AW").unwrap();
            let key = sessions.inner().write().unwrap().insert(SessionRecord::new(
                id.clone(),
                id,
                Origin::Engine(Protocol::Ax25),
            ));
            sessions.inner().write().unwrap().get_mut(key).unwrap().tell =
                Some(std::sync::Arc::new(io.tty().writer()));

            let mut tty = io.take_tty();
            let read = tty.read_line();
            tokio::pin!(read);
            tokio::select! {
                _ = &mut read => panic!("{what}: nothing was typed, so the read cannot be done"),
                () = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
            }

            // A caller with only the key says something anyway.
            assert_eq!(
                sessions.view().tell(key, "\n*** KZ2X: call from VK2DOT?\n").await,
                Some(true),
                "{what}: the session is there to be told"
            );

            feed.send(bytes::Bytes::from_static(b"yes\r")).await.unwrap();
            let line = read.await.expect("the line the operator then typed");
            assert_eq!(&line[..], b"yes", "{what}: the read was undisturbed");

            let said = String::from_utf8_lossy(&written.lock().unwrap().concat()).into_owned();
            assert!(said.contains(expected), "{what}: expected {expected:?} in {said:?}");
        }
    }

    /// There is nothing to tell a session that has no terminal of its
    /// own, or that has ended.
    #[tokio::test]
    async fn a_session_with_no_terminal_is_not_told_anything() {
        use crate::core::sessions::{Origin, SessionRecord, Sessions};
        use crate::core::transport::Protocol;

        let sessions = Sessions::new();
        let id = station::Id::parse("W1AW").unwrap();
        let key = sessions.inner().write().unwrap().insert(SessionRecord::new(
            id.clone(),
            id,
            Origin::Engine(Protocol::Ax25),
        ));

        // Registered, but nothing registered a way to reach it.
        assert_eq!(sessions.view().tell(key, "hello\n").await, None);
        assert!(sessions.view().tellable().is_empty(), "so it is not one to number");

        let mut io = MockIo::new();
        sessions.inner().write().unwrap().get_mut(key).unwrap().tell =
            Some(std::sync::Arc::new(io.tty().writer()));
        assert_eq!(sessions.view().tellable().len(), 1, "now it is");

        // And a session that has ended is no longer there to tell.
        sessions.inner().write().unwrap().remove(key);
        assert_eq!(sessions.view().tell(key, "hello\n").await, None);
    }

    #[tokio::test]
    async fn run_empty_line_shows_prompt() {
        let mut io = MockIo::with_input(vec![""]);
        let mut session = make_session_parts(&mut io);
        let _ = session.run().await;
        let output = io.take_output().await;
        assert!(output.iter().any(|s| s.contains("N7LEM > ")));
    }

    #[tokio::test]
    async fn run_parse_error_shows_error() {
        let mut io = MockIo::with_input(vec!["XYZNOTACMD"]);
        let mut session = make_session_parts(&mut io);
        let _ = session.run().await;
        let output = io.take_output().await;
        assert!(output.iter().any(|s| s.contains("N7LEM > ")));
    }

    #[tokio::test]
    async fn run_nodes_command() {
        let mut io = MockIo::with_input(vec!["NODES"]);
        let mut session = make_session_parts(&mut io);
        let _ = session.run().await;
        let output = io.take_output().await;
        assert!(output.contains(&"No nodes \u{2014} protocol engine not attached\n".to_owned()));
        assert!(output.iter().any(|s| s.contains("N7LEM > ")));
    }

    #[tokio::test]
    async fn run_ports_command() {
        let mut io = MockIo::with_input(vec!["PORTS"]);
        let mut session = make_session_parts(&mut io);
        let _ = session.run().await;
        let output = io.take_output().await;
        assert!(output.iter().any(|s| s.contains("protocol engine not attached")));
    }

    #[tokio::test]
    async fn run_disconnect_command() {
        let mut io = MockIo::with_input(vec!["BYE"]);
        let mut session = make_session_parts(&mut io);
        let result = session.run().await;
        let output = io.take_output().await;
        assert!(output.iter().any(|s| s.contains("73 de noded")));
        assert!(matches!(result, Err(Error::Disconnected)));
    }

    #[tokio::test]
    async fn run_listen_updates_session() {
        let mut io = MockIo::with_input(vec!["LISTEN 1 2"]);
        let mut session = make_session_parts(&mut io);
        let _ = session.run().await;
        assert_ne!(session.state.listen_mask, 0);
    }

    #[tokio::test]
    async fn run_paclen_updates_session() {
        let mut io = MockIo::with_input(vec!["PACLEN 236"]);
        let mut session = make_session_parts(&mut io);
        let _ = session.run().await;
        assert_eq!(session.state.paclen, 236);
    }

    #[tokio::test]
    async fn run_idletime_updates_session() {
        let mut io = MockIo::with_input(vec!["IDLETIME 600"]);
        let mut session = make_session_parts(&mut io);
        let _ = session.run().await;
        assert_eq!(session.state.idle_timeout_secs, 600);
    }

    #[tokio::test]
    async fn run_multiple_commands() {
        let mut io = MockIo::with_input(vec!["PORTS", "NODES", "BYE"]);
        let mut session = make_session_parts(&mut io);
        let result = session.run().await;
        let output = io.take_output().await;
        assert!(output.contains(&"No ports \u{2014} protocol engine not attached\n".to_owned()));
        assert!(output.contains(&"No nodes \u{2014} protocol engine not attached\n".to_owned()));
        assert!(output.iter().any(|s| s.contains("73 de noded")));
        assert!(matches!(result, Err(Error::Disconnected)));
    }

    // ── BBS mode tests ──────────────────────────────────────────────

    use crate::apps::test_helpers::spawn_station_with_config;
    use crate::mail::BbsConfig;

    fn make_bbs_config() -> BbsConfig {
        BbsConfig {
            operator: None,
            data_dir: std::path::PathBuf::from(":memory:"),
            otp_keyphrase: None,
            filter_config: Default::default(),
            session_timeout: std::time::Duration::from_secs(1800),
            sysop: Default::default(),
        }
    }

    fn make_bbs_session(io: &mut MockIo) -> Session {
        let config = crate::test_util::test_config_with_bbs();
        let (ts, _cancel) = spawn_station_with_config(config);
        let state = State::new(id("W1AW"), Proven::nothing(), id("N7LEM"));
        let stores = ts.store_handles();
        let services = crate::apps::ServiceHandles {
            forward: Some(crate::apps::bbs::controller::tests_support::forward_for(
                &stores.messages,
                &stores.profiles,
                &stores.wp,
            )),
            chat: None,
            convers: None,
            aprs: None,
            bbs_config: Some(make_bbs_config()),
        };
        let app_modes = Arc::new(crate::apps::app_modes(
            &ts.station_view(),
            &ts.engine_handles(),
            &stores,
            &services,
            &ts.auth,
        ));
        // A Maker with mail, so a partner's SID reaches the
        // forwarding protocol rather than a refusal.
        let maker = mode::Maker::with_mail(
            ts.station_view(),
            ts.engine_handles(),
            mode::MailHandles {
                messages: stores.messages.clone(),
                profiles: stores.profiles.clone(),
                forward: services.forward.clone().expect("just built one"),
                identity: ts.identity.clone(),
            },
        );
        Session::new(io.take_tty(), state, maker, app_modes, mode::Next::Node)
    }

    #[tokio::test]
    async fn bbs_welcome_includes_sid() {
        // Enter BBS, first line is a normal command (not a SID).
        let mut io = MockIo::with_input(vec!["BBS", "H", "B"]);
        let mut session = make_bbs_session(&mut io);
        let _ = session.run().await;
        let output = io.take_output().await;

        // The welcome should include our SID.
        assert!(
            output.iter().any(|s| s.contains("[noded-")),
            "BBS welcome should include SID, got: {output:?}"
        );
        // And the BBS welcome text.
        assert!(
            output.iter().any(|s| s.contains("Welcome to the BBS")),
            "BBS welcome text missing, got: {output:?}"
        );
    }

    #[tokio::test]
    async fn bbs_normal_command_after_welcome() {
        // Enter BBS, send a HELP command (not a SID).
        let mut io = MockIo::with_input(vec!["BBS", "H", "B"]);
        let mut session = make_bbs_session(&mut io);
        let _ = session.run().await;
        let output = io.take_output().await;

        // Should see help output from the BBS.
        assert!(
            output.iter().any(|s| s.contains("  S[END]") && s.contains("  R[EAD]")),
            "expected help output, got: {output:?}"
        );
    }

    #[tokio::test]
    async fn a_sid_at_the_bbs_enters_the_forwarding_protocol() {
        // A partner announces itself with a SID instead of a command,
        // and the BBS hands the session to the forwarding protocol.
        // The caller proposes first, after our SID and prompt; this
        // one has nothing and says FF, so we say FQ and the session
        // is over.
        let mut io = MockIo::with_input(vec![
            "BBS",
            "[FBB-7.00-FHB$]", // the partner's SID
            "FF\r",            // nothing to propose, as a raw wire line
        ]);
        let mut session = make_bbs_session(&mut io);
        let result = session.run().await;

        assert!(
            matches!(result, Err(Error::Disconnected)),
            "expected disconnect once the partner had nothing to propose, got: {result:?}"
        );
        let output = io.take_output().await;
        let sid_at = output.iter().position(|s| s.contains("[noded-")).expect("our SID goes out");
        assert_eq!(output[sid_at + 1], "W1AW BBS>\n", "the prompt follows the SID: {output:?}");
        assert_eq!(
            output[sid_at + 2..],
            ["FQ\r".to_owned()],
            "nothing until the partner's FF, then FQ: {output:?}"
        );
    }

    #[tokio::test]
    async fn maint_requires_sysop_auth() {
        // MAINT is a sysop-only command — unauthenticated users get
        // "Unknown command" (structural enforcement via SysopParser).
        let mut io = MockIo::with_input(vec!["MAINT"]);
        let mut session = make_session_parts(&mut io);
        let _ = session.run().await;
        let output = io.take_output().await;
        assert!(
            output.iter().any(|s| s.contains("Unknown command")),
            "expected unknown command for non-sysop session, got: {output:?}"
        );
    }

    // ── Gateway survival tests ──────────────────────────────────

    /// Session survives a gateway connect that the user aborts.
    ///
    /// The user types `C G8BPQ` → GatewayMode setup → user sends `/B`
    /// to abort → session returns to NodeMode → user types `BYE` →
    /// clean disconnect.  The session must NOT die during the gateway
    /// transition.
    #[tokio::test]
    async fn session_survives_gateway_abort() {
        let mut io = MockIo::with_input(vec!["C G8BPQ", "/B", "BYE"]);
        let mut session = make_session_parts(&mut io);
        let result = session.run().await;

        let output = io.take_output().await;
        // The session should survive the gateway abort and reach the
        // BYE command, proving the session loop continued.
        assert!(
            output.iter().any(|s| s.contains("73 de noded")),
            "session should survive gateway abort and process BYE: {output:?}",
        );
        assert!(matches!(result, Err(Error::Disconnected)));
    }

    /// Session survives a failed connect and issues multiple
    /// commands afterwards.
    ///
    /// Verifies the full lifecycle: Node → Gateway (refused by the
    /// unattached engine) → Node → commands → clean disconnect.
    /// The session must not die during or after the transition.
    #[tokio::test]
    async fn session_survives_gateway_abort_then_commands() {
        let mut io = MockIo::with_input(vec!["C G8BPQ", "PORTS", "BYE"]);
        let mut session = make_session_parts(&mut io);
        let result = session.run().await;

        let output = io.take_output().await;
        assert!(
            output.iter().any(|s| s.contains("No protocol engine attached")),
            "connect should be refused by the unattached engine: {output:?}",
        );
        assert!(
            output.iter().any(|s| s.contains("protocol engine not attached")),
            "session should process PORTS after the refused connect: {output:?}",
        );
        assert!(
            output.iter().any(|s| s.contains("73 de noded")),
            "session should process BYE after gateway abort: {output:?}",
        );
        assert!(matches!(result, Err(Error::Disconnected)));
    }
}
