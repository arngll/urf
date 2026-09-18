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
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::core::sessions::{Origin, SessionRecord, Sessions};
use crate::types::keys::SessionKey;
use crate::types::station;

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

// ── Io trait ──────────────────────────────────────────────────────

/// Abstract IO interface for interactive sessions.
///
/// Implementations wrap transport-specific primitives (TCP streams,
/// session event channels, etc.) behind a uniform interface that
/// supports both line-oriented text IO and raw binary IO.
///
/// By default the transport operates in **line mode**: `read_line`
/// accumulates input until a CR/LF terminator and returns a decoded
/// `String`.  When the session needs binary data, it calls
/// [`read_raw_bytes`](Io::read_raw_bytes); the transport switches
/// to **raw mode** internally, suppressing echo and line editing and
/// draining any bytes buffered by the line codec.  The transition is
/// transparent to the caller.
///
/// The `read_line` method must be cancel-safe — partially accumulated
/// input must be preserved when the future is dropped (e.g. from a
/// `tokio::select!` arm).
pub trait Io: Send {
    /// Read the next complete line of user input, as the bytes the
    /// transport delivered: a session decides for itself what text
    /// they are.
    ///
    /// Blocks until a full line (terminated by CR/LF) is available.
    /// Returns the line contents without the terminator.
    ///
    /// # Cancel Safety
    ///
    /// This method must be cancel-safe. If the future is dropped
    /// before completion, any partially buffered input must be
    /// preserved for the next call.
    fn read_line(&mut self) -> impl Future<Output = Result<bytes::Bytes, Error>> + Send;

    /// Send a text string to the user.
    ///
    /// The implementation handles any necessary line-ending conversion
    /// (e.g. LF → CRLF for telnet).
    fn send(&mut self, text: &str) -> impl Future<Output = Result<(), Error>> + Send;

    /// Send raw bytes to the user without line-ending conversion.
    fn send_raw(&mut self, bytes: &[u8]) -> impl Future<Output = Result<(), Error>> + Send;

    /// Read raw bytes from the transport without line processing.
    ///
    /// The first call internally switches the transport to raw mode:
    /// echo and line editing are suppressed, and any bytes buffered by
    /// the line codec are drained and returned before new data is read.
    /// Returns the number of bytes read, or 0 on disconnect.
    fn read_raw_bytes(
        &mut self,
        buf: &mut [u8],
    ) -> impl Future<Output = Result<usize, Error>> + Send;

    /// Switch between cooked and raw terminal discipline.
    ///
    /// Cooked mode (`raw = false`): the IO adapter handles echo, line
    /// editing, and control character processing.  `read_line` returns
    /// complete lines.
    ///
    /// Raw mode (`raw = true`): all processing is suppressed.
    /// `read_raw_bytes` returns bytes as received.
    ///
    /// Also switches the transport level where applicable (e.g.,
    /// telnet suppresses IAC negotiation in raw mode; SSH suppresses
    /// echo; radio is already raw and this is a no-op).  An
    /// implementation whose transport is asynchronous may defer that
    /// switch to the next read or write, so the mode a caller asks for
    /// is the mode the next of either happens in.
    fn set_raw(&mut self, raw: bool);

    /// Push unconsumed bytes back into the input stream.
    ///
    /// The next read (line or raw) drains these before reading new
    /// data from the transport.  Used by [`mode::Mode::suspend`] to
    /// preserve buffered data across mode transitions.
    fn unread(&mut self, bytes: &[u8]);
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
pub struct Session<T: Io> {
    /// Transport IO adapter.
    pub io: T,
    /// Per-connection session state.
    pub state: State,
    /// Factory for constructing machinery modes (gateway, spawn, …).
    maker: mode::Maker,
    /// Registry of application mode factories (Node, BBS, Chat).
    app_modes: Arc<mode::AppModes<T>>,
    /// Which mode to start in.
    initial: mode::Next,
}

impl<T: Io> Session<T> {
    /// Create a new session.
    ///
    /// `maker` constructs machinery modes; `app_modes` is the
    /// binary-assembled registry of application modes; `initial`
    /// selects the starting mode (typically
    /// [`Next::Node`](mode::Next::Node) for interactive sessions).
    pub fn new(
        io: T,
        state: State,
        maker: mode::Maker,
        app_modes: Arc<mode::AppModes<T>>,
        initial: mode::Next,
    ) -> Self {
        Self { io, state, maker, app_modes, initial }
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
                    &mut self.io,
                )
                .await;
            match mode.run(&mut self.io, &mut self.state).await {
                Some(n) => {
                    log::debug!("session loop: mode returned Some({n:?})");
                    mode.suspend(&mut self.io);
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
pub(crate) mod mock_io {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// A mock [`Io`] implementation for testing.
    ///
    /// Feed input lines via `push_input()`, then inspect output via
    /// `take_output()`. When the input queue is exhausted, `read_line`
    /// returns `Err(Error::Disconnected)`.
    pub struct MockIo {
        input: VecDeque<String>,
        output: Arc<Mutex<Vec<String>>>,
        raw_output: Vec<u8>,
        raw: bool,
        unread_buf: Vec<u8>,
        stalls: bool,
    }

    impl MockIo {
        /// Create a new mock with no pre-loaded input.
        pub fn new() -> Self {
            Self {
                input: VecDeque::new(),
                output: Arc::new(Mutex::new(Vec::new())),
                raw_output: Vec::new(),
                raw: false,
                unread_buf: Vec::new(),
                stalls: false,
            }
        }

        /// Create a mock pre-loaded with the given input lines.
        pub fn with_input(lines: Vec<&str>) -> Self {
            Self {
                input: lines.into_iter().map(String::from).collect(),
                output: Arc::new(Mutex::new(Vec::new())),
                raw_output: Vec::new(),
                raw: false,
                unread_buf: Vec::new(),
                stalls: false,
            }
        }

        pub fn stalling() -> Self {
            Self { stalls: true, ..Self::new() }
        }

        pub fn take_raw_output(&mut self) -> Vec<u8> {
            std::mem::take(&mut self.raw_output)
        }

        /// Add an input line to the queue.
        pub fn push_input(&mut self, line: &str) {
            self.input.push_back(line.to_string());
        }

        /// Take all accumulated output.
        pub fn take_output(&self) -> Vec<String> {
            self.output.lock().unwrap().drain(..).collect()
        }

        /// Get a handle to the output buffer for inspection from
        /// outside the session.
        pub fn output_handle(&self) -> Arc<Mutex<Vec<String>>> {
            Arc::clone(&self.output)
        }
    }

    impl Io for MockIo {
        fn read_line(&mut self) -> impl Future<Output = Result<bytes::Bytes, Error>> + Send {
            // Drain unread_buf as a line if present, otherwise pop input.
            let line = if !self.unread_buf.is_empty() {
                Some(bytes::Bytes::from(std::mem::take(&mut self.unread_buf)))
            } else {
                self.input.pop_front().map(bytes::Bytes::from)
            };
            let stalls = self.stalls;
            async move {
                match line {
                    Some(line) => Ok(line),
                    None if stalls => std::future::pending().await,
                    None => Err(Error::Disconnected),
                }
            }
        }

        fn send(&mut self, text: &str) -> impl Future<Output = Result<(), Error>> + Send {
            self.output.lock().unwrap().push(text.to_string());
            async { Ok(()) }
        }

        fn send_raw(&mut self, bytes: &[u8]) -> impl Future<Output = Result<(), Error>> + Send {
            let text = String::from_utf8_lossy(bytes).into_owned();
            self.output.lock().unwrap().push(text);
            self.raw_output.extend_from_slice(bytes);
            async { Ok(()) }
        }

        fn read_raw_bytes(
            &mut self,
            buf: &mut [u8],
        ) -> impl Future<Output = Result<usize, Error>> + Send {
            // Drain unread_buf first, otherwise pop from input.
            let n = if !self.unread_buf.is_empty() {
                let n = self.unread_buf.len().min(buf.len());
                buf[..n].copy_from_slice(&self.unread_buf[..n]);
                self.unread_buf.drain(..n);
                n
            } else {
                match self.input.pop_front() {
                    Some(s) => {
                        let bytes = s.as_bytes();
                        let n = bytes.len().min(buf.len());
                        buf[..n].copy_from_slice(&bytes[..n]);
                        n
                    }
                    None => 0,
                }
            };
            async move { Ok(n) }
        }

        fn set_raw(&mut self, raw: bool) {
            self.raw = raw;
        }

        fn unread(&mut self, bytes: &[u8]) {
            // Prepend: unread bytes should be consumed before new input.
            let mut combined = bytes.to_vec();
            combined.append(&mut self.unread_buf);
            self.unread_buf = combined;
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

    // ── Session<MockIo> tests ──────────────────────────────────────

    use super::mock_io::MockIo;
    use super::mode;
    use crate::apps::test_helpers::spawn_station;

    fn make_session_parts(io: MockIo) -> Session<MockIo> {
        let (mut ts, _cancel) = spawn_station();
        ts.connector = std::sync::Arc::new(crate::core::transport::Unattached);
        let state = State::new(id("VK2DOT"), Proven::nothing(), id("N7LEM"));
        Session::new(io, state, ts.maker(), ts.app_modes(), mode::Next::Node)
    }

    #[tokio::test]
    async fn run_empty_line_shows_prompt() {
        let io = MockIo::with_input(vec![""]);
        let mut session = make_session_parts(io);
        let _ = session.run().await;
        let output = session.io.take_output();
        assert!(output.iter().any(|s| s.contains("N7LEM > ")));
    }

    #[tokio::test]
    async fn run_parse_error_shows_error() {
        let io = MockIo::with_input(vec!["XYZNOTACMD"]);
        let mut session = make_session_parts(io);
        let _ = session.run().await;
        let output = session.io.take_output();
        assert!(output.iter().any(|s| s.contains("N7LEM > ")));
    }

    #[tokio::test]
    async fn run_nodes_command() {
        let io = MockIo::with_input(vec!["NODES"]);
        let mut session = make_session_parts(io);
        let _ = session.run().await;
        let output = session.io.take_output();
        assert!(output.contains(&"No nodes \u{2014} protocol engine not attached\n".to_owned()));
        assert!(output.iter().any(|s| s.contains("N7LEM > ")));
    }

    #[tokio::test]
    async fn run_ports_command() {
        let io = MockIo::with_input(vec!["PORTS"]);
        let mut session = make_session_parts(io);
        let _ = session.run().await;
        let output = session.io.take_output();
        assert!(output.iter().any(|s| s.contains("protocol engine not attached")));
    }

    #[tokio::test]
    async fn run_disconnect_command() {
        let io = MockIo::with_input(vec!["BYE"]);
        let mut session = make_session_parts(io);
        let result = session.run().await;
        let output = session.io.take_output();
        assert!(output.iter().any(|s| s.contains("73 de noded")));
        assert!(matches!(result, Err(Error::Disconnected)));
    }

    #[tokio::test]
    async fn run_listen_updates_session() {
        let io = MockIo::with_input(vec!["LISTEN 1 2"]);
        let mut session = make_session_parts(io);
        let _ = session.run().await;
        assert_ne!(session.state.listen_mask, 0);
    }

    #[tokio::test]
    async fn run_paclen_updates_session() {
        let io = MockIo::with_input(vec!["PACLEN 236"]);
        let mut session = make_session_parts(io);
        let _ = session.run().await;
        assert_eq!(session.state.paclen, 236);
    }

    #[tokio::test]
    async fn run_idletime_updates_session() {
        let io = MockIo::with_input(vec!["IDLETIME 600"]);
        let mut session = make_session_parts(io);
        let _ = session.run().await;
        assert_eq!(session.state.idle_timeout_secs, 600);
    }

    #[tokio::test]
    async fn run_multiple_commands() {
        let io = MockIo::with_input(vec!["PORTS", "NODES", "BYE"]);
        let mut session = make_session_parts(io);
        let result = session.run().await;
        let output = session.io.take_output();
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
            data_dir: std::path::PathBuf::from(":memory:"),
            otp_keyphrase: None,
            filter_config: Default::default(),
            session_timeout: std::time::Duration::from_secs(1800),
            sysop: Default::default(),
        }
    }

    fn make_bbs_session(io: MockIo) -> Session<MockIo> {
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
        Session::new(io, state, maker, app_modes, mode::Next::Node)
    }

    #[tokio::test]
    async fn bbs_welcome_includes_sid() {
        // Enter BBS, first line is a normal command (not a SID).
        let io = MockIo::with_input(vec!["BBS", "H", "B"]);
        let mut session = make_bbs_session(io);
        let _ = session.run().await;
        let output = session.io.take_output();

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
        let io = MockIo::with_input(vec!["BBS", "H", "B"]);
        let mut session = make_bbs_session(io);
        let _ = session.run().await;
        let output = session.io.take_output();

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
        let io = MockIo::with_input(vec![
            "BBS",
            "[FBB-7.00-FHB$]", // the partner's SID
            "FF\r",            // nothing to propose, as a raw wire line
        ]);
        let mut session = make_bbs_session(io);
        let result = session.run().await;

        assert!(
            matches!(result, Err(Error::Disconnected)),
            "expected disconnect once the partner had nothing to propose, got: {result:?}"
        );
        let output = session.io.take_output();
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
        let io = MockIo::with_input(vec!["MAINT"]);
        let mut session = make_session_parts(io);
        let _ = session.run().await;
        let output = session.io.take_output();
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
        let io = MockIo::with_input(vec!["C G8BPQ", "/B", "BYE"]);
        let mut session = make_session_parts(io);
        let result = session.run().await;

        let output = session.io.take_output();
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
        let io = MockIo::with_input(vec!["C G8BPQ", "PORTS", "BYE"]);
        let mut session = make_session_parts(io);
        let result = session.run().await;

        let output = session.io.take_output();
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
