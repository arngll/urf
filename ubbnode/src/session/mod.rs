// SPDX-License-Identifier: ISC

//! Transport-agnostic interactive command session.
//!
//! Design: [session-modes](/docs/design/session-modes.md)
//!
//! Provides two layers of abstraction:
//!
//! - [`State`] — per-connection state (callsign, sysop, idle timeout,
//!   session-local parameters).
//!
//! - [`Session`] — a unified command/mode state machine driving a
//!   [`Tty`]. Owns a [`State`], a [`Maker`](mode::Maker) for machinery
//!   modes, and an [`AppModes`](mode::AppModes) registry for
//!   application modes, implementing the full command → chat → BBS →
//!   connected mode lifecycle. Telnet and radio transports provide
//!   a [`Tty`] and delegate all mode logic to `Session::run()`.
//!
//! Sessions created with [`State::open`] register in the node's session
//! table (visible in `USERS` output) and are deregistered when dropped.

pub mod mode;

use std::num::NonZeroU16;
use std::sync::Arc;

use bytes::Bytes;
use std::time::Duration;
use tokio::time::Instant;

use urf::sessions::Origin;

use urf::sessions::SessionRecord;

use urf::sessions::Sessions;
use urf::types::keys::SessionKey;
use urf::types::port;
use urf::types::station;

use urf::tty::Tty;

pub(crate) fn calling_as(
    arrived: Option<Origin>,
    user: &station::Id,
    station: &station::Id,
    ax25_callsign: Option<&station::Id>,
) -> station::Id {
    use urf::transport::Protocol;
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

// ── Unified Session ────────────────────────────────────────────────

/// Transport-agnostic session lifecycle wrapper.
///
/// Around a [`Tty`], this struct implements the mode-switching loop.
/// It owns the TTY, per-session state, a [`Maker`](mode::Maker) for
/// machinery modes, and an [`AppModes`](mode::AppModes) registry for
/// application modes.  Individual modes (Node, BBS,
/// Chat, Gateway) own their own command loops, parsing, and state.
///
/// Transports provide a [`Tty`] and call [`Session::run`] to
/// enter the lifecycle loop.
pub(crate) struct Session {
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
    pub(crate) fn new(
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
    /// returns a transition ([`Some(Leave)`](mode::Leave)) or disconnect
    /// (`None`).  On transition, the current mode is suspended and the
    /// next mode is fetched from the cache (or created via the
    /// [`AppModes`](mode::AppModes) registry or [`Maker`](mode::Maker)).
    pub(crate) async fn run(&mut self) {
        let mut cache = mode::Cache::new();
        let mut next = self.initial.clone();
        let mut trail = Trail::default();
        loop {
            log::debug!("session loop: entering mode {next:?}");
            self.state.doing(urf::sessions::Doing::from(&next));
            let mode = cache
                .get_or_create(&next, &self.maker, &self.app_modes, &self.state, &mut self.tty)
                .await;
            let Some(leave) = mode.run(&mut self.tty, &mut self.state).await else {
                log::debug!("session loop: mode returned None → disconnecting");
                return;
            };
            log::debug!("session loop: mode returned Some({leave:?})");
            mode.suspend(&mut self.tty);
            next = match leave {
                mode::Leave::To(to) => {
                    trail.went(&next, &to);
                    to
                }
                mode::Leave::Back => match trail.back() {
                    Some(back) => back,
                    None => {
                        log::debug!("session loop: nowhere to go back to → disconnecting");
                        return;
                    }
                },
            };
        }
    }
}

#[derive(Debug, Default)]
struct Trail(Vec<mode::Next>);

impl Trail {
    fn went(&mut self, from: &mode::Next, to: &mode::Next) {
        let behind = to.kind().and_then(|kind| self.0.iter().position(|m| m.kind() == Some(kind)));
        match behind {
            Some(at) => self.0.truncate(at),
            None if from.kind().is_some() => self.0.push(from.clone()),
            None => {}
        }
    }

    fn back(&mut self) -> Option<mode::Next> {
        self.0.pop()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Proven {
    #[default]
    Nothing,
    ListeningOnly,
    Callsign,
    Sysop,
}

impl Proven {
    pub(crate) fn authenticated(self) -> bool {
        matches!(self, Self::Callsign | Self::Sysop)
    }

    pub(crate) fn sysop(self) -> bool {
        self == Self::Sysop
    }

    pub(crate) fn may_transmit(self) -> bool {
        self != Self::ListeningOnly
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Paclen(Arc<std::sync::atomic::AtomicU16>);

impl Paclen {
    pub(crate) fn get(&self) -> Option<NonZeroU16> {
        NonZeroU16::new(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub(crate) fn set(&self, length: NonZeroU16) {
        self.0.store(length.get(), std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn pieces<'a>(&self, data: &'a [u8]) -> impl Iterator<Item = Bytes> + 'a {
        let size = self.get().map_or_else(|| data.len().max(1), |length| usize::from(length.get()));
        data.chunks(size).map(Bytes::copy_from_slice)
    }
}

impl PartialEq for Paclen {
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}
/// What IDLETIME sets: the station's default, or a limit of the
/// session's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdleLimit {
    Default,
    After(Duration),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PortSet(u16);

impl PortSet {
    /// The bit a port has in the set; ports past 16 have none.
    fn bit(port: port::Num) -> Option<u16> {
        let n = port.get();
        (1..=16).contains(&n).then(|| 1 << (n - 1))
    }

    pub(crate) fn with(self, port: port::Num) -> Option<Self> {
        Self::bit(port).map(|bit| Self(self.0 | bit))
    }

    pub(crate) fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub(crate) fn contains(self, port: port::Num) -> bool {
        Self::bit(port).is_some_and(|bit| self.0 & bit != 0)
    }

    pub(crate) fn ports(self) -> impl Iterator<Item = port::Num> {
        (1..=16).filter_map(port::Num::new).filter(move |&port| self.contains(port))
    }
}

/// Per-connection session state tied to an authenticated user.
pub(crate) struct State {
    /// Authenticated station identity.
    pub id: station::Id,
    pub proven: Proven,
    /// Time of last command activity.
    pub last_activity: Instant,
    /// Cached node identity (for prompt formatting).
    node_id: station::Id,
    registered: Option<Registered>,
    /// Per-session listen mask (bitmask of ports to monitor).
    pub listen: PortSet,
    /// Per-session packet length override.
    pub paclen: Paclen,
    pub idle_timeout: Duration,
}

#[derive(Debug)]
struct Registered {
    key: SessionKey,
    sessions: Sessions,
    id: station::Id,
}

impl Drop for Registered {
    fn drop(&mut self) {
        self.sessions.remove(self.key);
        log::info!("Session closed: {}", self.id);
    }
}

impl State {
    /// Create a session without registering in the node's session table.
    ///
    /// Suitable for unit tests or contexts where node registration is
    /// unnecessary.
    #[cfg(test)]
    pub(crate) fn new(id: station::Id, proven: Proven, node_id: station::Id) -> Self {
        Self {
            id,
            proven,
            last_activity: Instant::now(),
            node_id,
            registered: None,
            listen: PortSet::default(),
            paclen: Paclen::default(),
            idle_timeout: Self::DEFAULT_IDLE_TIMEOUT,
        }
    }

    /// Wrap an existing session key without re-registering.
    ///
    /// Suitable for radio sessions where the L2 layer has already
    /// registered the session in the node's table.
    pub(crate) fn from_key(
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
            proven,
            last_activity: Instant::now(),
            node_id,
            listen: PortSet::default(),
            paclen: Paclen::default(),
            idle_timeout: Self::DEFAULT_IDLE_TIMEOUT,
        }
    }

    /// Create a session and register it in the session registry.
    ///
    /// The session appears in `USERS` output as `{id} (HTTP terminal)`.
    pub(crate) fn open(
        id: station::Id,
        proven: Proven,
        node_id: station::Id,
        sessions: &Sessions,
    ) -> Self {
        let record = SessionRecord::new(
            id.clone(),
            node_id.clone(),
            Origin::Terminal,
            std::time::Instant::now(),
        );
        let session_key = sessions.insert(record);
        log::info!("Session opened: {id}");
        Self::from_key(id, proven, node_id, session_key, sessions)
    }

    /// Return the session key, if this session is registered.
    pub(crate) fn session_key(&self) -> Option<SessionKey> {
        self.registered.as_ref().map(|r| r.key)
    }

    pub(crate) fn sessions(&self) -> Option<urf::sessions::SessionsView> {
        self.registered.as_ref().map(|r| r.sessions.view())
    }

    pub(crate) fn doing(&self, doing: urf::sessions::Doing) {
        if let Some(registered) = &self.registered {
            registered.sessions.doing(registered.key, doing);
        }
    }

    pub(crate) fn environment(&self) -> Vec<(&'static str, String)> {
        let roles: &str = if self.proven.sysop() { urf::identity::Role::Sysop.into() } else { "" };
        let mut env = vec![
            ("CALLSIGN", self.id.to_string()),
            ("NODE", self.node_id.to_string()),
            ("AUTHENTICATED", self.proven.authenticated().to_string()),
            ("ROLES", roles.to_owned()),
        ];
        if let Some(paclen) = self.paclen.get() {
            env.push(("PACLEN", paclen.to_string()));
        }
        if let Some(registered) = &self.registered
            && let Some(record) = registered.sessions.view().record(registered.key)
        {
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
                env.push(("PORT", port.to_string()));
            }
        }
        env
    }

    /// Generate the command prompt string.
    pub(crate) fn prompt(&self) -> String {
        format!("{} > ", self.node_id)
    }

    /// The station this session reached, which is what a call it
    /// places on the caller's behalf is placed from.
    pub(crate) fn node_id(&self) -> &station::Id {
        &self.node_id
    }

    /// Record activity (resets idle timeout).
    pub(crate) fn touch(&mut self) {
        self.last_activity = Instant::now();
    }

    /// Default idle timeout when no session-local override is set.
    const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

    /// When the idle timeout falls due, as a mode's select waits for it.
    pub(crate) fn idle_deadline(&self) -> Instant {
        self.last_activity + self.idle_timeout
    }

    /// Check if the session has exceeded its idle timeout.
    #[cfg(test)]
    pub(crate) fn idle_timeout(&self) -> bool {
        Instant::now() >= self.idle_deadline()
    }

    /// Apply a listen mask update and return a formatted confirmation.
    pub(crate) fn apply_listen(&mut self, ports: PortSet) -> String {
        self.listen = ports;
        self.listen_status()
    }

    /// The listen mask as the LISTEN command shows it.
    pub(crate) fn listen_status(&self) -> String {
        if self.listen.is_empty() {
            "Listen mode OFF\n".to_string()
        } else {
            let ports: Vec<String> = self.listen.ports().map(|port| port.to_string()).collect();
            format!("Listen mode ON for port(s): {}\n", ports.join(", "))
        }
    }

    /// Apply a paclen update and return a formatted confirmation.
    pub(crate) fn apply_paclen(&self, val: NonZeroU16) -> String {
        self.paclen.set(val);
        format!("Paclen: {val}\n")
    }

    /// Apply an idle timeout update and return a formatted confirmation.
    pub(crate) fn apply_idletime(&mut self, limit: IdleLimit) -> String {
        match limit {
            IdleLimit::Default => {
                self.idle_timeout = Self::DEFAULT_IDLE_TIMEOUT;
                format!("Idle timeout: default ({}s)\n", Self::DEFAULT_IDLE_TIMEOUT.as_secs())
            }
            IdleLimit::After(after) => {
                self.idle_timeout = after;
                format!("Idle timeout: {} seconds\n", after.as_secs())
            }
        }
    }
}

#[cfg(test)]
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

    use urf::tty;

    use urf::tty::Config;

    use urf::tty::LineEnding;

    use urf::tty::Mode;

    use urf::tty::NetworkHandle;

    use urf::tty::Tty;

    /// What the TTY wrote, as a transport would have seen it.
    type Written = Arc<Mutex<Vec<Vec<u8>>>>;

    struct Loopback(Written);

    impl NetworkHandle for Loopback {
        async fn write(&mut self, data: &[u8]) {
            self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(data.to_vec());
        }
        async fn flush(&mut self) {}
        async fn set_mode(&mut self, _mode: urf::tty::Mode) {}
    }

    /// A TTY and the ends of it a test holds.
    pub(crate) struct MockIo {
        tty: Option<Tty>,
        feed: Option<mpsc::Sender<Bytes>>,
        written: Written,
        writer: urf::tty::TtyWriter,
    }

    impl MockIo {
        /// A TTY with nothing fed to it yet.
        pub(crate) fn new() -> Self {
            Self::shaped(Config { echo: None, line_ending: LineEnding::Lf, mode: Mode::Cooked })
        }

        /// A TTY set up as a given transport's is: a terminal echoes
        /// and ends lines CRLF, a radio circuit does neither.
        pub(crate) fn shaped(config: Config) -> Self {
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
        pub(crate) fn with_bytes(chunks: Vec<&[u8]>) -> Self {
            let mut this = Self::new();
            for chunk in chunks {
                this.push_bytes(chunk);
            }
            this.hang_up();
            this
        }

        /// A TTY fed these lines, and closed after them: a read past
        /// the last one is a disconnect, as a caller hanging up is.
        pub(crate) fn with_input(lines: Vec<&str>) -> Self {
            let mut this = Self::new();
            for line in lines {
                this.push_input(line);
            }
            this.hang_up();
            this
        }

        /// A TTY nothing is ever fed and which is never closed, so a
        /// read on it waits forever.
        pub(crate) fn stalling() -> Self {
            Self::new()
        }

        /// Feed exactly these bytes, as a transport delivering them
        /// would.  What a raw read sees is what was sent.
        pub(crate) fn push_bytes(&self, bytes: &[u8]) {
            self.feed
                .as_ref()
                .expect("the feed is open")
                .try_send(Bytes::copy_from_slice(bytes))
                .expect("the feed has room");
        }

        /// Feed a typed line, terminator and all.
        pub(crate) fn push_input(&self, line: &str) {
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
        pub(crate) fn feed(&mut self) -> mpsc::Sender<Bytes> {
            self.feed.take().expect("the feed is taken once")
        }

        /// Close the input, so the next read disconnects.
        pub(crate) fn hang_up(&mut self) {
            self.feed = None;
        }

        /// The TTY the session runs on.
        pub(crate) fn tty(&mut self) -> &mut Tty {
            self.tty.as_mut().expect("the TTY is still here")
        }

        /// Give the TTY to a session, keeping the ends a test reads.
        pub(crate) fn take_tty(&mut self) -> Tty {
            self.tty.take().expect("the TTY is taken once")
        }

        /// What was written, once the TTY has written it.
        ///
        /// A real TTY writes on its own task, so a test that reads
        /// the wire without flushing races the last write.
        pub(crate) async fn take_output(&self) -> Vec<String> {
            let _ = self.writer.flush().await;
            self.written()
        }

        /// What was written, without waiting.
        pub(crate) fn written(&self) -> Vec<String> {
            let mut held = self.written.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *held)
                .into_iter()
                .map(|w| String::from_utf8_lossy(&w).into_owned())
                .collect()
        }

        /// A handle on the written bytes, for a test watching from
        /// outside the session.
        pub(crate) fn output_handle(&self) -> Written {
            Arc::clone(&self.written)
        }
    }
}

#[cfg(test)]
mod tests;
