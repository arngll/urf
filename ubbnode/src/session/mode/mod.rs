// SPDX-License-Identifier: ISC

//! Session operating modes.
//!
//! Design: [session-modes](/docs/ubbnode/design/session-modes.md)
//!
//! A session runs one [`Mode`] at a time.  Each mode has its own command
//! loop, parser, controller and persistent state.  A mode returns
//! [`Option<Leave>`] to request a transition, and `None` ends the session.
//!
//! Resumable modes (Node, BBS, Chat, CONVERS) are kept in a [`Cache`], so
//! that re-entering one resumes it with all its state intact.  Ephemeral
//! modes (Gateway, FBB, ABTP, DIDADIT) are created each time.
//!
//! Resumable modes belong to the applications: the program builds an
//! [`AppModes`] registry of factories and gives it to the session.
//! Ephemeral modes are built by [`Maker`].
//!
//! A transition cannot fail.  If no factory is registered for a kind, or
//! the factory returns `Err` (e.g. because chat could not be joined),
//! [`Cache::get_or_create`] returns an [`ErrorStub`], which sends an error
//! message and goes back.

mod abtp;
pub(crate) mod chat;
#[cfg(test)]
pub(crate) mod conference_tests;
pub(crate) mod convers;
pub(crate) mod didadit;
mod fbb_relay;
pub(crate) mod gateway;
mod relay;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use std::sync::Arc;

use jiff::Timestamp;
use tokio::sync::broadcast;
use urf::mail::fbb::sid::SidFlags;
use urf::monitor::MonitorLog;
use urf::transport::Endpoint;
use urf::types::station;

use super::State;
use async_trait::async_trait;
use bytes::Bytes;
use urf::circuit;
use urf::mail::forward::session::Link;
use urf::tty;
use urf::tty::Tty;
use urf::types::circuit::Close;
use urf::types::circuit::Received;

/// Adapts a session's [`Tty`] to a [`Link`].
///
/// Input is read raw, because the protocol state machine splits it into
/// lines itself.  A forwarding partner is not a terminal: its bytes must
/// not be echoed, and a 0x15 or 0x17 inside a binary block is data, not an
/// editing character, so none of the TTY's cooked processing may be applied
/// to them.  `read_raw_bytes` puts the TTY in raw mode on its first call
/// and returns whatever the line codec still held.
pub(super) struct Bridge<'a> {
    tty: &'a mut Tty,
}

impl<'a> Bridge<'a> {
    pub(super) fn new(tty: &'a mut Tty) -> Self {
        Self { tty }
    }
}

impl Link for Bridge<'_> {
    async fn recv(&mut self) -> Result<Received, circuit::Error> {
        let mut chunk = [0u8; 4096];
        match self.tty.read_raw_bytes(&mut chunk).await {
            Ok(0) | Err(tty::Error::Disconnected) => Ok(Received::Closed(Close::normal())),
            Ok(n) => Ok(Received::Data(Bytes::copy_from_slice(&chunk[..n]))),
            Err(e) => {
                log::warn!("reading the session: {e}");
                Err(circuit::Error::Disconnected)
            }
        }
    }

    async fn send(&mut self, data: Bytes) -> Result<(), circuit::Error> {
        self.tty.send_raw(&data).await.map_err(|_| circuit::Error::Disconnected)
    }

    async fn close(&mut self) {}
}

/// Which mode to transition to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Next {
    /// Interactive node command mode.
    Node,
    /// Bulletin board system.
    Bbs,
    /// Chat mode.
    Chat,
    /// The CONVERS conference.
    Convers,
    ConversAddress,
    /// An outbound call, over whichever protocol the endpoint names.
    Call(Endpoint),
    /// FBB mail forwarding.
    FbbRelay {
        ours: SidFlags,
        theirs: SidFlags,
    },
    /// Authenticated Block Transfer Protocol session.
    Abtp,
    Didadit(didadit::Transfer),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Leave {
    To(Next),
    Back,
}

impl Next {
    pub(crate) fn doing(&self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Bbs => "BBS",
            Self::Chat => "chat",
            Self::Convers | Self::ConversAddress => "convers",
            Self::Abtp => "ABTP",
            Self::Didadit(_) => "DIDADIT",
            Self::FbbRelay { .. } => "FBB",
            Self::Call(_) => "call",
        }
    }
}

/// Cache key for resumable modes: a [`Next`] without its parameters.
/// Ephemeral modes are never cached and have no `Kind`.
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

pub(crate) fn unavailable(kind: Kind) -> impl FnOnce(urf::station::Error) -> String {
    move |e| {
        log::warn!("{kind}: {e}");
        format!("{kind} is not available.\n")
    }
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
            Self::Call(_) | Self::FbbRelay { .. } | Self::Abtp | Self::Didadit(_) => None,
        }
    }
}

/// A session operating mode.
///
/// Each mode has its own command loop, parsing, dispatch and persistent
/// state.  The session caches resumable modes and resumes them on re-entry.
///
/// Modes are used as `Box<dyn Mode>`, so async_trait boxes the future that
/// `run` returns.  `suspend` is synchronous and needs no box.
#[async_trait]
pub(crate) trait Mode: Send {
    /// Run this mode until it decides to transition.
    ///
    /// Returns `Some(Leave)` to switch modes or go back, or `None` to disconnect.
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave>;

    /// Called by the session after `run` returns `Some`.
    ///
    /// Implementations push unconsumed bytes back with `tty.unread()`,
    /// release resources, and so on.
    ///
    /// There is no default, so that a new mode which needs to clean up does
    /// not silently inherit an empty implementation.
    fn suspend(&mut self, tty: &mut Tty);
}

/// A mode that sends an error message and goes back.
///
/// [`Cache::get_or_create`] returns one when no [`AppModes`] factory is
/// registered for a kind, when the factory returns `Err`, or when an
/// ephemeral mode cannot be built (e.g. because a connect was refused).
pub(crate) struct ErrorStub {
    /// The error message to send to the user.
    message: String,
}

impl ErrorStub {
    /// Create an error stub that will emit `message` and go back.
    pub(crate) fn new(message: String) -> Self {
        Self { message }
    }
}

#[async_trait]
impl Mode for ErrorStub {
    async fn run(&mut self, tty: &mut Tty, _state: &mut State) -> Option<Leave> {
        let _ = tty.send(&self.message).await;
        Some(Leave::Back)
    }

    fn suspend(&mut self, _tty: &mut Tty) {}
}

pub(crate) struct HangUp;

#[async_trait]
impl Mode for HangUp {
    async fn run(&mut self, _tty: &mut Tty, _state: &mut State) -> Option<Leave> {
        None
    }

    fn suspend(&mut self, _tty: &mut Tty) {}
}

/// The boxed future returned by an [`AppModeFactory`].
pub(crate) type AppModeFuture = Pin<Box<dyn Future<Output = Result<Box<dyn Mode>, String>> + Send>>;

/// A factory for an application's resumable mode.
///
/// It takes the session's [`State`] and returns the mode, or an `Err` with
/// a message for the user if the application cannot provide it.  It is
/// async because chat and CONVERS join a conference first.
pub(crate) type AppModeFactory = Box<dyn Fn(&State) -> AppModeFuture + Send + Sync>;

/// Registry of application mode factories, keyed by [`Kind`].
///
/// Design: [session-daemon](/docs/stationd/design/session-daemon.md)
///
/// The program builds the registry at startup and gives it to the
/// [`Session`](super::Session), which uses it to create resumable modes
/// without knowing which applications exist.  A kind with no factory gives
/// an [`ErrorStub`], as does a factory that returns `Err`.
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
    /// Returns `Err` with a message for the user when no factory is
    /// registered or the factory fails.
    pub(crate) async fn create(&self, kind: Kind, state: &State) -> Result<Box<dyn Mode>, String> {
        let Some(factory) = self.factories.get(&kind) else {
            return Err(format!("{kind} is not available.\n"));
        };
        factory(state).await
    }
}

// ── Maker sub-structs ────────────────────────────────────────
//
// Design: [maker-decomposition](/docs/ubbnode/design/maker-decomposition.md)

/// The station's identity and configuration, its monitor log, and when it
/// started.  It is cheap to clone.
#[derive(Clone)]
pub struct StationView {
    pub my_id: station::Id,
    pub my_alias: Option<urf::types::netrom::Alias>,
    pub config: Arc<urf::config::Config>,
    pub monitor_log: MonitorLog,
    pub started_at: Timestamp,
}

/// Handles to packetd and shared session state.
#[derive(Clone)]
pub struct Handles {
    /// The interface to packetd.
    pub packet: Arc<urf::packetd::Protocol>,
    pub sessions: Option<urf::station::sessions::Sessions>,
    /// Monitor frame broadcast.
    pub monitor_tx: broadcast::Sender<urf::wire::monitor::Event>,
    pub capture: urf::monitor::Capture,
    pub calls: Option<urf::station::call::Calls>,
}

/// Optional service handles — present when the service is configured.
#[derive(Clone, Default)]
pub struct ServiceHandles {
    pub forward: Option<urf::mail::forward::Handle>,
    pub conferences: Option<urf::station::conference::Conferences>,
    pub aprs: Option<urf::aprs::client::Client>,
    pub bbs_config: Option<urf::mail::BbsConfig>,
}

impl ServiceHandles {
    /// The forward task and the BBS configuration, when both are there:
    /// a BBS that cannot route what it is given would swallow mail.
    pub(crate) fn bbs(&self) -> Option<(urf::mail::forward::Handle, urf::mail::BbsConfig)> {
        self.forward.clone().zip(self.bbs_config.clone())
    }

    pub(crate) fn chat(
        &self,
        config: &urf::config::Config,
    ) -> Option<urf::station::conference::Conferences> {
        config.services.as_ref()?.chat.as_ref()?;
        self.conferences.clone()
    }

    pub(crate) fn convers(
        &self,
        config: &urf::config::Config,
    ) -> Option<urf::station::conference::Conferences> {
        config.services.as_ref()?.convers.as_ref()?;
        self.conferences.clone()
    }
}

/// Builds the ephemeral session modes.
///
/// Design: [maker-decomposition](/docs/ubbnode/design/maker-decomposition.md)
///
/// Application modes are built through [`AppModes`] instead.  A `Maker` is
/// cheap to clone.
#[derive(Clone)]
pub struct Maker {
    handles: Handles,
    /// The stores and the forward task, which are needed to receive mail
    /// from a partner.  `None` if mail is not configured.
    mail: Option<MailHandles>,
}

/// What a mail session needs from the station.
#[derive(Clone)]
pub struct MailHandles {
    pub clock: urf::types::time::Clock,
    pub messages: urf::store::message::Handle,
    pub profiles: urf::store::profile::Handle,
    pub forward: urf::mail::forward::Handle,
    pub identity: urf::identity::Local,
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
    /// Create a `Maker` for a station that does not handle mail.
    #[cfg(test)]
    pub(crate) fn new(handles: Handles) -> Self {
        Self { handles, mail: None }
    }

    /// Create a `Maker` for a station that handles mail.
    pub fn with_mail(handles: Handles, mail: MailHandles) -> Self {
        Self { handles, mail: Some(mail) }
    }

    /// Build a Gateway mode for an outbound connect.
    ///
    /// Asks stationd to place the call.  Returns an [`ErrorStub`] if the
    /// call fails or the user interrupts it.
    pub(crate) async fn gateway(&self, endpoint: Endpoint, tty: &mut Tty) -> Box<dyn Mode> {
        use self::gateway::GatewayMode;

        let Some(calls) = &self.handles.calls else {
            return Box::new(ErrorStub::new("No station socket\n".into()));
        };
        let connecting = calls.connect(endpoint);
        let mut typed = Vec::new();
        tty.set_mode(urf::tty::Mode::Raw);
        let answered = tokio::select! {
            biased;
            answer = connecting => Some(answer),
            () = wait_for_interrupt(tty, &mut typed) => None,
        };
        tty.set_mode(urf::tty::Mode::Cooked);
        tty.unread(&typed);
        let Some(answered) = answered else {
            return Box::new(ErrorStub::new("Connect canceled\n".into()));
        };
        let established = match answered {
            Ok(placed) => placed.established,
            Err(refused) => {
                return Box::new(ErrorStub::new(format!("Connect failed: {refused}\n")));
            }
        };
        Box::new(GatewayMode::new(established.circuit))
    }

    /// Build an FBB relay mode for a station offering us mail.
    ///
    /// The BBS switches to this mode when the first line a caller sends is
    /// a SID, which is how a forwarding partner announces itself.  The SIDs
    /// have already been exchanged by then.
    pub(crate) fn fbb_relay(&self, ours: SidFlags, theirs: SidFlags) -> Box<dyn Mode> {
        match &self.mail {
            Some(mail) => Box::new(fbb_relay::FbbRelayMode::new(mail.clone(), ours, theirs)),
            None => Box::new(ErrorStub::new("Mail is not configured here.\n".into())),
        }
    }

    pub(crate) fn didadit(&self, transfer: didadit::Transfer, state: &State) -> Box<dyn Mode> {
        let Some(mail) = &self.mail else {
            log::warn!("DIDADIT from {}: mail is not configured here", state.id);
            return Box::new(HangUp);
        };
        Box::new(didadit::DidaditMode::new(mail.clone(), transfer))
    }

    pub(crate) async fn abtp(&self, state: &State) -> Box<dyn Mode> {
        let Some(mail) = &self.mail else {
            log::warn!("ABTP from {}: mail is not configured here", state.id);
            return Box::new(HangUp);
        };
        match mail.forward.is_partner(&state.id).await {
            Ok(true) => Box::new(abtp::AbtpMode::new(mail.clone())),
            Ok(false) => {
                log::warn!("ABTP from {}: no partner block names it", state.id);
                Box::new(HangUp)
            }
            Err(e) => {
                log::warn!("ABTP from {}: {e}", state.id);
                Box::new(HangUp)
            }
        }
    }
}

/// Cache of resumable mode objects.
///
/// A resumable mode is created on first entry, and later entries resume it
/// with all its state intact.  Ephemeral modes are created each time, in a
/// separate slot.
#[derive(Default)]
pub(crate) struct Cache {
    /// Cached resumable modes, keyed by [`Kind`].
    cached: HashMap<Kind, Box<dyn Mode>>,
    /// The current ephemeral mode, which the next one overwrites.
    ephemeral: Option<Box<dyn Mode>>,
}

impl Cache {
    /// Create an empty mode cache.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Get an existing cached mode or create a new one.
    ///
    /// A resumable mode (one with a [`Kind`]) is taken from the cache, or
    /// created through the [`AppModes`] registry if it is not there.  An
    /// ephemeral mode is always created, by the [`Maker`].
    ///
    /// This cannot fail.  If no factory is registered or the factory
    /// returns `Err`, the result is an [`ErrorStub`], which sends an error
    /// message and goes back.
    pub(crate) async fn get_or_create(
        &mut self,
        next: &Next,
        maker: &Maker,
        app_modes: &AppModes,
        state: &State,
        tty: &mut Tty,
    ) -> &mut dyn Mode {
        let kind = match next {
            Next::Node => Kind::Node,
            Next::Bbs => Kind::Bbs,
            Next::Chat => Kind::Chat,
            Next::Convers => Kind::Convers,
            Next::ConversAddress => Kind::ConversAddress,
            Next::Call(endpoint) => {
                return self.ephemeral(maker.gateway(endpoint.clone(), tty).await);
            }
            Next::FbbRelay { ours, theirs } => {
                return self.ephemeral(maker.fbb_relay(*ours, *theirs));
            }
            Next::Abtp => return self.ephemeral(maker.abtp(state).await),
            Next::Didadit(transfer) => {
                return self.ephemeral(maker.didadit(transfer.clone(), state));
            }
        };
        // The factory is async, so this can't use or_insert_with.
        if let std::collections::hash_map::Entry::Vacant(e) = self.cached.entry(kind) {
            match app_modes.create(kind, state).await {
                Ok(mode) => {
                    e.insert(mode);
                }
                Err(told) => {
                    return &mut **self.ephemeral.insert(Box::new(ErrorStub::new(told)));
                }
            }
        }
        &mut **self.cached.get_mut(&kind).expect("just inserted or present")
    }

    fn ephemeral(&mut self, mode: Box<dyn Mode>) -> &mut dyn Mode {
        &mut **self.ephemeral.insert(mode)
    }
}

/// Whether a line a caller typed asks to go back: `/B` or
/// `/BYE`, in any case.
pub(crate) fn is_bye(line: &str) -> bool {
    let line = line.trim();
    line.eq_ignore_ascii_case("/B") || line.eq_ignore_ascii_case("/BYE")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Proven;
    use crate::session::mock_io::MockIo;
    use crate::test_util::spawn_station;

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
    async fn error_stub_writes_message_and_goes_back() {
        let mut stub = ErrorStub::new("BBS is not available.\n".into());
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = stub.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Leave::Back));
        assert_eq!(io.take_output().await, vec!["BBS is not available.\n"]);
    }

    #[test]
    fn next_kind_resumable() {
        assert_eq!(Next::Node.kind(), Some(Kind::Node));
        assert_eq!(Next::Bbs.kind(), Some(Kind::Bbs));
        assert_eq!(Next::Chat.kind(), Some(Kind::Chat));
    }

    #[test]
    fn what_a_session_is_doing_is_the_mode_it_is_entering() {
        let said = |next: Next| next.doing();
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
        assert_eq!(Next::Abtp.kind(), None);
    }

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
                Box::pin(async { Ok(Box::new(ErrorStub::new("stub\n".into())) as Box<dyn Mode>) })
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

    /// A station with no mail configured has no relay, and tells the caller
    /// so.
    #[tokio::test]
    async fn maker_fbb_relay_without_mail_says_so_and_returns_to_the_node() {
        let (maker, _modes) = make_station();
        let mut mode: Box<dyn Mode> = maker.fbb_relay(SidFlags::default(), SidFlags::default());
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Leave::Back));
        let output = io.take_output().await;
        assert_eq!(output, vec!["Mail is not configured here.\n"]);
    }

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
        let mode =
            cache.get_or_create(&Next::Node, &maker, &modes, &state, MockIo::new().tty()).await;
        mode.run(io.tty(), &mut state).await;

        // Second access returns the same cached object.
        let mode =
            cache.get_or_create(&Next::Node, &maker, &modes, &state, MockIo::new().tty()).await;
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

        let mode =
            cache.get_or_create(&Next::Bbs, &maker, &modes, &state, MockIo::new().tty()).await;
        let result = mode.run(io.tty(), &mut state).await;

        // Error stub writes message and goes back.
        assert_eq!(result, Some(Leave::Back));
        let output = io.take_output().await;
        assert_eq!(output, vec!["BBS is not available.\n"]);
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
                MockIo::new().tty(),
            )
            .await;

        // FBB should not appear in the cached map.
        assert!(cache.cached.is_empty());
        assert!(cache.ephemeral.is_some());
    }

    #[tokio::test]
    async fn an_error_stub_is_not_cached() {
        let mut cache = Cache::new();
        let (maker, modes) = make_station();
        let state = test_state();

        let _mode =
            cache.get_or_create(&Next::Bbs, &maker, &modes, &state, MockIo::new().tty()).await;
        assert_eq!(cache.cached.len(), 0);

        let _mode =
            cache.get_or_create(&Next::Bbs, &maker, &modes, &state, MockIo::new().tty()).await;
        assert_eq!(cache.cached.len(), 0);
    }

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

        let _mode =
            cache.get_or_create(&Next::Abtp, &maker, &modes, &state, MockIo::new().tty()).await;

        // ABTP is ephemeral — stored in ephemeral slot, not cached.
        assert!(cache.cached.is_empty());
        assert!(cache.ephemeral.is_some());
    }

    #[tokio::test]
    async fn abtp_from_a_caller_with_no_partner_block_ends_the_session() {
        let (ts, _cancel) = spawn_station();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let asked = tokio::spawn(async move {
            let mut asked = Vec::new();
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    urf::mail::forward::Command::IsPartner { remote, reply } => {
                        asked.push(remote.to_string());
                        let _ = reply.send(false);
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            asked
        });
        let maker = Maker::with_mail(
            ts.handles(),
            MailHandles {
                clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
                messages: ts.stores.messages.clone(),
                profiles: ts.stores.profiles.clone(),
                forward: urf::mail::forward::Handle::new(tx),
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
