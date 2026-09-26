// SPDX-License-Identifier: MIT

//! Session operating modes.
//!
//! Design: [session-modes](/docs/design/session-modes.md)
//!
//! A session runs one [`Mode`] at a time.  Each mode owns its command
//! loop, parser, controller, and persistent state.  Modes return
//! [`Option<Next>`] to request a transition; `None` ends the session.
//!
//! Resumable modes (Node, BBS, Chat) are cached by [`Cache`] across
//! transitions — re-entering a mode resumes the existing object with
//! all state intact.  Ephemeral modes (Gateway, FBB, Spawn) are
//! created fresh each time.
//!
//! Resumable modes are application-owned: the binary assembles an
//! [`AppModes`] registry of factories and hands it to each session.
//! The machinery constructs ephemeral modes itself via [`Maker`].
//!
//! Mode transitions are infallible: if no factory is registered for a
//! kind, or the factory returns `None` (e.g., a chat login rejected
//! by the engine), [`Cache::get_or_create`] produces an [`ErrorStub`]
//! that emits an error message and returns a context-appropriate
//! fallback.

mod abtp;
pub(crate) mod chat;
pub(crate) mod convers;
pub(crate) mod didadit;
mod fbb_relay;
pub(crate) mod gateway;
pub(crate) mod line;
mod spawn;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use std::sync::Arc;

use crate::core::monitor::{MonitorFrame, MonitorLog};
use crate::core::sessions::{Placed, Sessions};
use crate::core::transport::{Address, Connector, Endpoint, EngineError};
use crate::mail::fbb::sid::SidFlags;
use crate::types::config;
use crate::types::keys::SessionKey;
use crate::types::station;
use jiff::Timestamp;
use tokio::sync::broadcast;

use super::State;
use crate::apps::forward::session::Link;
use crate::apps::tty::{self, Tty};
use crate::protocol::transport::{self, Close, Received};
use async_trait::async_trait;
use bytes::Bytes;

/// A session's [`Tty`] seen as a [`Link`].
///
/// Reads raw; the state machine frames lines itself.  A forwarding
/// partner is not a terminal: its bytes must not be echoed, and a
/// 0x15 or 0x17 inside a binary block is data, not a line kill, so
/// none of the TTY's cooked discipline may touch them (usrv-uug).
/// `read_raw_bytes` puts the TTY in raw mode on its first call and
/// hands over whatever the line codec still held.
pub(super) struct Bridge<'a> {
    tty: &'a mut Tty,
}

impl<'a> Bridge<'a> {
    pub(super) fn new(tty: &'a mut Tty) -> Self {
        Self { tty }
    }
}

impl Link for Bridge<'_> {
    async fn recv(&mut self) -> Result<Received, transport::Error> {
        let mut chunk = [0u8; 4096];
        match self.tty.read_raw_bytes(&mut chunk).await {
            Ok(0) | Err(tty::Error::Disconnected) => Ok(Received::Closed(Close::normal())),
            Ok(n) => Ok(Received::Data(Bytes::copy_from_slice(&chunk[..n]))),
            Err(e) => {
                log::warn!("reading the session: {e}");
                Err(transport::Error::Disconnected)
            }
        }
    }

    async fn send(&mut self, data: Bytes) -> Result<(), transport::Error> {
        self.tty.send_raw(&data).await.map_err(|_| transport::Error::Disconnected)
    }

    async fn close(&mut self) {}
}

// ── Next ─────────────────────────────────────────────────────────

/// Which mode to transition to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Next {
    /// Interactive node command mode.
    Node,
    /// Bulletin board system.
    Bbs,
    /// Chat (converse) mode.
    Chat,
    /// The CONVERS conference.
    Convers,
    ConversAddress,
    /// An outbound call, over whichever protocol the endpoint names.
    Call(Endpoint),
    /// FBB B2F mail relay protocol.
    FbbRelay {
        ours: SidFlags,
        theirs: SidFlags,
    },
    /// Spawn an external command as a child process with piped stdio.
    Spawn(Arc<config::services::SpawnServiceConfig>),
    /// Authenticated Block Transfer Protocol session.
    Abtp,
    Didadit(didadit::Transfer),
}

impl From<&Next> for crate::core::sessions::Doing {
    fn from(next: &Next) -> Self {
        match next {
            Next::Node => Self::Node,
            Next::Bbs => Self::Bbs,
            Next::Chat => Self::Chat,
            Next::Convers | Next::ConversAddress => Self::Convers,
            Next::Abtp => Self::Abtp,
            Next::Didadit(_) => Self::Didadit,
            Next::FbbRelay { .. } => Self::Relay,
            Next::Call(_) => Self::Calling,
            Next::Spawn(command) => Self::Spawn(command.name.clone()),
        }
    }
}

// ── Kind ─────────────────────────────────────────────────────

/// Cache key for resumable modes.
///
/// Derived from [`Next`] by discarding parameters.  Only resumable
/// modes have a `Kind`; ephemeral modes
/// (Gateway, FBB) are never cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
pub(crate) enum Kind {
    /// Node command mode.
    Node,
    /// BBS mode.
    #[strum(serialize = "BBS")]
    Bbs,
    /// Chat mode.
    Chat,
    /// The CONVERS conference.
    #[strum(serialize = "CONVERS")]
    Convers,
    #[strum(serialize = "CONVERS")]
    ConversAddress,
}

impl Next {
    /// Return the cache key if this mode is resumable, or `None`
    /// for ephemeral modes.
    pub(crate) fn kind(&self) -> Option<Kind> {
        match self {
            Self::Node => Some(Kind::Node),
            Self::Bbs => Some(Kind::Bbs),
            Self::Chat => Some(Kind::Chat),
            Self::Convers => Some(Kind::Convers),
            Self::ConversAddress => Some(Kind::ConversAddress),
            Self::Call(_)
            | Self::FbbRelay { .. }
            | Self::Spawn(_)
            | Self::Abtp
            | Self::Didadit(_) => None,
        }
    }
}

// ── Mode trait ───────────────────────────────────────────────────

/// A session operating mode.
///
/// Each mode owns its command loop, parsing, dispatch, and any
/// persistent state.  Resumable modes are cached by the session
/// and resumed on re-entry.
///
/// Modes are dyn-dispatched via `Box<dyn Mode>`; async_trait boxes
/// the future `run` returns, the cost of dyn compatibility, while
/// `suspend` is synchronous and free.
#[async_trait]
pub(crate) trait Mode: Send {
    /// Run this mode until it decides to transition.
    ///
    /// Returns `Some(next)` to switch modes, or `None` to disconnect.
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next>;

    /// Called by the session after `run` returns `Some`.
    ///
    /// Push unconsumed bytes back via `tty.unread()`, release
    /// resources, etc.
    ///
    /// No default — every mode must implement this explicitly,
    /// even if the body is empty.  This prevents a new mode from
    /// silently inheriting a no-op when it should have handled
    /// cleanup.
    fn suspend(&mut self, tty: &mut Tty);
}

// ── ErrorStub ────────────────────────────────────────────────────

/// A trivial mode that emits an error message and returns a fallback.
///
/// Produced by [`Cache::get_or_create`] when no [`AppModes`] factory
/// is registered for a kind, or the factory declines, or a machinery
/// mode fails to construct (e.g., a refused connect).
pub(crate) struct ErrorStub {
    /// The error message to send to the user.
    message: String,
    /// The mode to transition to after emitting the message, or
    /// `None` to disconnect.
    fallback: Option<Next>,
}

impl ErrorStub {
    /// Create an error stub that will emit `message` and return
    /// `fallback`.
    pub(crate) fn new(message: String, fallback: Option<Next>) -> Self {
        Self { message, fallback }
    }
}

#[async_trait]
impl Mode for ErrorStub {
    async fn run(&mut self, tty: &mut Tty, _state: &mut State) -> Option<Next> {
        let _ = tty.send(&self.message).await;
        self.fallback.clone()
    }

    fn suspend(&mut self, _tty: &mut Tty) {}
}

// ── Application mode registry ────────────────────────────────────

/// The boxed future returned by an [`AppModeFactory`].
pub(crate) type AppModeFuture = Pin<Box<dyn Future<Output = Result<Box<dyn Mode>, String>> + Send>>;

/// A factory for an application-owned resumable mode.
///
/// Receives the per-connection [`State`] and returns the constructed
/// mode, or `Err` when the application declines (e.g. a chat login
/// rejected by the engine).  Construction may be async (channel
/// setup, engine login).
pub(crate) type AppModeFactory = Box<dyn Fn(&State) -> AppModeFuture + Send + Sync>;

/// Registry of application mode factories, keyed by [`Kind`].
///
/// Design: [session-daemon](/docs/design/session-daemon.md)
///
/// The binary assembles the registry at startup and hands it to each
/// [`Session`](super::Session); the machinery consults it for
/// resumable modes without knowing which applications exist.
/// Registration is the proof of availability: a kind with no factory
/// yields an [`ErrorStub`] at transition time, exactly like a factory
/// that returns `Err`.
#[derive(Default)]
pub struct AppModes {
    factories: HashMap<Kind, AppModeFactory>,
}

impl AppModes {
    /// Create an empty registry.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Register the factory for `kind`, replacing any previous one.
    pub(crate) fn register(&mut self, kind: Kind, factory: AppModeFactory) {
        self.factories.insert(kind, factory);
    }

    /// Construct the mode for `kind`.
    ///
    /// Returns `Err` when no factory is registered or the factory
    /// declines; both surface as an [`ErrorStub`] in the session.
    pub(crate) async fn create(&self, kind: Kind, state: &State) -> Result<Box<dyn Mode>, String> {
        let Some(factory) = self.factories.get(&kind) else {
            return Err(format!("{kind} is not available.\n"));
        };
        factory(state).await
    }
}

// ── Maker sub-structs ────────────────────────────────────────
//
// Design: [maker-decomposition](/docs/design/maker-decomposition.md)

/// Read-only view of station identity and infrastructure.
///
/// Shared by [`Maker`] and [`HttpState`](crate::apps::http::HttpState).
/// Constructed at startup; all fields are cheap to clone
/// (`Arc`-wrapped or small).
#[derive(Clone)]
pub struct StationView {
    pub my_id: station::Id,
    pub my_alias: Option<crate::types::netrom::Alias>,
    pub config: Arc<station::Config>,
    pub monitor_log: MonitorLog,
    pub started_at: Timestamp,
}

impl StationView {
    /// The callsign the BBS answers to, for page headings.
    ///
    /// A BBS with no callsign of its own is reached through the node, so
    /// the node's callsign names it.
    pub(crate) fn bbs_id(&self) -> &station::Id {
        use crate::types::config::services::Address;
        self.config
            .services
            .as_ref()
            .and_then(|s| s.bbs.as_ref())
            .and_then(|mail| {
                mail.address.iter().find_map(|a| match a {
                    Address::Ax25 { id, .. } => Some(id),
                    _ => None,
                })
            })
            .unwrap_or(&self.my_id)
    }
}

/// Handles to the protocol engine and shared session state.
#[derive(Clone)]
pub struct EngineHandles {
    /// Control-plane seam to the protocol engine.
    pub connector: Arc<dyn Connector>,
    /// Session registry (writer; derive views with
    /// [`Sessions::view`]).
    pub sessions: Sessions,
    /// Monitor frame broadcast.
    pub monitor_tx: broadcast::Sender<MonitorFrame>,
    pub capture: crate::core::monitor::Capture,
}

// ── Maker ────────────────────────────────────────────────────

/// Constructs machinery session modes from station sub-handles.
///
/// Design: [maker-decomposition](/docs/design/maker-decomposition.md)
///
/// Holds the daemon-side sub-structs only: station identity and the
/// protocol-engine handles.  Application modes are
/// constructed through [`AppModes`], never the `Maker`.  Factory
/// methods construct mode controllers and spawn bridge tasks as
/// needed.  `Clone` is cheap (all fields are `Arc`-wrapped or
/// small).  Contains no mutable state; purely a factory.
/// Modes never hold or see the `Maker`.
#[derive(Clone)]
pub struct Maker {
    station: StationView,
    engine: EngineHandles,
    /// The store and the forward task, where mail is configured.
    ///
    /// What an FBB relay needs: somewhere to put what arrives, and the
    /// task that routes it onward.  Absent where mail is not
    /// configured, and then there is no relay to make.
    mail: Option<MailHandles>,
}

#[derive(Clone)]
pub struct Machinery {
    pub clock: crate::types::time::Clock,
    pub maker: Maker,
    pub app_modes: Arc<AppModes>,
    pub sessions: crate::core::sessions::Sessions,
    pub node_id: station::Id,
}

/// What a mail session needs of the station.
#[derive(Clone)]
pub struct MailHandles {
    pub clock: crate::types::time::Clock,
    pub messages: crate::store::message::Handle,
    pub profiles: crate::store::profile::Handle,
    pub forward: crate::core::services::forward::ForwardHandle,
    pub identity: crate::identity::Local,
}

const INTERRUPT: u8 = 0x03;

async fn wait_for_interrupt(tty: &mut Tty, typed: &mut Vec<u8>) {
    let mut buf = [0u8; 64];
    loop {
        match tty.read_raw_bytes(&mut buf).await {
            Ok(0) | Err(_) => std::future::pending::<()>().await,
            Ok(n) => match buf[..n].iter().position(|b| *b == INTERRUPT) {
                Some(at) => {
                    typed.extend_from_slice(&buf[at + 1..n]);
                    return;
                }
                None => typed.extend_from_slice(&buf[..n]),
            },
        }
    }
}

impl Maker {
    /// The station this makes modes for.
    pub(crate) fn station(&self) -> &StationView {
        &self.station
    }

    /// Create a `Maker` from daemon-side sub-structs.
    #[cfg(test)]
    pub(crate) fn new(station: StationView, engine: EngineHandles) -> Self {
        Self { station, engine, mail: None }
    }

    /// The same, for a station that handles mail.
    pub fn with_mail(station: StationView, engine: EngineHandles, mail: MailHandles) -> Self {
        Self { station, engine, mail: Some(mail) }
    }

    /// Construct a Gateway mode for an outbound connect.
    ///
    /// Asks the protocol engine to place the call, records it on the
    /// caller's session, and spawns a bridge task between the adapter and
    /// the mode's event/command channels.  Returns an [`ErrorStub`]
    /// if the call fails.
    pub(crate) async fn gateway(
        &self,
        endpoint: Endpoint,
        state: &State,
        tty: &mut Tty,
    ) -> Box<dyn Mode> {
        self.place_call(endpoint, state.session_key(), tty).await
    }

    async fn place_call(
        &self,
        endpoint: Endpoint,
        caller: Option<SessionKey>,
        tty: &mut Tty,
    ) -> Box<dyn Mode> {
        use self::gateway::{GatewayMode, PlacedCall};

        let called = match &endpoint {
            Endpoint::Ax25 { dst, .. } | Endpoint::Netrom { dst, .. } => {
                Address::Station(dst.clone())
            }
            Endpoint::Rose { dst, .. } => Address::X121(dst.clone()),
        };
        let connecting = self.engine.connector.connect(endpoint);
        let mut typed = Vec::new();
        tty.set_mode(crate::apps::tty::Mode::Raw);
        let answered = tokio::select! {
            biased;
            answer = connecting => Some(answer),
            () = wait_for_interrupt(tty, &mut typed) => None,
        };
        tty.set_mode(crate::apps::tty::Mode::Cooked);
        tty.unread(&typed);
        let Some(answered) = answered else {
            return Box::new(ErrorStub::new("Connect canceled\n".into(), Some(Next::Node)));
        };
        let established = match answered {
            Ok(established) => established,
            Err(EngineError::NoBackend) => {
                return Box::new(ErrorStub::new(
                    "No protocol engine attached\n".into(),
                    Some(Next::Node),
                ));
            }
            Err(EngineError::Failed(reason)) => {
                return Box::new(ErrorStub::new(
                    format!("Connect failed: {reason}\n"),
                    Some(Next::Node),
                ));
            }
        };

        // Record the call on the caller's session so USERS and display pages see it.
        let id = established.id;
        let placed =
            Placed { protocol: established.protocol, called, port: established.port, circuit: id };
        let recorded = caller.filter(|key| self.engine.sessions.placed(*key, placed));
        let placed = recorded.map(|key| PlacedCall::new(self.engine.sessions.clone(), key, id));
        Box::new(GatewayMode::new(established.circuit, placed))
    }

    /// Construct an FBB relay mode for a station offering us mail.
    ///
    /// Reached when the BBS sees a SID in the first line a caller
    /// sends, which is how a forwarding partner announces itself.  The
    /// welcome has already sent ours and the BBS has read theirs, so
    /// the exchange is over and what remains is the proposal loop
    /// (usrv-227).
    pub(crate) fn fbb_relay(&self, ours: SidFlags, theirs: SidFlags) -> Box<dyn Mode> {
        match &self.mail {
            Some(mail) => Box::new(fbb_relay::FbbRelayMode::new(mail.clone(), ours, theirs)),
            None => {
                Box::new(ErrorStub::new("Mail is not configured here.\n".into(), Some(Next::Node)))
            }
        }
    }

    /// Construct a Spawn mode for an external command.
    pub(crate) fn spawn(
        &self,
        service: &Arc<config::services::SpawnServiceConfig>,
    ) -> Box<dyn Mode> {
        Box::new(spawn::SpawnMode::new(service.clone()))
    }

    pub(crate) fn didadit(&self, transfer: didadit::Transfer, state: &State) -> Box<dyn Mode> {
        let Some(mail) = &self.mail else {
            log::warn!("DIDADIT from {}: mail is not configured here", state.id);
            return Box::new(ErrorStub::new(String::new(), None));
        };
        Box::new(didadit::DidaditMode::new(mail.clone(), transfer))
    }

    pub(crate) async fn abtp(&self, state: &State) -> Box<dyn Mode> {
        let Some(mail) = &self.mail else {
            log::warn!("ABTP from {}: mail is not configured here", state.id);
            return Box::new(ErrorStub::new(String::new(), None));
        };
        match mail.forward.is_partner(&state.id).await {
            Ok(true) => Box::new(abtp::AbtpMode::new(mail.clone())),
            Ok(false) => {
                log::warn!("ABTP from {}: no partner block names it", state.id);
                Box::new(ErrorStub::new(String::new(), None))
            }
            Err(e) => {
                log::warn!("ABTP from {}: {e}", state.id);
                Box::new(ErrorStub::new(String::new(), None))
            }
        }
    }
}

// ── Cache ────────────────────────────────────────────────────

/// Cache of resumable mode objects.
///
/// Resumable modes are created on first entry and
/// cached — re-entering a mode resumes the existing object with all
/// state intact.  Ephemeral modes (Gateway, FBB) are created fresh
/// each time, stored in a separate slot, and overwritten on the next
/// ephemeral creation.
#[derive(Default)]
pub(crate) struct Cache {
    /// Cached resumable modes, keyed by [`Kind`].
    cached: HashMap<Kind, Box<dyn Mode>>,
    /// Slot for the current ephemeral mode.  Overwritten on each
    /// ephemeral mode creation.
    ephemeral: Option<Box<dyn Mode>>,
}

impl Cache {
    /// Create an empty mode cache.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Get an existing cached mode or create a new one.
    ///
    /// For resumable modes (those with a [`Kind`]), looks up the
    /// cache first.  On cache miss, asks the [`AppModes`] registry.
    ///
    /// For ephemeral modes (Gateway, FBB), always creates fresh via
    /// the [`Maker`].
    ///
    /// Mode transitions are **infallible**: if no factory is
    /// registered or the factory returns `Err`, returns an
    /// [`ErrorStub`] that emits an error message and transitions to
    /// `fallback`.
    ///
    /// Async because some factories (chat, gateway) perform async
    /// setup (channel creation, L4 connect).
    pub(crate) async fn get_or_create(
        &mut self,
        next: &Next,
        maker: &Maker,
        app_modes: &AppModes,
        state: &State,
        fallback: Option<Next>,
        tty: &mut Tty,
    ) -> &mut dyn Mode {
        // Ephemeral modes are always created fresh, stored in the
        // ephemeral slot (overwriting any previous ephemeral).
        let kind = match next {
            Next::Node => Kind::Node,
            Next::Bbs => Kind::Bbs,
            Next::Chat => Kind::Chat,
            Next::Convers => Kind::Convers,
            Next::ConversAddress => Kind::ConversAddress,
            Next::Call(endpoint) => {
                return self.ephemeral(maker.gateway(endpoint.clone(), state, tty).await);
            }
            Next::FbbRelay { ours, theirs } => {
                return self.ephemeral(maker.fbb_relay(*ours, *theirs));
            }
            Next::Spawn(cmd) => return self.ephemeral(maker.spawn(cmd)),
            Next::Abtp => return self.ephemeral(maker.abtp(state).await),
            Next::Didadit(transfer) => {
                return self.ephemeral(maker.didadit(transfer.clone(), state));
            }
        };
        // Resumable mode: check cache, create on miss.
        // Can't use or_insert_with because the factory is async.
        if let std::collections::hash_map::Entry::Vacant(e) = self.cached.entry(kind) {
            match app_modes.create(kind, state).await {
                Ok(mode) => {
                    e.insert(mode);
                }
                Err(told) => {
                    return &mut **self.ephemeral.insert(Box::new(ErrorStub::new(told, fallback)));
                }
            }
        }
        &mut **self.cached.get_mut(&kind).expect("just inserted or present")
    }

    fn ephemeral(&mut self, mode: Box<dyn Mode>) -> &mut dyn Mode {
        &mut **self.ephemeral.insert(mode)
    }
}

/// Whether a line a caller typed asks to go back to the node: `/B` or
/// `/BYE`, in any case.
pub(crate) fn is_bye(line: &str) -> bool {
    let line = line.trim();
    line.eq_ignore_ascii_case("/B") || line.eq_ignore_ascii_case("/BYE")
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::session::Proven;
    use crate::apps::session::mock_io::MockIo;
    use crate::apps::test_helpers::spawn_station;
    use crate::core::sessions::{Origin, SessionRecord};
    use crate::types::config::services::{Name, Program, SpawnServiceConfig};

    #[test]
    fn b_and_bye_in_any_case_go_back_to_the_node_and_nothing_else_does() {
        for line in ["/B", "/b", " /bye ", "/Bye"] {
            assert!(is_bye(line), "{line:?}");
        }
        for line in ["/BY", "B", "/B x", "/BYEBYE", ""] {
            assert!(!is_bye(line), "{line:?}");
        }
    }

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"))
    }

    fn make_station() -> (Maker, Arc<AppModes>) {
        let (ts, _cancel) = spawn_station();
        (ts.maker(), ts.app_modes())
    }

    #[tokio::test]
    async fn a_placed_call_is_paired_with_the_session_that_placed_it_until_it_ends() {
        let (mut ts, _cancel) = spawn_station();
        let (far_tx, mut far_rx) = tokio::sync::mpsc::channel(1);
        ts.connector = Arc::new(crate::apps::test_helpers::Double::answering(far_tx));
        let (maker, app_modes) = (ts.maker(), ts.app_modes());
        let record = SessionRecord {
            remote: Some(Address::Socket("127.0.0.1:42466".parse().unwrap())),
            ..SessionRecord::new(
                id("KZ2X"),
                id("N7LEM"),
                Origin::Engine(crate::core::transport::Protocol::Telnet),
                std::time::Instant::now(),
            )
        };
        let key = ts.sessions.insert(record);
        let state = State::from_key(id("KZ2X"), Proven::Nothing, id("N7LEM"), key, &ts.sessions);
        let endpoint = Endpoint::Ax25 {
            port: Some("vhf0".into()),
            dst: id("VK2DOT"),
            via: Vec::new(),
            src: id("KZ2X"),
        };

        let mut cache = Cache::new();
        let mut io = MockIo::new();
        cache
            .get_or_create(&Next::Call(endpoint), &maker, &app_modes, &state, None, io.tty())
            .await;
        let (_, far) = far_rx.recv().await.expect("the call reaches the far end");
        let mut state = state;
        let users = || {
            crate::apps::commands::build_user_entries(&ts.sessions.view())
                .into_iter()
                .map(|e| (e.local, e.placed))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            users(),
            [(
                "KZ2X (Telnet 127.0.0.1:42466)".to_owned(),
                Some("VK2DOT (AX.25 port vhf0)".to_owned())
            )]
        );

        far.disconnect();
        let mode =
            cache.get_or_create(&Next::Node, &maker, &app_modes, &state, None, io.tty()).await;
        let _ = mode;
        let call = cache.ephemeral.as_mut().expect("the call is the ephemeral mode");
        assert_eq!(call.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(
            users(),
            [("KZ2X (Telnet 127.0.0.1:42466)".to_owned(), None)],
            "the placed call leaves the session that placed it when it ends"
        );
    }

    // ── ErrorStub tests ──────────────────────────────────────────

    #[tokio::test]
    async fn error_stub_writes_message_and_returns_fallback() {
        let mut stub = ErrorStub::new("BBS is not available.\n".into(), Some(Next::Node));
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = stub.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Next::Node));
        assert_eq!(io.take_output().await, vec!["BBS is not available.\n"]);
    }

    #[tokio::test]
    async fn error_stub_returns_none_for_disconnect_fallback() {
        let mut stub = ErrorStub::new("Cannot return to previous mode.\n".into(), None);
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = stub.run(io.tty(), &mut state).await;

        assert_eq!(result, None);
        assert_eq!(io.take_output().await, vec!["Cannot return to previous mode.\n"],);
    }

    // ── Next::kind tests ────────────────────────────────────────

    #[test]
    fn next_kind_resumable() {
        assert_eq!(Next::Node.kind(), Some(Kind::Node));
        assert_eq!(Next::Bbs.kind(), Some(Kind::Bbs));
        assert_eq!(Next::Chat.kind(), Some(Kind::Chat));
    }

    #[test]
    fn what_a_session_is_doing_is_the_mode_it_is_entering() {
        use crate::core::sessions::Doing;
        let said = |next: Next| Doing::from(&next).to_string();
        assert_eq!(said(Next::Node), "node");
        assert_eq!(said(Next::Bbs), "BBS");
        assert_eq!(said(Next::Chat), "chat");
        assert_eq!(said(Next::Abtp), "ABTP");
        assert_eq!(said(Next::Didadit(didadit::Transfer::Upload)), "DIDADIT");
        assert_eq!(
            said(Next::FbbRelay { ours: SidFlags::default(), theirs: SidFlags::default() }),
            "FBB"
        );
        assert_eq!(
            said(Next::Call(Endpoint::Netrom { dst: id("N7LEM"), user: id("VK2DOT") })),
            "call"
        );
        assert_eq!(
            said(Next::Spawn(Arc::new(SpawnServiceConfig {
                name: Name::parse("TIP").unwrap(),
                program: Program::parse("/opt/local/sbin/axpad").unwrap(),
                args: Vec::new(),
                address: Vec::new()
            }))),
            "TIP",
            "a spawn is known by the name its service was given, not by its program"
        );
    }

    #[test]
    fn next_kind_ephemeral() {
        assert_eq!(
            Next::Call(Endpoint::Netrom { dst: id("N7LEM"), user: id("VK2DOT") }).kind(),
            None
        );
        assert_eq!(
            Next::FbbRelay { ours: SidFlags::default(), theirs: SidFlags::default() }.kind(),
            None
        );
        assert_eq!(
            Next::Spawn(Arc::new(SpawnServiceConfig {
                name: Name::parse("TEST").unwrap(),
                program: Program::parse("/bin/echo").unwrap(),
                args: vec!["hello".into()],
                address: Vec::new()
            }))
            .kind(),
            None
        );
        assert_eq!(Next::Abtp.kind(), None);
    }

    // ── AppModes tests ──────────────────────────────────────────

    #[tokio::test]
    async fn app_modes_unregistered_kind_returns_none() {
        let modes = AppModes::new();
        let state = test_state();
        assert!(modes.create(Kind::Bbs, &state).await.is_err());
    }

    #[tokio::test]
    async fn app_modes_registered_factory_constructs_mode() {
        let mut modes = AppModes::new();
        modes.register(
            Kind::Node,
            Box::new(|_state| {
                Box::pin(async {
                    Ok(Box::new(ErrorStub::new("stub\n".into(), None)) as Box<dyn Mode>)
                })
            }),
        );
        let state = test_state();
        assert!(modes.create(Kind::Node, &state).await.is_ok());
        // Other kinds remain unregistered.
        assert!(modes.create(Kind::Chat, &state).await.is_err());
    }

    #[tokio::test]
    async fn app_modes_declining_factory_returns_none() {
        let mut modes = AppModes::new();
        modes.register(
            Kind::Chat,
            Box::new(|_state| Box::pin(async { Err("declined\n".to_string()) })),
        );
        let state = test_state();
        assert!(modes.create(Kind::Chat, &state).await.is_err());
    }

    // ── Maker tests ─────────────────────────────────────────

    /// A station with no mail configured has no relay to offer, and
    /// says so rather than pretending to speak the protocol.
    #[tokio::test]
    async fn maker_fbb_relay_without_mail_says_so_and_returns_to_the_node() {
        let (maker, _modes) = make_station();
        let mut mode: Box<dyn Mode> = maker.fbb_relay(SidFlags::default(), SidFlags::default());
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Next::Node));
        let output = io.take_output().await;
        assert_eq!(output, vec!["Mail is not configured here.\n"]);
    }

    // ── Cache tests ─────────────────────────────────────────

    #[tokio::test]
    async fn an_interrupt_ends_the_wait_and_keeps_what_followed_it() {
        let mut io = MockIo::with_bytes(vec![b"\x03rest"]);
        let mut typed = Vec::new();
        wait_for_interrupt(io.tty(), &mut typed).await;
        assert_eq!(typed, b"rest".to_vec());
    }

    #[tokio::test]
    async fn ordinary_typing_does_not_end_the_wait() {
        let mut io = MockIo::with_bytes(vec![b"hello", b"again"]);
        let mut typed = Vec::new();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                wait_for_interrupt(io.tty(), &mut typed)
            )
            .await
            .is_err(),
            "only an interrupt ends it"
        );
        assert_eq!(typed, b"helloagain".to_vec(), "and what was typed is kept for whoever wins");
    }

    #[tokio::test]
    async fn typing_before_the_interrupt_is_kept() {
        let mut io = MockIo::with_bytes(vec![b"typed", b"\x03"]);
        let mut kept = Vec::new();
        wait_for_interrupt(io.tty(), &mut kept).await;
        assert_eq!(kept, b"typed".to_vec());
    }

    #[tokio::test]
    async fn cache_returns_same_mode_on_reentry() {
        let mut cache = Cache::new();
        let (maker, modes) = make_station();
        let mut io = MockIo::new();
        io.hang_up();
        let mut state = test_state();

        // First access creates the mode.
        let mode = cache
            .get_or_create(&Next::Node, &maker, &modes, &state, None, MockIo::new().tty())
            .await;
        mode.run(io.tty(), &mut state).await;

        // Second access returns the same cached object.
        let mode = cache
            .get_or_create(&Next::Node, &maker, &modes, &state, None, MockIo::new().tty())
            .await;
        mode.run(io.tty(), &mut state).await;

        // The mode was created once — verify through cache size.
        assert_eq!(cache.cached.len(), 1);
        assert!(cache.cached.contains_key(&Kind::Node));
    }

    #[tokio::test]
    async fn cache_produces_error_stub_for_unavailable_bbs() {
        let mut cache = Cache::new();
        let (maker, modes) = make_station(); // default has no BBS
        let mut io = MockIo::new();
        let mut state = test_state();

        let mode = cache
            .get_or_create(
                &Next::Bbs,
                &maker,
                &modes,
                &state,
                Some(Next::Node),
                MockIo::new().tty(),
            )
            .await;
        let result = mode.run(io.tty(), &mut state).await;

        // Error stub writes message and returns the fallback.
        assert_eq!(result, Some(Next::Node));
        let output = io.take_output().await;
        assert_eq!(output, vec!["BBS is not available.\n"]);
    }

    #[tokio::test]
    async fn cache_produces_error_stub_with_none_fallback() {
        let mut cache = Cache::new();
        let (maker, modes) = make_station();
        let mut io = MockIo::new();
        let mut state = test_state();

        let mode = cache
            .get_or_create(&Next::Chat, &maker, &modes, &state, None, MockIo::new().tty())
            .await;
        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn ephemeral_fbb_not_cached() {
        let mut cache = Cache::new();
        let (maker, modes) = make_station();
        let state = test_state();

        let _mode = cache
            .get_or_create(
                &Next::FbbRelay { ours: SidFlags::default(), theirs: SidFlags::default() },
                &maker,
                &modes,
                &state,
                None,
                MockIo::new().tty(),
            )
            .await;

        // FBB should not appear in the cached map.
        assert!(cache.cached.is_empty());
        assert!(cache.ephemeral.is_some());
    }

    #[tokio::test]
    async fn spawn_runs_command_via_cache() {
        let mut cache = Cache::new();
        let (maker, modes) = make_station();
        let mut io = MockIo::new();
        let mut state = test_state();

        let cmd = Arc::new(SpawnServiceConfig {
            name: Name::parse("TEST").unwrap(),
            program: Program::parse("/bin/sh").unwrap(),
            args: vec!["-c".into(), "echo hello".into()],
            address: Vec::new(),
        });
        let mode = cache
            .get_or_create(&Next::Spawn(cmd), &maker, &modes, &state, None, MockIo::new().tty())
            .await;
        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output().await;
        assert_eq!(output, vec!["hello\n"]);
        // Spawn is ephemeral — not in the cached map.
        assert!(cache.cached.is_empty());
        assert!(cache.ephemeral.is_some());
    }

    #[tokio::test]
    async fn an_error_stub_is_not_cached() {
        let mut cache = Cache::new();
        let (maker, modes) = make_station();
        let state = test_state();

        let _mode = cache
            .get_or_create(
                &Next::Bbs,
                &maker,
                &modes,
                &state,
                Some(Next::Node),
                MockIo::new().tty(),
            )
            .await;
        assert_eq!(cache.cached.len(), 0);

        let _mode = cache
            .get_or_create(
                &Next::Bbs,
                &maker,
                &modes,
                &state,
                Some(Next::Node),
                MockIo::new().tty(),
            )
            .await;
        assert_eq!(cache.cached.len(), 0);
    }

    // ── ABTP tests ──────────────────────────────────────────────

    #[tokio::test]
    async fn abtp_without_mail_ends_the_session() {
        let (maker, _modes) = make_station();
        let state = test_state();
        let mut mode: Box<dyn Mode> = maker.abtp(&state).await;
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn abtp_ephemeral_not_cached() {
        let mut cache = Cache::new();
        let (maker, modes) = make_station();
        let state = test_state();

        let _mode = cache
            .get_or_create(&Next::Abtp, &maker, &modes, &state, None, MockIo::new().tty())
            .await;

        // ABTP is ephemeral — stored in ephemeral slot, not cached.
        assert!(cache.cached.is_empty());
        assert!(cache.ephemeral.is_some());
    }

    #[tokio::test]
    async fn abtp_from_a_caller_with_no_partner_block_ends_the_session() {
        use crate::core::services::forward::{ForwardCommand, ForwardHandle};
        let (ts, _cancel) = spawn_station();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let asked = tokio::spawn(async move {
            let mut asked = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    ForwardCommand::IsPartner { remote, reply } => {
                        asked.push(remote.to_string());
                        let _ = reply.send(false);
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            asked
        });
        let maker = Maker::with_mail(
            ts.station_view(),
            ts.engine_handles(),
            MailHandles {
                clock: crate::types::time::Clock::fixed(jiff::Timestamp::constant(
                    1_700_000_000,
                    0,
                )),
                messages: ts.messages.clone(),
                profiles: ts.profiles.clone(),
                forward: ForwardHandle::new(tx),
                identity: ts.identity.clone(),
            },
        );
        let state = State::new(id("VK2DOT"), Proven::Nothing, id("N7LEM"));
        let mut mode: Box<dyn Mode> = maker.abtp(&state).await;
        drop(maker);

        let mut io = MockIo::new();
        let mut state = State::new(id("VK2DOT"), Proven::Nothing, id("N7LEM"));
        assert_eq!(mode.run(io.tty(), &mut state).await, None);
        assert_eq!(asked.await.unwrap(), vec!["VK2DOT".to_owned()]);
    }
}
