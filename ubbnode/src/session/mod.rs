// SPDX-License-Identifier: ISC

//! An interactive session, independent of the transport that carries it.
//!
//! Design: [session-modes](/docs/ubbnode/design/session-modes.md)
//!
//! - [`State`] — the session's state (callsign, sysop, idle timeout and
//!   other settings).
//!
//! - [`Session`] — runs the session's modes over a [`Tty`].  It has a
//!   [`State`], a [`Maker`](mode::Maker) for ephemeral modes, and an
//!   [`AppModes`](mode::AppModes) registry for application modes.

mod doing;
mod link;
pub mod mode;
mod output;

use std::num::NonZeroU16;
use std::sync::Arc;

use bytes::Bytes;
use jiff::Timestamp;
use std::time::Duration;
use tokio::time::Instant;

pub(crate) use urf::circuit::Delivered;
use urf::circuit::{Idle, IdleLimit, Outbound};
use urf::monitor::wire::Observed;
use urf::port;
use urf::station;
use urf::transport::Protocol;
use userd_client::auth::{FailedLogins, Role, Roles};
use userd_client::sessions::{Lines, Seat, Sessions};

use urf_term::Tty;

pub(crate) use link::{Call, CallersCircuit};
pub(crate) use output::Stopped;

/// A session on a [`Tty`], with the loop that switches between modes.
///
/// Each mode (Node, BBS, Chat, Gateway and so on) has its own command loop,
/// parsing and state.
pub(crate) struct Session {
    /// The TTY the session runs on.
    pub tty: Tty,
    /// Per-connection session state.
    pub state: State,
    /// Builds the ephemeral modes (gateway, FBB, ABTP, DIDADIT).
    maker: mode::Maker,
    /// Registry of application mode factories (Node, BBS, Chat, CONVERS).
    app_modes: Arc<mode::AppModes>,
    /// Which mode to start in.
    initial: mode::Next,
}

impl Session {
    /// Create a new session.
    ///
    /// `initial` is the mode it starts in.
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
    /// (`None`).  On transition, the next mode is fetched from the cache
    /// (or created via the [`AppModes`](mode::AppModes) registry or
    /// [`Maker`](mode::Maker)).
    pub(crate) async fn run(&mut self) {
        let mut cache = mode::Cache::new();
        let mut next = self.initial.clone();
        let mut trail = Trail::default();
        loop {
            log::debug!("session loop: entering mode {next:?}");
            self.state.doing(next.doing(), next.lines());
            let mode = cache
                .get_or_create(&next, &self.maker, &self.app_modes, &self.state, &mut self.tty)
                .await;
            let Some(leave) = mode.run(&mut self.tty, &mut self.state).await else {
                log::debug!("session loop: mode returned None → disconnecting");
                return;
            };
            log::debug!("session loop: mode returned Some({leave:?})");
            next = match leave {
                mode::Leave::To(to) => {
                    trail.went(&next, &to);
                    to
                }
                mode::Leave::Back => {
                    let Some(back) = trail.back() else {
                        log::debug!("session loop: nowhere to go back to → disconnecting");
                        return;
                    };
                    back
                }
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
    Callsign(Roles),
}

impl Proven {
    pub(crate) fn roles(self) -> Roles {
        match self {
            Self::Nothing => Roles::default(),
            Self::Callsign(roles) => roles,
        }
    }

    pub(crate) fn sysop(self) -> bool {
        self.roles().contains(Role::Sysop)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Paclen(Arc<crate::sync::AtomicU16>);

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
/// What IDLETIME sets: the station's limit, or one for this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdleTime {
    Station,
    After(Duration),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PortSet(u16);

impl PortSet {
    /// The port's bit in the set, or `None` for a port above 16.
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

/// The state of one session.
pub(crate) struct State {
    /// The station that the session is with.
    pub id: station::Id,
    pub proven: Proven,
    pub failed_logins: FailedLogins,
    pub started_at: Timestamp,
    /// Time of last activity in either direction.
    pub last_activity: Instant,
    /// The address this session reached.
    node_id: station::Id,
    over_the_air: bool,
    sessions: Sessions,
    doing: Option<doing::Doing>,
    outbound: Option<Arc<dyn Outbound>>,
    call: Option<Call>,
    circuit: Option<CallersCircuit>,
    /// The ports that LISTEN monitors for this session.
    pub listen: PortSet,
    /// The packet length for this session, or the default if PACLEN has not
    /// set one.
    pub paclen: Paclen,
    pub idle_limit: IdleLimit,
    station_idle_limit: IdleLimit,
}

impl State {
    pub(crate) fn new(
        id: station::Id,
        proven: Proven,
        node_id: station::Id,
        sessions: Sessions,
        station_idle_limit: IdleLimit,
    ) -> Self {
        Self {
            id,
            proven,
            failed_logins: FailedLogins::default(),
            started_at: Timestamp::now(),
            last_activity: Instant::now(),
            node_id,
            over_the_air: false,
            sessions,
            doing: None,
            outbound: None,
            call: None,
            circuit: None,
            listen: PortSet::default(),
            paclen: Paclen::default(),
            idle_limit: station_idle_limit,
            station_idle_limit,
        }
    }

    pub(crate) fn called_over(self, protocol: Protocol) -> Self {
        Self { over_the_air: protocol.is_over_the_air(), ..self }
    }

    pub(crate) fn caller(&self) -> urf_mail::Caller {
        match self.proven {
            Proven::Callsign(_) => urf_mail::Caller::Proved,
            Proven::Nothing if self.over_the_air => urf_mail::Caller::OverTheAir,
            Proven::Nothing => urf_mail::Caller::Unproved,
        }
    }

    pub(crate) fn seated(self, seat: Option<Seat>) -> Self {
        Self { doing: seat.map(doing::Doing::reported_to), ..self }
    }

    pub(crate) fn carried_by(self, outbound: Option<Arc<dyn Outbound>>) -> Self {
        Self { outbound, ..self }
    }

    pub(crate) fn on_call(self, call: Option<Call>) -> Self {
        Self { call, ..self }
    }

    pub(crate) fn on_circuit(self, circuit: Option<CallersCircuit>) -> Self {
        Self { circuit, ..self }
    }

    pub(crate) fn callers_circuit(&self) -> Option<CallersCircuit> {
        self.circuit.as_ref().map(CallersCircuit::with_resets_seen)
    }

    pub(crate) fn is_carried_in(&self, seen: &Observed) -> bool {
        self.call.as_ref().is_some_and(|call| call.carries(seen))
    }

    pub(crate) fn sessions(&self) -> &Sessions {
        &self.sessions
    }

    pub(crate) fn doing(&self, doing: &'static str, lines: Lines) {
        if let Some(reported) = &self.doing {
            reported.now(doing, lines);
        }
    }

    /// Generate the command prompt string.
    pub(crate) fn prompt(&self) -> String {
        format!("{} > ", self.node_id)
    }

    /// The address this session reached.
    pub(crate) fn node_id(&self) -> &station::Id {
        &self.node_id
    }

    /// Record activity (resets idle timeout).
    pub(crate) fn touch(&mut self) {
        self.last_activity = Instant::now();
    }

    pub(crate) fn idle(&self) -> impl Future<Output = Idle> + use<> {
        self.idle_limit.passed(self.last_activity)
    }

    /// Check if the session has exceeded its idle timeout.
    #[cfg(test)]
    pub(crate) fn idle_timeout(&self) -> bool {
        match self.idle_limit {
            IdleLimit::After(limit) => Instant::now() >= self.last_activity + limit,
            IdleLimit::Never => false,
        }
    }

    /// Apply a listen mask update and return a formatted confirmation.
    pub(crate) fn apply_listen(&mut self, ports: PortSet) -> String {
        self.listen = ports;
        self.listen_status()
    }

    /// The ports being listened to, as the LISTEN command shows them.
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
    pub(crate) fn apply_idletime(&mut self, time: IdleTime) -> String {
        match time {
            IdleTime::Station => {
                self.idle_limit = self.station_idle_limit;
                match self.station_idle_limit {
                    IdleLimit::After(limit) => {
                        format!("Idle timeout: default ({}s)\n", limit.as_secs())
                    }
                    IdleLimit::Never => "Idle timeout: default (never)\n".to_owned(),
                }
            }
            IdleTime::After(limit) => {
                self.idle_limit = IdleLimit::After(limit);
                self.idletime_status()
            }
        }
    }

    pub(crate) fn idletime_status(&self) -> String {
        match self.idle_limit {
            IdleLimit::After(limit) => format!("Idle timeout: {} seconds\n", limit.as_secs()),
            IdleLimit::Never => "Idle timeout: never\n".to_owned(),
        }
    }
}

#[cfg(test)]
/// A real TTY driven by a test.
///
/// A session under test runs on the same TTY as any other session, and its
/// input arrives through the channel a transport would use, so a test
/// exercises the real line discipline.
pub(crate) mod mock_io {
    use bstr::BString;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bytes::Bytes;
    use tokio::sync::{mpsc, oneshot};

    use urf_term::Charset;
    use urf_term::Config;

    use urf_term::LineEnding;

    use urf_term::Mode;

    use urf_term::NetworkHandle;

    use urf_term::Tty;

    /// What the TTY wrote, as a transport would have seen it.
    pub(crate) type Written = Arc<Mutex<Vec<Vec<u8>>>>;

    struct Loopback {
        written: Written,
        write_takes: Duration,
    }

    impl NetworkHandle for Loopback {
        async fn write(&mut self, data: &[u8]) {
            if !self.write_takes.is_zero() {
                tokio::time::sleep(self.write_takes).await;
            }
            self.written
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(data.to_vec());
        }
        async fn flush(&mut self, done: oneshot::Sender<()>) {
            let _ = done.send(());
        }
        async fn set_mode(&mut self, _mode: urf_term::Mode) {}
    }

    /// A TTY, with the ends of it that a test uses.
    pub(crate) struct MockIo {
        tty: Option<Tty>,
        feed: Option<mpsc::Sender<Bytes>>,
        written: Written,
        writer: urf_term::TtyWriter,
    }

    impl MockIo {
        /// A TTY with nothing fed to it yet.
        pub(crate) fn new() -> Self {
            Self::shaped(Self::PLAIN)
        }

        const PLAIN: Config = Config {
            echo: None,
            line_ending: LineEnding::Lf,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        };

        pub(crate) fn taking_a_write_every(write_takes: Duration) -> Self {
            Self::over(Self::PLAIN, write_takes)
        }

        pub(crate) fn taking_nothing() -> Self {
            Self::taking_a_write_every(Duration::MAX)
        }

        pub(crate) async fn stopped_reading_after(sent: &[u8]) -> Self {
            let mut this = Self::taking_nothing();
            let tty = this.tty();
            tty.set_mode(Mode::Raw);
            let queued = Duration::from_millis(10);
            while tokio::time::timeout(queued, tty.send_raw(b"more")).await.is_ok() {}
            tty.unread(sent);
            this
        }

        /// A TTY with a given transport's settings.  A terminal echoes and
        /// ends lines with CRLF, and a radio circuit does neither.
        pub(crate) fn shaped(config: Config) -> Self {
            Self::over(config, Duration::ZERO)
        }

        fn over(config: Config, write_takes: Duration) -> Self {
            let written: Written = Arc::new(Mutex::new(Vec::new()));
            let network = Loopback { written: Arc::clone(&written), write_takes };
            let (reader, writer, feed) = urf_term::spawn(config, network);
            Self { tty: Some(Tty::new(reader, writer.clone())), feed: Some(feed), written, writer }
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

        /// A TTY fed these lines and then closed, so that a read past the
        /// last line sees a disconnect.
        pub(crate) fn with_input(lines: Vec<&str>) -> Self {
            let mut this = Self::new();
            for line in lines {
                this.push_input(line);
            }
            this.hang_up();
            this
        }

        /// A TTY that is never fed or closed, so that a read on it waits
        /// forever.
        pub(crate) fn stalling() -> Self {
            Self::new()
        }

        /// Feed exactly these bytes, as a transport would.
        pub(crate) fn push_bytes(&self, bytes: &[u8]) {
            self.feed
                .as_ref()
                .expect("the feed is open")
                .try_send(Bytes::copy_from_slice(bytes))
                .expect("the feed has room");
        }

        /// Feed a typed line, with the CR that ends it.
        pub(crate) fn push_input(&self, line: &str) {
            let mut bytes = line.as_bytes().to_vec();
            bytes.push(b'\r');
            self.feed
                .as_ref()
                .expect("the feed is open")
                .try_send(Bytes::from(bytes))
                .expect("the feed has room");
        }

        /// Take the channel a transport feeds, for a test that delivers
        /// input while the session is already reading.
        ///
        /// No other sender is kept, so dropping this one hangs up.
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

        /// Take the TTY, to give to a session.
        pub(crate) fn take_tty(&mut self) -> Tty {
            self.tty.take().expect("the TTY is taken once")
        }

        /// Take what was written, after flushing the TTY.
        ///
        /// The TTY writes from its own task, so reading the output without
        /// flushing would race with the last write.
        pub(crate) async fn take_output(&self) -> Vec<String> {
            let _ = self.writer.flush().await;
            self.written()
        }

        pub(crate) async fn take_octets(&self) -> BString {
            let _ = self.writer.flush().await;
            let mut held = self.written.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *held).concat().into()
        }

        /// Take what has been written so far, without flushing.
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

#[cfg(all(test, ubbnode_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
