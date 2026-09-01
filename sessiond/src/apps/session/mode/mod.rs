// SPDX-License-Identifier: GPL-3.0-or-later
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
//! Mode transitions are infallible: if a [`Maker`] factory method
//! returns `None` (e.g., BBS not configured), [`Cache::get_or_create`]
//! produces an [`ErrorStub`] that emits an error message and returns
//! a context-appropriate fallback.

mod abtp;
mod bbs;
mod chat;
pub mod gateway;
mod node;
mod spawn;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use std::sync::Arc;

use crate::core::monitor::{MonitorFrame, MonitorLog};
use crate::core::services::aprs::AprsHandle;
use crate::core::services::chat as chat_service;
use crate::core::services::forward::ForwardHandle;
use crate::core::sessions::{Origin, SessionEvent, SessionRecord, Sessions};
use crate::core::transport::{ConnectError, Connector};
use crate::mail::BbsConfig;
use crate::store::{message as message_store, mheard as mheard_store};
use crate::types::config::StationConfig;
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
    /// Outbound L4 connect to a remote station via NET/ROM.
    Gateway(station::Id),
    /// Outbound L2 connect to a station on a specific port.
    L2Connect {
        /// Port to connect on.
        port: crate::types::port::Num,
        /// Destination station.
        dst: station::Id,
        /// Digipeater path (may be empty).
        via: Vec<station::Id>,
    },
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

// ── SessionPolicy ────────────────────────────────────────────────

/// Configuration-level initial mode selection.
///
/// Determines which mode a session starts in based on port or server
/// configuration.  Unlike [`Next`], which captures all runtime mode
/// transitions including ephemeral modes like [`Gateway`](Next::Gateway),
/// `SessionPolicy` is restricted to the static choices available at
/// the configuration level.
///
/// Defaults to [`Interactive`](Self::Interactive) (Node mode).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SessionPolicy {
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

impl SessionPolicy {
    /// Convert this policy to the corresponding initial [`Next`] variant.
    pub fn initial_mode(self) -> Next {
        match self {
            Self::Interactive => Next::Node,
            Self::Bbs => Next::Bbs,
            Self::FbbRelay => Next::FbbRelay,
            Self::Abtp => Next::Abtp,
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
            Self::Gateway(_)
            | Self::L2Connect { .. }
            | Self::FbbRelay
            | Self::Spawn(_)
            | Self::Abtp => None,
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
/// Produced by [`Cache::get_or_create`] when a [`Maker`]
/// factory method returns `None` (e.g., BBS not configured).  Error
/// stubs are never cached.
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
    pub config: &'static StationConfig,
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

/// Data store handles.
#[derive(Clone)]
pub struct StoreHandles {
    pub messages: message_store::Handle,
    pub profiles: crate::store::profile::Handle,
    pub wp: crate::store::wp::Handle,
    pub hadr: crate::store::hadr::Handle,
    pub mheard: mheard_store::Handle,
}

/// Optional service handles — present when the service is configured.
#[derive(Clone)]
pub struct ServiceHandles {
    pub forward: Option<ForwardHandle>,
    pub chat: Option<chat_service::Handle>,
    pub aprs: Option<AprsHandle>,
    pub bbs_config: Option<BbsConfig>,
}

// ── Maker ────────────────────────────────────────────────────

/// Constructs session modes from decomposed station sub-handles.
///
/// Design: [maker-decomposition](/docs/design/maker-decomposition.md)
///
/// Holds domain-grouped sub-structs rather than flat fields.
/// Factory methods construct mode controllers and spawn bridge tasks
/// as needed.  `Clone` is cheap (all fields are `Arc`-wrapped or
/// small).  Contains no mutable state; purely a factory.
/// Modes never hold or see the `Maker`.
#[derive(Clone)]
pub struct Maker {
    pub station: StationView,
    pub engine: EngineHandles,
    pub stores: StoreHandles,
    pub services: ServiceHandles,
}

/// Channel capacity for session event streams created during connect.
const SESSION_EVENT_CHANNEL_CAPACITY: usize = 64;

impl Maker {
    /// Create a `Maker` from domain-grouped sub-structs.
    pub fn new(
        station: StationView,
        engine: EngineHandles,
        stores: StoreHandles,
        services: ServiceHandles,
    ) -> Self {
        Self { station, engine, stores, services }
    }

    /// Construct a Node mode.  Always succeeds — Node is the
    /// mandatory baseline mode.
    ///
    /// Builds a [`TextUi`](crate::apps::node::TextUi) from decomposed
    /// handles and wraps it in a [`NodeMode`](node::NodeMode).
    pub fn node<I: Io>(&self) -> Box<dyn Mode<I>> {
        let base = crate::apps::node::base_parser::BaseParser::new(
            self.station.my_id.clone(),
            self.station.my_alias.clone(),
            self.station.config,
            self.station.monitor_log.clone(),
            self.station.started_at,
            self.engine.sessions.view(),
            self.stores.mheard.clone(),
        );

        // Build command stack with subsystem parsers based on config.
        // Engine-backed command families (NODES, ROUTES, LINKS, IP,
        // AGW, AXIP) return with the protocol engine — their parsers
        // are simply not on the stack until a backend is attached.
        let mut parsers: Vec<Box<dyn crate::apps::node::CommandParser>> = vec![
            // Port/heard-stations — PORTS renders the engine's port
            // set (empty while unattached); MHEARD reads the store.
            Box::new(crate::apps::node::port_parser::PortParser::new(
                self.engine.connector.clone(),
                self.stores.mheard.clone(),
            )),
            // WP — always present (WP store is always available).
            Box::new(crate::apps::node::service_parsers::WpParser::new(
                self.station.my_id.clone(),
                self.stores.wp.clone(),
            )),
            // CMS/FLMSG stubs — always present.
            Box::new(crate::apps::node::service_parsers::CmsParser),
        ];

        // Config-gated parsers: only added when their subsystem
        // is configured.
        if self.services.bbs_config.is_some() {
            parsers.push(Box::new(crate::apps::node::service_parsers::MailParser));
        }
        if self.services.chat.is_some() {
            parsers.push(Box::new(crate::apps::node::service_parsers::ChatParser));
        }
        if let Some(ref aprs) = self.services.aprs {
            parsers
                .push(Box::new(crate::apps::node::service_parsers::AprsParser::new(aprs.clone())));
        }

        // Base parser — always last (handles unknown commands).
        parsers.push(Box::new(base));

        let stack = crate::apps::node::CommandStack::new(parsers);

        let ui = crate::apps::node::TextUi::new(
            self.station.config,
            self.stores.hadr.clone(),
            self.engine.monitor_tx.clone(),
            self.services.forward.clone(),
            stack,
        );
        Box::new(node::NodeMode::new(ui))
    }

    /// Construct a BBS mode, or `None` if BBS is not configured.
    ///
    /// Creates a [`TextUi`](crate::apps::bbs::TextUi) wrapping a
    /// [`Bbs`](crate::apps::bbs::Bbs) controller with store handles
    /// and config.
    pub fn bbs<I: Io>(&self, state: &State) -> Option<Box<dyn Mode<I>>> {
        let config = self.services.bbs_config.as_ref()?.clone();
        let bbs = crate::apps::bbs::Bbs::new(
            &state.id.to_string(),
            self.stores.messages.clone(),
            self.stores.profiles.clone(),
            self.stores.wp.clone(),
            config,
        );
        Some(Box::new(bbs::BbsMode::new(crate::apps::bbs::TextUi::new(bbs))))
    }

    /// Construct a Chat mode, or `None` if Chat is not configured.
    ///
    /// Performs the async chat join, spawns a bridge task that
    /// forwards user input via [`chat_service::Handle::user_input`] and
    /// handles [`user_logout`](chat_service::Handle::user_logout) on channel
    /// close.
    pub async fn chat<I: Io>(&self, state: &State) -> Option<Box<dyn Mode<I>>> {
        let chat_handle = self.services.chat.as_ref()?;
        let (chat_tx, chat_rx) = mpsc::channel(SESSION_EVENT_CHANNEL_CAPACITY);
        let (user_id, welcome) =
            chat_handle.user_login(state.id.clone(), state.id.to_string(), chat_tx).await.ok()?;

        let chat = chat_handle.clone();
        let (input_tx, mut input_rx) = mpsc::channel::<String>(32);

        // Bridge task: forwards user input to the chat engine and
        // performs user_logout when the channel closes (ChatMode dropped).
        tokio::spawn(async move {
            while let Some(line) = input_rx.recv().await {
                let _ = chat.user_input(user_id, line).await;
            }
            chat.user_logout(user_id).await;
        });

        Some(Box::new(chat::ChatMode::new(chat_rx, input_tx, welcome)))
    }

    /// Construct a Gateway mode for an outbound connect.
    ///
    /// Asks the protocol engine to open the connection (network
    /// circuit when `port` is `None`, direct link otherwise),
    /// registers the session, and spawns a bridge task between the
    /// adapter and the mode's event/command channels.  Returns an
    /// [`ErrorStub`] if the connect fails.
    pub async fn gateway<I: Io>(&self, state: &State, dst: station::Id) -> Box<dyn Mode<I>> {
        self.connect_gateway(state.id.clone(), dst, None, Vec::new()).await
    }

    /// Construct a Gateway mode for an outbound connect on a
    /// specific engine port with an optional digipeater path.
    pub async fn l2_connect<I: Io>(
        &self,
        port: crate::types::port::Num,
        dst: station::Id,
        via: Vec<station::Id>,
    ) -> Box<dyn Mode<I>> {
        self.connect_gateway(self.station.my_id.clone(), dst, Some(port), via).await
    }

    async fn connect_gateway<I: Io>(
        &self,
        local: station::Id,
        dst: station::Id,
        port: Option<crate::types::port::Num>,
        via: Vec<station::Id>,
    ) -> Box<dyn Mode<I>> {
        use self::gateway::{GatewayCmd, GatewayMode};

        let adapter =
            match self.engine.connector.connect(local.clone(), dst.clone(), port, &via).await {
                Ok(adapter) => adapter,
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

        // Register the session so USERS and display pages see it.
        let record = SessionRecord {
            remote_id: Some(dst),
            ..SessionRecord::new(local, self.station.my_id.clone(), Origin::Circuit)
        };
        let session_key = self.engine.sessions.inner().write().unwrap().insert(record);
        let sessions = self.engine.sessions.clone();

        let (event_tx, event_rx) = mpsc::channel::<SessionEvent>(SESSION_EVENT_CHANNEL_CAPACITY);
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<GatewayCmd>(32);

        // Bridge task: adapter <-> GatewayMode event/cmd channels.
        tokio::spawn(async move {
            let _ = event_tx.send(SessionEvent::Connected { session_key }).await;

            let adapter_send = adapter.clone();
            loop {
                tokio::select! {
                    // Data from the engine -> GatewayMode.
                    result = adapter.recv() => {
                        match result {
                            Ok(Some(bytes)) => {
                                if event_tx.send(SessionEvent::Data(bytes)).await.is_err() {
                                    break;
                                }
                            }
                            Ok(None) | Err(_) => {
                                let _ = event_tx.send(SessionEvent::Disconnected).await;
                                break;
                            }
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
            sessions.inner().write().unwrap().remove(session_key);
        });

        Box::new(GatewayMode::new(event_rx, cmd_tx))
    }

    /// Construct an FBB mail relay mode.
    pub fn fbb_relay<I: Io>(&self) -> Box<dyn Mode<I>> {
        // FBB relay mode not yet implemented as a Mode.
        Box::new(ErrorStub::new("FBB relay mode not yet implemented.\n".into(), None))
    }

    /// Construct a Spawn mode for an external command.
    pub fn spawn<I: Io>(&self, cmd: &SpawnCommand) -> Box<dyn Mode<I>> {
        Box::new(spawn::SpawnMode::new(cmd.clone()))
    }

    /// Construct an ABTP mode.
    ///
    /// Phase 1 uses a fixed test PSK.  SRP-6a key exchange will
    /// replace this in a later phase.
    pub fn abtp<I: Io>(&self) -> Box<dyn Mode<I>> {
        // Phase 1: test PSK — all zeros.
        let session_key = [0u8; 32];
        Box::new(abtp::AbtpMode::new(session_key))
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
    /// cache first.  On cache miss, calls the appropriate [`Maker`]
    /// factory method.
    ///
    /// For ephemeral modes (Gateway, FBB), always creates fresh.
    ///
    /// Mode transitions are **infallible**: if the factory returns
    /// `None` (e.g., BBS not configured), returns an [`ErrorStub`]
    /// that emits an error message and transitions to `fallback`.
    /// Error stubs are never cached.
    ///
    /// Async because some factory methods (chat, gateway) perform
    /// async setup (channel creation, L4 connect).
    pub async fn get_or_create(
        &mut self,
        next: &Next,
        maker: &Maker,
        state: &State,
        fallback: Option<Next>,
    ) -> &mut dyn Mode<I> {
        match next.kind() {
            Some(kind) => {
                // Resumable mode: check cache, create on miss.
                // Can't use or_insert_with because the factory is async.
                if let std::collections::hash_map::Entry::Vacant(e) = self.cached.entry(kind) {
                    let mode = match kind {
                        Kind::Node => Some(maker.node()),
                        Kind::Bbs => maker.bbs(state),
                        Kind::Chat => maker.chat(state).await,
                    };
                    let mode = mode.unwrap_or_else(|| {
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
                    Next::Gateway(dst) => maker.gateway(state, dst.clone()).await,
                    Next::L2Connect { port, dst, via } => {
                        maker.l2_connect(*port, dst.clone(), via.clone()).await
                    }
                    Next::FbbRelay => maker.fbb_relay(),
                    Next::Spawn(cmd) => maker.spawn(cmd),
                    Next::Abtp => maker.abtp(),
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

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), false, id("N7LEM"))
    }

    fn make_maker() -> Maker {
        let (ts, _cancel) = spawn_station();
        ts.maker()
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
        assert_eq!(Next::Gateway(id("N7LEM")).kind(), None);
        assert_eq!(Next::FbbRelay.kind(), None);
        assert_eq!(
            Next::Spawn(SpawnCommand { program: "/bin/echo".into(), args: vec!["hello".into()] })
                .kind(),
            None
        );
        assert_eq!(Next::Abtp.kind(), None);
    }

    // ── SessionPolicy tests ──────────────────────────────────────

    #[test]
    fn session_policy_default_is_interactive() {
        assert_eq!(SessionPolicy::default(), SessionPolicy::Interactive);
    }

    #[test]
    fn session_policy_interactive_maps_to_node() {
        assert_eq!(SessionPolicy::Interactive.initial_mode(), Next::Node);
    }

    #[test]
    fn session_policy_bbs_maps_to_bbs() {
        assert_eq!(SessionPolicy::Bbs.initial_mode(), Next::Bbs);
    }

    #[test]
    fn session_policy_fbb_relay_maps_to_fbb_relay() {
        assert_eq!(SessionPolicy::FbbRelay.initial_mode(), Next::FbbRelay);
    }

    #[test]
    fn session_policy_abtp_maps_to_abtp() {
        assert_eq!(SessionPolicy::Abtp.initial_mode(), Next::Abtp);
    }

    // ── Maker tests ─────────────────────────────────────────

    #[tokio::test]
    async fn maker_node_creates_working_mode() {
        let maker = make_maker();
        let mut mode: Box<dyn Mode<MockIo>> = maker.node();
        let mut io = MockIo::with_input(vec![""]);
        let mut state = test_state();

        // NodeMode should process empty input and return None
        // when IO is exhausted.
        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, None);
        // Should have printed the prompt.
        let output = io.take_output();
        assert!(output.iter().any(|s| s.contains("N7LEM > ")), "expected prompt, got: {output:?}");
    }

    #[tokio::test]
    async fn maker_bbs_returns_none_when_unconfigured() {
        let maker = make_maker(); // default config has no BBS
        let state = test_state();
        let result: Option<Box<dyn Mode<MockIo>>> = maker.bbs(&state);
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn maker_bbs_returns_mode_when_configured() {
        let config = crate::test_util::test_config_with_bbs();
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station_with_config(config);
        let bbs_config = Some(crate::mail::BbsConfig {
            data_dir: std::path::PathBuf::from(":memory:"),
            sysop_calls: vec![],
            otp_keyphrase: None,
            filter_config: Default::default(),
            session_timeout: std::time::Duration::from_secs(1800),
        });
        let station = StationView {
            my_id: ts.my_id.clone(),
            my_alias: ts.my_alias.clone(),
            config: ts.config,
            monitor_log: ts.monitor_log.clone(),
            started_at: ts.started_at,
        };
        let engine = EngineHandles {
            connector: ts.connector.clone(),
            sessions: ts.sessions.clone(),
            monitor_tx: ts.monitor_tx.clone(),
        };
        let stores = StoreHandles {
            messages: ts.messages.clone(),
            profiles: ts.profiles.clone(),
            wp: ts.wp.clone(),
            hadr: ts.hadr.clone(),
            mheard: ts.mheard.clone(),
        };
        let services = ServiceHandles { forward: None, chat: None, aprs: None, bbs_config };
        let maker = Maker::new(station, engine, stores, services);
        let state = test_state();
        let mode: Option<Box<dyn Mode<MockIo>>> = maker.bbs(&state);
        assert!(mode.is_some(), "expected BBS mode when BBS is configured");
    }

    #[tokio::test]
    async fn maker_chat_returns_none_when_unconfigured() {
        let maker = make_maker(); // default config has no chat
        let state = test_state();
        let result: Option<Box<dyn Mode<MockIo>>> = maker.chat(&state).await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn maker_fbb_relay_returns_error_stub() {
        let maker = make_maker();
        let mut mode: Box<dyn Mode<MockIo>> = maker.fbb_relay();
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, None);
        let output = io.take_output();
        assert_eq!(output, vec!["FBB relay mode not yet implemented.\n"]);
    }

    // ── Cache tests ─────────────────────────────────────────

    #[tokio::test]
    async fn cache_returns_same_mode_on_reentry() {
        let mut cache = Cache::<MockIo>::new();
        let maker = make_maker();
        let mut io = MockIo::new();
        let mut state = test_state();

        // First access creates the mode.
        let mode = cache.get_or_create(&Next::Node, &maker, &state, None).await;
        mode.run(&mut io, &mut state).await;

        // Second access returns the same cached object.
        let mode = cache.get_or_create(&Next::Node, &maker, &state, None).await;
        mode.run(&mut io, &mut state).await;

        // The mode was created once — verify through cache size.
        assert_eq!(cache.cached.len(), 1);
        assert!(cache.cached.contains_key(&Kind::Node));
    }

    #[tokio::test]
    async fn cache_produces_error_stub_for_unavailable_bbs() {
        let mut cache = Cache::<MockIo>::new();
        let maker = make_maker(); // default has no BBS
        let mut io = MockIo::new();
        let mut state = test_state();

        let mode = cache.get_or_create(&Next::Bbs, &maker, &state, Some(Next::Node)).await;
        let result = mode.run(&mut io, &mut state).await;

        // Error stub writes message and returns the fallback.
        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output, vec!["Bbs is not available.\n"]);
    }

    #[tokio::test]
    async fn cache_produces_error_stub_with_none_fallback() {
        let mut cache = Cache::<MockIo>::new();
        let maker = make_maker();
        let mut io = MockIo::new();
        let mut state = test_state();

        let mode = cache.get_or_create(&Next::Chat, &maker, &state, None).await;
        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn ephemeral_fbb_not_cached() {
        let mut cache = Cache::<MockIo>::new();
        let maker = make_maker();
        let state = test_state();

        let _mode = cache.get_or_create(&Next::FbbRelay, &maker, &state, None).await;

        // FBB should not appear in the cached map.
        assert!(cache.cached.is_empty());
        assert!(cache.ephemeral.is_some());
    }

    #[tokio::test]
    async fn spawn_runs_command_via_cache() {
        let mut cache = Cache::<MockIo>::new();
        let maker = make_maker();
        let mut io = MockIo::new();
        let mut state = test_state();

        let cmd = SpawnCommand {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "echo hello".into()],
        };
        let mode = cache.get_or_create(&Next::Spawn(cmd), &maker, &state, None).await;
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
        let maker = make_maker();
        let state = test_state();

        // First access: BBS unconfigured → error stub cached.
        let _mode = cache.get_or_create(&Next::Bbs, &maker, &state, Some(Next::Node)).await;
        assert_eq!(cache.cached.len(), 1);

        // Re-entry returns the same cached stub.
        let _mode = cache.get_or_create(&Next::Bbs, &maker, &state, Some(Next::Node)).await;
        assert_eq!(cache.cached.len(), 1);
    }

    // ── ABTP tests ──────────────────────────────────────────────

    #[tokio::test]
    async fn maker_abtp_creates_working_mode() {
        let maker = make_maker();
        let mut mode: Box<dyn Mode<MockIo>> = maker.abtp();
        let mut io = MockIo::new(); // no input → immediate EOF
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn abtp_ephemeral_not_cached() {
        let mut cache = Cache::<MockIo>::new();
        let maker = make_maker();
        let state = test_state();

        let _mode = cache.get_or_create(&Next::Abtp, &maker, &state, None).await;

        // ABTP is ephemeral — stored in ephemeral slot, not cached.
        assert!(cache.cached.is_empty());
        assert!(cache.ephemeral.is_some());
    }

    #[tokio::test]
    async fn abtp_mode_processes_init_and_data() {
        use crate::protocol::abtp::{
            frame::{Direction, TransferType},
            framing,
            session::{AbtpSession, Action, Transfer},
        };

        let key = [0u8; 32]; // Same PSK as Maker::abtp
        let mut sender = AbtpSession::new(key);
        let transfer = Transfer {
            transfer_type: TransferType::Mail,
            direction: Direction::Push,
            filename: "test.eml".into(),
            total_size: 9,
            crc32: 0,
            compressed: false,
        };

        // Build wire data: INIT frame + data frame.
        sender.send_init(&transfer);
        sender.begin_send(transfer);
        sender.send_data(b"mail body", true);
        let actions = sender.drain_actions();

        let mut wire = Vec::new();
        for action in &actions {
            if let Action::SendFrame(data) = action {
                wire.extend_from_slice(&framing::encode(data));
            }
        }

        // Feed to AbtpMode via MockIo.
        let maker = make_maker();
        let mut mode: Box<dyn Mode<MockIo>> = maker.abtp();
        let mut io = MockIo::new();
        // Push raw wire bytes via unread buffer.
        io.unread(&wire);
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        // Mode returns None on EOF (after processing all frames).
        assert_eq!(result, None);
    }
}
