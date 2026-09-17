// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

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
mod fbb_relay;
pub mod gateway;
mod spawn;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use std::sync::Arc;

use crate::core::monitor::{MonitorFrame, MonitorLog};
use crate::core::sessions::{Placed, SessionEvent, Sessions};
use crate::core::transport::{Address, ConnectError, Connector, Endpoint};
use crate::protocol::transport::{self, Received};
use crate::types::keys::SessionKey;
use crate::types::station;
use bytes::Bytes;
use jiff::Timestamp;
use tokio::sync::{broadcast, mpsc};

use super::{Io, State};

// ── Next ─────────────────────────────────────────────────────────

/// Which mode to transition to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Interactive node command mode.
    Node,
    /// Bulletin board system.
    Bbs,
    /// Chat (converse) mode.
    Chat,
    /// An outbound call, over whichever protocol the endpoint names.
    Call(Endpoint),
    /// FBB B2F mail relay protocol.
    FbbRelay,
    /// Spawn an external command as a child process with piped stdio.
    Spawn(SpawnCommand),
    /// Authenticated Block Transfer Protocol session.
    Abtp,
}

// ── SpawnCommand ────────────────────────────────────────────────

/// An external program to spawn as a session mode.
///
/// The child process receives caller identity via environment
/// variables (`AXCALL`, `PROTOCOL`, `NODE_ID`) and communicates
/// through piped stdin/stdout.  The session's [`Io`](super::Io)
/// bridges bytes between the transport and the child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnCommand {
    /// Path to the program to execute.
    pub program: std::path::PathBuf,
    /// Command-line arguments.
    pub args: Vec<String>,
}

// ── Initial ──────────────────────────────────────────────────────

/// Configuration-level initial mode selection.
///
/// Determines which mode a session starts in based on port or server
/// configuration.  Unlike [`Next`], which captures all runtime mode
/// transitions including ephemeral modes like [`Gateway`](Next::Gateway),
/// `Initial` is restricted to the static choices available at the
/// configuration level.
///
/// Defaults to [`Interactive`](Self::Interactive) (Node mode).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Initial {
    /// Interactive command session — starts in Node mode.
    #[default]
    Interactive,
    /// Dedicated BBS access — starts directly in BBS mode.
    Bbs,
    /// FBB relay port — starts in binary FBB relay mode.
    FbbRelay,
    /// Dedicated ABTP port — starts in ABTP transfer mode.
    Abtp,
}

impl From<Initial> for Next {
    fn from(initial: Initial) -> Self {
        match initial {
            Initial::Interactive => Self::Node,
            Initial::Bbs => Self::Bbs,
            Initial::FbbRelay => Self::FbbRelay,
            Initial::Abtp => Self::Abtp,
        }
    }
}

// ── Kind ─────────────────────────────────────────────────────

/// Cache key for resumable modes.
///
/// Derived from [`Next`] by discarding parameters.  Only resumable
/// modes (Node, BBS, Chat) have a `Kind`; ephemeral modes
/// (Gateway, FBB) are never cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Node command mode.
    Node,
    /// BBS mode.
    Bbs,
    /// Chat mode.
    Chat,
}

impl Next {
    /// Return the cache key if this mode is resumable, or `None`
    /// for ephemeral modes.
    pub fn kind(&self) -> Option<Kind> {
        match self {
            Self::Node => Some(Kind::Node),
            Self::Bbs => Some(Kind::Bbs),
            Self::Chat => Some(Kind::Chat),
            Self::Call(_) | Self::FbbRelay | Self::Spawn(_) | Self::Abtp => None,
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
/// Generic over `I: Io` so that each transport (telnet, SSH, radio)
/// uses its concrete IO type while modes are still dyn-dispatched
/// via `Box<dyn Mode<I>>`.  The boxed future in `run` is the cost
/// of dyn compatibility; `suspend` is synchronous and free.
pub trait Mode<I: Io>: Send {
    /// Run this mode until it decides to transition.
    ///
    /// Returns `Some(next)` to switch modes, or `None` to disconnect.
    fn run<'a>(
        &'a mut self,
        io: &'a mut I,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>>;

    /// Called by the session after `run` returns `Some`.
    ///
    /// Push unconsumed bytes back via `io.unread()`, release
    /// resources, etc.
    ///
    /// No default — every mode must implement this explicitly,
    /// even if the body is empty.  This prevents a new mode from
    /// silently inheriting a no-op when it should have handled
    /// cleanup.
    fn suspend(&mut self, io: &mut I);
}

// ── ErrorStub ────────────────────────────────────────────────────

/// A trivial mode that emits an error message and returns a fallback.
///
/// Produced by [`Cache::get_or_create`] when no [`AppModes`] factory
/// is registered for a kind, or the factory declines, or a machinery
/// mode fails to construct (e.g., a refused connect).
pub struct ErrorStub {
    /// The error message to send to the user.
    message: String,
    /// The mode to transition to after emitting the message, or
    /// `None` to disconnect.
    fallback: Option<Next>,
}

impl ErrorStub {
    /// Create an error stub that will emit `message` and return
    /// `fallback`.
    pub fn new(message: String, fallback: Option<Next>) -> Self {
        Self { message, fallback }
    }
}

impl<I: Io> Mode<I> for ErrorStub {
    fn run<'a>(
        &'a mut self,
        io: &'a mut I,
        _state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(async move {
            let _ = io.send(&self.message).await;
            self.fallback.clone()
        })
    }

    fn suspend(&mut self, _io: &mut I) {}
}

// ── Application mode registry ────────────────────────────────────

/// The boxed future returned by an [`AppModeFactory`].
pub type AppModeFuture<I> = Pin<Box<dyn Future<Output = Option<Box<dyn Mode<I>>>> + Send>>;

/// A factory for an application-owned resumable mode.
///
/// Receives the per-connection [`State`] and returns the constructed
/// mode, or `None` when the application declines (e.g. a chat login
/// rejected by the engine).  Construction may be async (channel
/// setup, engine login).
pub type AppModeFactory<I> = Box<dyn Fn(&State) -> AppModeFuture<I> + Send + Sync>;

/// Registry of application mode factories, keyed by [`Kind`].
///
/// Design: [session-daemon](/docs/design/session-daemon.md)
///
/// The binary assembles the registry at startup and hands it to each
/// [`Session`](super::Session); the machinery consults it for
/// resumable modes without knowing which applications exist.
/// Registration is the proof of availability: a kind with no factory
/// yields an [`ErrorStub`] at transition time, exactly like a factory
/// that returns `None`.
pub struct AppModes<I: Io> {
    factories: HashMap<Kind, AppModeFactory<I>>,
}

impl<I: Io> Default for AppModes<I> {
    fn default() -> Self {
        Self { factories: HashMap::new() }
    }
}

impl<I: Io> AppModes<I> {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the factory for `kind`, replacing any previous one.
    pub fn register(&mut self, kind: Kind, factory: AppModeFactory<I>) {
        self.factories.insert(kind, factory);
    }

    /// Construct the mode for `kind`.
    ///
    /// Returns `None` when no factory is registered or the factory
    /// declines; both surface as an [`ErrorStub`] in the session.
    pub async fn create(&self, kind: Kind, state: &State) -> Option<Box<dyn Mode<I>>> {
        self.factories.get(&kind)?(state).await
    }
}

// ── Maker sub-structs ────────────────────────────────────────
//
// Design: [maker-decomposition](/docs/design/maker-decomposition.md)

/// Read-only view of station identity and infrastructure.
///
/// Shared by [`Maker`] and [`HttpState`](crate::apps::http::HttpState).
/// Constructed from [`Station`](crate::core::node::Station) fields at
/// startup; all fields are cheap to clone (`Arc`-wrapped or small).
#[derive(Clone)]
pub struct StationView {
    pub my_id: station::Id,
    pub my_alias: String,
    pub config: &'static station::Config,
    pub monitor_log: MonitorLog,
    pub started_at: Timestamp,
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
}

// ── Maker ────────────────────────────────────────────────────

/// Constructs machinery session modes from station sub-handles.
///
/// Design: [maker-decomposition](/docs/design/maker-decomposition.md)
///
/// Holds the daemon-side sub-structs only: station identity and the
/// protocol-engine handles.  Application modes (Node, BBS, Chat) are
/// constructed through [`AppModes`], never the `Maker`.  Factory
/// methods construct mode controllers and spawn bridge tasks as
/// needed.  `Clone` is cheap (all fields are `Arc`-wrapped or
/// small).  Contains no mutable state; purely a factory.
/// Modes never hold or see the `Maker`.
#[derive(Clone)]
pub struct Maker {
    pub station: StationView,
    pub engine: EngineHandles,
    /// The store and the forward task, where mail is configured.
    ///
    /// What an FBB relay needs: somewhere to put what arrives, and the
    /// task that routes it onward.  Absent where mail is not
    /// configured, and then there is no relay to make.
    pub mail: Option<MailHandles>,
}

/// What a mail session needs of the station.
#[derive(Clone)]
pub struct MailHandles {
    pub messages: crate::store::message::Handle,
    pub profiles: crate::store::profile::Handle,
    pub forward: crate::core::services::forward::ForwardHandle,
    pub identity: std::sync::Arc<dyn crate::identity::Identity>,
}

/// Channel capacity for session event streams created during connect.
const SESSION_EVENT_CHANNEL_CAPACITY: usize = 64;

const INTERRUPT: u8 = 0x03;

async fn wait_for_interrupt<I: Io>(io: &mut I, typed: &mut Vec<u8>) {
    let mut buf = [0u8; 64];
    loop {
        match io.read_raw_bytes(&mut buf).await {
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
    /// Create a `Maker` from daemon-side sub-structs.
    pub fn new(station: StationView, engine: EngineHandles) -> Self {
        Self { station, engine, mail: None }
    }

    /// The same, for a station that carries mail.
    pub fn with_mail(station: StationView, engine: EngineHandles, mail: MailHandles) -> Self {
        Self { station, engine, mail: Some(mail) }
    }

    /// Construct a Gateway mode for an outbound connect.
    ///
    /// Asks the protocol engine to place the call, records it on the
    /// caller's session, and spawns a bridge task between the adapter and
    /// the mode's event/command channels.  Returns an [`ErrorStub`]
    /// if the call fails.
    pub async fn gateway<I: Io>(
        &self,
        endpoint: Endpoint,
        state: &State,
        io: &mut I,
    ) -> Box<dyn Mode<I>> {
        self.place_call(endpoint, state.session_key(), io).await
    }

    async fn place_call<I: Io>(
        &self,
        endpoint: Endpoint,
        caller: Option<SessionKey>,
        io: &mut I,
    ) -> Box<dyn Mode<I>> {
        use self::gateway::{GatewayCmd, GatewayMode};

        let called = match &endpoint {
            Endpoint::Ax25 { dst, .. } | Endpoint::Netrom { dst, .. } => {
                Address::Station(dst.clone())
            }
            Endpoint::Rose { dst, .. } => Address::X121(dst.clone()),
        };
        let connecting = self.engine.connector.connect(endpoint);
        let mut typed = Vec::new();
        io.set_raw(true);
        let answered = tokio::select! {
            biased;
            answer = connecting => Some(answer),
            () = wait_for_interrupt(io, &mut typed) => None,
        };
        io.set_raw(false);
        io.unread(&typed);
        let Some(answered) = answered else {
            return Box::new(ErrorStub::new("Connect cancelled\n".into(), Some(Next::Node)));
        };
        let established = match answered {
            Ok(established) => established,
            Err(ConnectError::NoBackend) => {
                return Box::new(ErrorStub::new(
                    "No protocol engine attached\n".into(),
                    Some(Next::Node),
                ));
            }
            Err(ConnectError::Failed(reason)) => {
                return Box::new(ErrorStub::new(
                    format!("Connect failed: {reason}\n"),
                    Some(Next::Node),
                ));
            }
        };

        // Record the call on the caller's session so USERS and display pages see it.
        let circuit = established.circuit;
        let placed =
            Placed { protocol: established.protocol, called, port: established.port, circuit };
        let mut table = self.engine.sessions.inner().write().unwrap();
        if let Some(record) = caller.and_then(|key| table.get_mut(key)) {
            record.placed = Some(placed);
        }
        drop(table);
        let adapter = established.adapter;
        let sessions = self.engine.sessions.clone();

        let (event_tx, event_rx) = mpsc::channel::<SessionEvent>(SESSION_EVENT_CHANNEL_CAPACITY);
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<GatewayCmd>(32);

        // Bridge task: adapter <-> GatewayMode event/cmd channels.
        tokio::spawn(async move {
            let _ = event_tx.send(SessionEvent::Connected).await;

            let adapter_send = adapter.clone();
            loop {
                tokio::select! {
                    // Data from the engine -> GatewayMode.
                    result = adapter.recv() => {
                        match result {
                            Ok(Received::Data(bytes)) => {
                                if event_tx.send(SessionEvent::Data(bytes)).await.is_err() {
                                    break;
                                }
                            }
                            Ok(Received::Reset(reset)) => {
                                if event_tx.send(SessionEvent::Reset(reset)).await.is_err() {
                                    break;
                                }
                            }
                            Ok(Received::Closed(close)) => {
                                let _ = event_tx.send(SessionEvent::Disconnected(close)).await;
                                break;
                            }
                            Err(transport::Error::Disconnected) => break,
                        }
                    }
                    // Commands from GatewayMode -> the engine.
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(GatewayCmd::Data(data)) => {
                                if adapter_send.send(Bytes::from(data)).await.is_err() {
                                    break;
                                }
                            }
                            Some(GatewayCmd::Disconnect) | None => {
                                adapter_send.disconnect();
                                break;
                            }
                        }
                    }
                }
            }
            let mut table = sessions.inner().write().unwrap();
            if let Some(record) = caller.and_then(|key| table.get_mut(key))
                && record.placed.as_ref().is_some_and(|placed| placed.circuit == circuit)
            {
                record.placed = None;
            }
        });

        Box::new(GatewayMode::new(event_rx, cmd_tx))
    }

    /// Construct an FBB mail relay mode.
    /// Construct an FBB relay mode for a station offering us mail.
    ///
    /// Reached when the BBS sees a SID in the first line a caller
    /// sends, which is how a forwarding partner announces itself.  The
    /// welcome has already sent ours and the BBS has read theirs, so
    /// the exchange is over and what remains is the proposal loop
    /// (usrv-227).
    pub fn fbb_relay<I: Io>(&self) -> Box<dyn Mode<I>> {
        match &self.mail {
            Some(mail) => Box::new(fbb_relay::FbbRelayMode::new(mail.clone())),
            None => {
                Box::new(ErrorStub::new("Mail is not configured here.\n".into(), Some(Next::Node)))
            }
        }
    }

    /// Construct a Spawn mode for an external command.
    pub fn spawn<I: Io>(&self, cmd: &SpawnCommand) -> Box<dyn Mode<I>> {
        Box::new(spawn::SpawnMode::new(cmd.clone()))
    }

    pub async fn abtp<I: Io>(&self, state: &State) -> Box<dyn Mode<I>> {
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
/// Resumable modes (Node, BBS, Chat) are created on first entry and
/// cached — re-entering a mode resumes the existing object with all
/// state intact.  Ephemeral modes (Gateway, FBB) are created fresh
/// each time, stored in a separate slot, and overwritten on the next
/// ephemeral creation.
pub struct Cache<I: Io> {
    /// Cached resumable modes, keyed by [`Kind`].
    cached: HashMap<Kind, Box<dyn Mode<I>>>,
    /// Slot for the current ephemeral mode.  Overwritten on each
    /// ephemeral mode creation.
    ephemeral: Option<Box<dyn Mode<I>>>,
}

impl<I: Io> Default for Cache<I> {
    fn default() -> Self {
        Self { cached: HashMap::new(), ephemeral: None }
    }
}

impl<I: Io> Cache<I> {
    /// Create an empty mode cache.
    pub fn new() -> Self {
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
    /// registered or the factory returns `None`, returns an
    /// [`ErrorStub`] that emits an error message and transitions to
    /// `fallback`.  A stub created for a resumable kind is cached
    /// like any resumable mode, so the factory is not retried.
    ///
    /// Async because some factories (chat, gateway) perform async
    /// setup (channel creation, L4 connect).
    pub async fn get_or_create(
        &mut self,
        next: &Next,
        maker: &Maker,
        app_modes: &AppModes<I>,
        state: &State,
        fallback: Option<Next>,
        io: &mut I,
    ) -> &mut dyn Mode<I> {
        match next.kind() {
            Some(kind) => {
                // Resumable mode: check cache, create on miss.
                // Can't use or_insert_with because the factory is async.
                if let std::collections::hash_map::Entry::Vacant(e) = self.cached.entry(kind) {
                    let mode = app_modes.create(kind, state).await.unwrap_or_else(|| {
                        let name = format!("{kind:?}");
                        Box::new(ErrorStub::new(format!("{name} is not available.\n"), fallback))
                    });
                    e.insert(mode);
                }
                &mut **self.cached.get_mut(&kind).expect("just inserted or present")
            }
            None => {
                // Ephemeral mode: always create fresh, stored in the
                // ephemeral slot (overwrites any previous ephemeral).
                let mode = match next {
                    Next::Call(endpoint) => maker.gateway(endpoint.clone(), state, io).await,
                    Next::FbbRelay => maker.fbb_relay(),
                    Next::Spawn(cmd) => maker.spawn(cmd),
                    Next::Abtp => maker.abtp(state).await,
                    _ => unreachable!("non-ephemeral modes handled above"),
                };
                self.ephemeral = Some(mode);
                &mut **self.ephemeral.as_mut().expect("just set")
            }
        }
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::session::mock_io::MockIo;
    use crate::apps::test_helpers::spawn_station;
    use crate::core::sessions::{Origin, SessionRecord};

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), false, id("N7LEM"))
    }

    fn make_station() -> (Maker, Arc<AppModes<MockIo>>) {
        let (ts, _cancel) = spawn_station();
        (ts.maker(), ts.app_modes())
    }

    struct Answering(mpsc::Sender<transport::ChannelAdapter>);

    #[async_trait::async_trait]
    impl Connector for Answering {
        async fn connect(
            &self,
            _endpoint: Endpoint,
        ) -> Result<crate::core::transport::Established, ConnectError> {
            let (near, far) = transport::pair(16);
            self.0.send(far).await.expect("the test holds the far end");
            Ok(crate::core::transport::Established {
                circuit: crate::core::transport::CircuitId(9),
                protocol: crate::core::transport::Protocol::Ax25,
                port: crate::types::port::Num::new(1),
                adapter: Arc::new(near),
            })
        }

        async fn send_ui(
            &self,
            port: crate::types::port::Num,
            src: station::Id,
            dst: station::Id,
            path: &[station::Id],
            payload: Bytes,
        ) -> Result<(), ConnectError> {
            crate::core::transport::Unattached.send_ui(port, src, dst, path, payload).await
        }

        async fn send_arngll(
            &self,
            port: crate::types::port::Num,
            src: crate::types::arngll::Address,
            dst: crate::types::arngll::Address,
            relay: Option<crate::types::arngll::Address>,
            ack: Option<bool>,
            payload: Bytes,
        ) -> Result<crate::core::transport::Sent, ConnectError> {
            crate::core::transport::Unattached
                .send_arngll(port, src, dst, relay, ack, payload)
                .await
        }

        fn ports(
            &self,
        ) -> std::collections::BTreeMap<crate::types::port::Num, crate::core::transport::Port>
        {
            crate::core::transport::Unattached.ports()
        }

        async fn routes(
            &self,
        ) -> Result<crate::types::netrom::routing::Tables, crate::core::transport::ReadError>
        {
            crate::core::transport::Unattached.routes().await
        }

        async fn status(
            &self,
        ) -> Result<crate::core::transport::Status, crate::core::transport::ReadError> {
            crate::core::transport::Unattached.status().await
        }

        fn listen(&self, router: Arc<dyn crate::core::session::Router>) {
            crate::core::transport::Unattached.listen(router)
        }
    }

    #[tokio::test]
    async fn a_placed_call_is_paired_with_the_session_that_placed_it_until_it_ends() {
        use crate::apps::format::ResponseFormat;
        let (mut ts, _cancel) = spawn_station();
        let (far_tx, mut far_rx) = mpsc::channel(1);
        ts.connector = Arc::new(Answering(far_tx));
        let (maker, app_modes) = (ts.maker(), ts.app_modes::<MockIo>());
        let record = SessionRecord {
            remote: Some(Address::Socket("127.0.0.1:42466".parse().unwrap())),
            ..SessionRecord::new(
                id("KZ2X"),
                id("N7LEM"),
                Origin::Engine(crate::core::transport::Protocol::Telnet),
            )
        };
        let key = ts.sessions.inner().write().unwrap().insert(record);
        let state = State::from_key(id("KZ2X"), false, id("N7LEM"), key);
        let endpoint = Endpoint::Ax25 {
            port: crate::types::port::Num::new(1).unwrap(),
            dst: id("VK2DOT"),
            via: Vec::new(),
            src: id("KZ2X"),
        };

        let mut cache = Cache::<MockIo>::new();
        let mut io = MockIo::new();
        cache.get_or_create(&Next::Call(endpoint), &maker, &app_modes, &state, None, &mut io).await;
        let far = far_rx.recv().await.expect("the call reaches the far end");
        let users = || crate::apps::commands::query_users(&ts.sessions.view()).format();
        assert_eq!(
            users(),
            "Sessions: 1\n  KZ2X (Telnet 127.0.0.1:42466)      <--> VK2DOT (AX.25 port 1)\n"
        );

        transport::Adapter::disconnect(&far);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while users() != "Sessions: 1\n  KZ2X (Telnet 127.0.0.1:42466)\n" {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the placed call leaves the session that placed it when it ends");
    }

    // ── ErrorStub tests ──────────────────────────────────────────

    #[tokio::test]
    async fn error_stub_writes_message_and_returns_fallback() {
        let mut stub = ErrorStub::new("BBS is not available.\n".into(), Some(Next::Node));
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = stub.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        assert_eq!(io.take_output(), vec!["BBS is not available.\n"]);
    }

    #[tokio::test]
    async fn error_stub_returns_none_for_disconnect_fallback() {
        let mut stub = ErrorStub::new("Cannot return to previous mode.\n".into(), None);
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = stub.run(&mut io, &mut state).await;

        assert_eq!(result, None);
        assert_eq!(io.take_output(), vec!["Cannot return to previous mode.\n"],);
    }

    // ── Next::kind tests ────────────────────────────────────────

    #[test]
    fn next_kind_resumable() {
        assert_eq!(Next::Node.kind(), Some(Kind::Node));
        assert_eq!(Next::Bbs.kind(), Some(Kind::Bbs));
        assert_eq!(Next::Chat.kind(), Some(Kind::Chat));
    }

    #[test]
    fn next_kind_ephemeral() {
        assert_eq!(
            Next::Call(Endpoint::Netrom { dst: id("N7LEM"), user: id("VK2DOT") }).kind(),
            None
        );
        assert_eq!(Next::FbbRelay.kind(), None);
        assert_eq!(
            Next::Spawn(SpawnCommand { program: "/bin/echo".into(), args: vec!["hello".into()] })
                .kind(),
            None
        );
        assert_eq!(Next::Abtp.kind(), None);
    }

    // ── Initial tests ────────────────────────────────────────────

    #[test]
    fn initial_default_is_interactive() {
        assert_eq!(Initial::default(), Initial::Interactive);
    }

    #[test]
    fn initial_interactive_maps_to_node() {
        assert_eq!(Next::from(Initial::Interactive), Next::Node);
    }

    #[test]
    fn initial_bbs_maps_to_bbs() {
        assert_eq!(Next::from(Initial::Bbs), Next::Bbs);
    }

    #[test]
    fn initial_fbb_relay_maps_to_fbb_relay() {
        assert_eq!(Next::from(Initial::FbbRelay), Next::FbbRelay);
    }

    #[test]
    fn initial_abtp_maps_to_abtp() {
        assert_eq!(Next::from(Initial::Abtp), Next::Abtp);
    }

    // ── AppModes tests ──────────────────────────────────────────

    #[tokio::test]
    async fn app_modes_unregistered_kind_returns_none() {
        let modes = AppModes::<MockIo>::new();
        let state = test_state();
        assert!(modes.create(Kind::Bbs, &state).await.is_none());
    }

    #[tokio::test]
    async fn app_modes_registered_factory_constructs_mode() {
        let mut modes = AppModes::<MockIo>::new();
        modes.register(
            Kind::Node,
            Box::new(|_state| {
                Box::pin(async {
                    Some(Box::new(ErrorStub::new("stub\n".into(), None)) as Box<dyn Mode<MockIo>>)
                })
            }),
        );
        let state = test_state();
        assert!(modes.create(Kind::Node, &state).await.is_some());
        // Other kinds remain unregistered.
        assert!(modes.create(Kind::Chat, &state).await.is_none());
    }

    #[tokio::test]
    async fn app_modes_declining_factory_returns_none() {
        let mut modes = AppModes::<MockIo>::new();
        modes.register(Kind::Chat, Box::new(|_state| Box::pin(async { None })));
        let state = test_state();
        assert!(modes.create(Kind::Chat, &state).await.is_none());
    }

    // ── Maker tests ─────────────────────────────────────────

    /// A station with no mail configured has no relay to offer, and
    /// says so rather than pretending to speak the protocol.
    #[tokio::test]
    async fn maker_fbb_relay_without_mail_says_so_and_returns_to_the_node() {
        let (maker, _modes) = make_station();
        let mut mode: Box<dyn Mode<MockIo>> = maker.fbb_relay();
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output, vec!["Mail is not configured here.\n"]);
    }

    // ── Cache tests ─────────────────────────────────────────

    #[tokio::test]
    async fn an_interrupt_ends_the_wait_and_keeps_what_followed_it() {
        let mut io = MockIo::with_input(vec!["\u{3}rest"]);
        let mut typed = Vec::new();
        wait_for_interrupt(&mut io, &mut typed).await;
        assert_eq!(typed, b"rest".to_vec());
    }

    #[tokio::test]
    async fn ordinary_typing_does_not_end_the_wait() {
        let mut io = MockIo::with_input(vec!["hello", "again"]);
        let mut typed = Vec::new();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                wait_for_interrupt(&mut io, &mut typed)
            )
            .await
            .is_err(),
            "only an interrupt ends it"
        );
        assert_eq!(typed, b"helloagain".to_vec(), "and what was typed is kept for whoever wins");
    }

    #[tokio::test]
    async fn typing_before_the_interrupt_is_kept() {
        let mut io = MockIo::with_input(vec!["typed", "\u{3}"]);
        let mut kept = Vec::new();
        wait_for_interrupt(&mut io, &mut kept).await;
        assert_eq!(kept, b"typed".to_vec());
    }

    #[tokio::test]
    async fn cache_returns_same_mode_on_reentry() {
        let mut cache = Cache::<MockIo>::new();
        let (maker, modes) = make_station();
        let mut io = MockIo::new();
        let mut state = test_state();

        // First access creates the mode.
        let mode = cache
            .get_or_create(&Next::Node, &maker, &modes, &state, None, &mut MockIo::new())
            .await;
        mode.run(&mut io, &mut state).await;

        // Second access returns the same cached object.
        let mode = cache
            .get_or_create(&Next::Node, &maker, &modes, &state, None, &mut MockIo::new())
            .await;
        mode.run(&mut io, &mut state).await;

        // The mode was created once — verify through cache size.
        assert_eq!(cache.cached.len(), 1);
        assert!(cache.cached.contains_key(&Kind::Node));
    }

    #[tokio::test]
    async fn cache_produces_error_stub_for_unavailable_bbs() {
        let mut cache = Cache::<MockIo>::new();
        let (maker, modes) = make_station(); // default has no BBS
        let mut io = MockIo::new();
        let mut state = test_state();

        let mode = cache
            .get_or_create(&Next::Bbs, &maker, &modes, &state, Some(Next::Node), &mut MockIo::new())
            .await;
        let result = mode.run(&mut io, &mut state).await;

        // Error stub writes message and returns the fallback.
        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output, vec!["Bbs is not available.\n"]);
    }

    #[tokio::test]
    async fn cache_produces_error_stub_with_none_fallback() {
        let mut cache = Cache::<MockIo>::new();
        let (maker, modes) = make_station();
        let mut io = MockIo::new();
        let mut state = test_state();

        let mode = cache
            .get_or_create(&Next::Chat, &maker, &modes, &state, None, &mut MockIo::new())
            .await;
        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn ephemeral_fbb_not_cached() {
        let mut cache = Cache::<MockIo>::new();
        let (maker, modes) = make_station();
        let state = test_state();

        let _mode = cache
            .get_or_create(&Next::FbbRelay, &maker, &modes, &state, None, &mut MockIo::new())
            .await;

        // FBB should not appear in the cached map.
        assert!(cache.cached.is_empty());
        assert!(cache.ephemeral.is_some());
    }

    #[tokio::test]
    async fn spawn_runs_command_via_cache() {
        let mut cache = Cache::<MockIo>::new();
        let (maker, modes) = make_station();
        let mut io = MockIo::new();
        let mut state = test_state();

        let cmd = SpawnCommand {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "echo hello".into()],
        };
        let mode = cache
            .get_or_create(&Next::Spawn(cmd), &maker, &modes, &state, None, &mut MockIo::new())
            .await;
        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output, vec!["hello\n"]);
        // Spawn is ephemeral — not in the cached map.
        assert!(cache.cached.is_empty());
        assert!(cache.ephemeral.is_some());
    }

    #[tokio::test]
    async fn error_stub_cached_on_subsequent_access() {
        let mut cache = Cache::<MockIo>::new();
        let (maker, modes) = make_station();
        let state = test_state();

        // First access: BBS unconfigured → error stub cached.
        let _mode = cache
            .get_or_create(&Next::Bbs, &maker, &modes, &state, Some(Next::Node), &mut MockIo::new())
            .await;
        assert_eq!(cache.cached.len(), 1);

        // Re-entry returns the same cached stub.
        let _mode = cache
            .get_or_create(&Next::Bbs, &maker, &modes, &state, Some(Next::Node), &mut MockIo::new())
            .await;
        assert_eq!(cache.cached.len(), 1);
    }

    // ── ABTP tests ──────────────────────────────────────────────

    #[tokio::test]
    async fn abtp_without_mail_ends_the_session() {
        let (maker, _modes) = make_station();
        let state = test_state();
        let mut mode: Box<dyn Mode<MockIo>> = maker.abtp(&state).await;
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn abtp_ephemeral_not_cached() {
        let mut cache = Cache::<MockIo>::new();
        let (maker, modes) = make_station();
        let state = test_state();

        let _mode = cache
            .get_or_create(&Next::Abtp, &maker, &modes, &state, None, &mut MockIo::new())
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
                messages: ts.messages.clone(),
                profiles: ts.profiles.clone(),
                forward: ForwardHandle::new(tx),
                identity: ts.identity.clone(),
            },
        );
        let state = State::new(id("VK2DOT"), false, id("N7LEM"));
        let mut mode: Box<dyn Mode<MockIo>> = maker.abtp(&state).await;
        drop(maker);

        let mut io = MockIo::new();
        let mut state = State::new(id("VK2DOT"), false, id("N7LEM"));
        assert_eq!(mode.run(&mut io, &mut state).await, None);
        assert_eq!(asked.await.unwrap(), vec!["VK2DOT".to_owned()]);
    }
}
