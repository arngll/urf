// SPDX-License-Identifier: MIT

//! Node command session mode.
//!
//! Design: [session-modes](/docs/design/session-modes.md),
//! [session-daemon](/docs/design/session-daemon.md)
//!
//! [`NodeMode`] wraps a [`TextUi`] and implements [`Mode`] for
//! interactive node command sessions — the default mode entered on
//! connection.  The mode's job is purely the IO loop: read a line,
//! call `process_line`, iterate the response vector, send each to IO.
//!
//! The adapter and its [`factory`] live with the node application;
//! the session machinery reaches them only through the
//! [`AppModes`](crate::apps::session::mode::AppModes) registry.

use std::future::Future;
use std::pin::Pin;

use crate::apps::session::mode::{
    AppModeFactory, AppModeFuture, EngineHandles, Mode, Next, StationView,
};
use crate::apps::session::{Error, Io, State};
use crate::apps::{ServiceHandles, StoreHandles};

use super::definitions_parser::DefinitionsParser;
use super::node_commands::{NodeCommands, NodeHandles};
use super::service_commands::{
    AprsCommands, ChatCommands, CmsCommands, MailCommands, WpCommands, WpHandles,
};
use super::station_commands::{StationCommands, StationHandles};
use super::{
    CommandParser, CommandStack, Response, TextUi, node_commands, service_commands,
    station_commands,
    text_ui::{Collect, Collected},
};
use crate::apps::command::definitions::Definitions;

// ── Factory ─────────────────────────────────────────────────────────

/// Build the node-mode factory for the
/// [`AppModes`](crate::apps::session::mode::AppModes) registry.
///
/// Node is the mandatory baseline mode; the factory always succeeds.
/// The parser stack is assembled per session.  Engine-backed command
/// families (IP, AGW, AXIP) return with the
/// protocol engine — their parsers are simply not on the stack until
/// a backend is attached.  Config-gated parsers (mail, chat, APRS)
/// are added only when their subsystem is configured.
pub(crate) fn factory<I: Io>(
    station: &StationView,
    engine: &EngineHandles,
    stores: &StoreHandles,
    services: &ServiceHandles,
    auth: &crate::apps::auth::AuthService,
) -> AppModeFactory<I> {
    let station = station.clone();
    let engine = engine.clone();
    let mheard = stores.mheard.clone();
    let wp = stores.wp.clone();
    let hadr = stores.hadr.clone();
    let forward = services.forward.clone();
    let aprs = services.aprs.clone();
    let mail_configured = services.bbs_config.is_some();
    let chat_configured = services.chat.is_some();
    let auth = auth.clone();

    Box::new(move |_state| -> AppModeFuture<I> {
        let parse = |kdl: &str| {
            Definitions::parse(kdl).expect("the node's definitions are checked by their tests")
        };
        let node = DefinitionsParser::<NodeCommands>::new(
            parse(node_commands::DEFINITIONS),
            NodeHandles {
                connector: engine.connector.clone(),
                my_id: station.my_id.clone(),
                my_alias: station.my_alias.clone(),
                config: station.config,
                monitor_log: station.monitor_log.clone(),
                started_at: station.started_at,
                sessions: engine.sessions.view(),
                mheard: mheard.clone(),
            },
        )
        .expect("node.kdl binds NodeCommands");
        let station_tables = DefinitionsParser::<StationCommands>::new(
            parse(station_commands::DEFINITIONS),
            StationHandles { connector: engine.connector.clone(), mheard: mheard.clone() },
        )
        .expect("station.kdl binds StationCommands");
        let wp = DefinitionsParser::<WpCommands>::new(
            parse(service_commands::WP),
            WpHandles { my_id: station.my_id.clone(), wp: wp.clone() },
        )
        .expect("wp.kdl binds WpCommands");
        let cms = DefinitionsParser::<CmsCommands>::new(parse(service_commands::CMS), ())
            .expect("cms.kdl binds CmsCommands");

        let mut parsers: Vec<Box<dyn CommandParser>> =
            vec![Box::new(station_tables), Box::new(wp), Box::new(cms)];

        if mail_configured {
            parsers.push(Box::new(
                DefinitionsParser::<MailCommands>::new(parse(service_commands::MAIL), ())
                    .expect("mail.kdl binds MailCommands"),
            ));
        }
        if chat_configured {
            parsers.push(Box::new(
                DefinitionsParser::<ChatCommands>::new(parse(service_commands::CHAT), ())
                    .expect("chat.kdl binds ChatCommands"),
            ));
        }
        if let Some(ref aprs) = aprs {
            parsers.push(Box::new(
                DefinitionsParser::<AprsCommands>::new(parse(service_commands::APRS), aprs.clone())
                    .expect("aprs.kdl binds AprsCommands"),
            ));
        }

        parsers.push(Box::new(node));

        let ui = TextUi::new(
            station.config,
            auth.clone(),
            hadr.clone(),
            engine.monitor_tx.clone(),
            forward.clone(),
            CommandStack::new(parsers),
        );
        let ctext = station.config.station.ctext.clone();
        Box::pin(async move { Some(Box::new(NodeMode::new(ui, ctext)) as Box<dyn Mode<I>>) })
    })
}

// ── NodeMode ─────────────────────────────────────────────────────────

/// Node command session mode.
///
/// The default mode entered on connection.  Owns a [`TextUi`]
/// and dispatches lexed tokens through the text UI's sans-IO parser.
/// Cached by the session across mode transitions — re-entering Node
/// resumes with all state intact.
struct NodeMode {
    /// The text UI wrapping the composable command stack.
    ui: TextUi,
    ctext: String,
    /// Whether a run has happened: the first greets with the connect
    /// text before the prompt, and every return shows the prompt alone.
    resumed: bool,
}

impl NodeMode {
    /// Create a new node mode wrapping the given text UI.
    fn new(ui: TextUi, ctext: String) -> Self {
        Self { ui, ctext, resumed: false }
    }

    /// Read a line with idle-timeout enforcement.
    async fn read_line<I: Io>(io: &mut I, state: &State) -> Result<String, Error> {
        let deadline = state.remaining_idle_time();
        match tokio::time::timeout(deadline, io.read_line()).await {
            Ok(result) => result.map(|line| String::from_utf8_lossy(&line).into_owned()),
            Err(_elapsed) => {
                let _ = io.send("Timeout\n").await;
                Err(Error::IdleTimeout)
            }
        }
    }

    /// The interactive node command loop.
    ///
    /// Reads lines, dispatches through the text UI, and sends
    /// responses to IO.  Returns `Some(Next)` for mode transitions
    /// or `None` to end the session.
    async fn say<I: Io>(io: &mut I, responses: Vec<Response>) -> Result<(), Option<Next>> {
        for resp in responses {
            match resp {
                Response::Output(text) => {
                    if io.send(&text).await.is_err() {
                        return Err(None);
                    }
                }
                Response::Disconnect => {
                    let _ = io.send("73 de noded\n").await;
                    return Err(None);
                }
                Response::Transition(next) => return Err(Some(next)),
            }
        }
        Ok(())
    }

    async fn next_line<I: Io>(io: &mut I, state: &mut State) -> Option<String> {
        match Self::read_line(io, state).await {
            Ok(line) => {
                state.touch();
                Some(line)
            }
            Err(e) => {
                log::debug!("node command_loop: read_line error: {e} → None");
                None
            }
        }
    }

    async fn command_loop<I: Io>(&mut self, io: &mut I, state: &mut State) -> Option<Next> {
        loop {
            if io.send(&state.prompt()).await.is_err() {
                return None;
            }
            let line = Self::next_line(io, state).await?;

            let responses = self.ui.process_line(&line, state).await;
            if let Err(transition) = Self::say(io, responses).await {
                return transition;
            }
            if let Some(collect) = self.ui.to_collect() {
                let collected = match collect {
                    Collect::Proof(token) => self.prove(io, state, token).await,
                    Collect::Definition(definition) => self.define(io, state, *definition).await,
                };
                if let Err(transition) = collected {
                    return transition;
                }
            }
        }
    }

    async fn prove<I: Io>(
        &mut self,
        io: &mut I,
        state: &mut State,
        token: crate::identity::Token,
    ) -> Result<(), Option<Next>> {
        let Some(line) = Self::next_line(io, state).await else { return Err(None) };
        let said = self.ui.proving(&line, state, token).await;
        Self::say(io, said).await
    }

    async fn define<I: Io>(
        &mut self,
        io: &mut I,
        state: &mut State,
        mut definition: crate::apps::command::macros::Definition,
    ) -> Result<(), Option<Next>> {
        loop {
            let Some(line) = Self::next_line(io, state).await else { return Err(None) };
            match self.ui.defining(&mut definition, line.trim()) {
                Collected::More => {}
                Collected::Said(said) => Self::say(io, said).await?,
                Collected::Done(said) => return Self::say(io, said).await,
            }
        }
    }
}

// ── Mode implementation ──────────────────────────────────────────────

impl<I: Io> Mode<I> for NodeMode {
    fn run<'a>(
        &'a mut self,
        io: &'a mut I,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(async move {
            let greeting = !std::mem::replace(&mut self.resumed, true);
            if greeting && !self.ctext.is_empty() && io.send(&self.ctext).await.is_err() {
                return None;
            }
            self.command_loop(io, state).await
        })
    }

    fn suspend(&mut self, _io: &mut I) {
        // Node mode is line-oriented — no unconsumed bytes to push back.
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::session::Proven;
    use crate::apps::session::mock_io::MockIo;
    use crate::apps::test_helpers::spawn_station;
    use crate::types::station;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), Proven::nothing(), id)
    }

    #[tokio::test]
    async fn entering_the_node_greets_with_the_connect_text_and_returning_prompts() {
        let mut config = crate::test_util::test_config();
        config.station.ctext = "Welcome to N7LEM\n".into();
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station_with_config(config);
        let services = ServiceHandles { forward: None, chat: None, aprs: None, bbs_config: None };
        let make = factory::<MockIo>(
            &ts.station_view(),
            &ts.engine_handles(),
            &ts.store_handles(),
            &services,
            &ts.auth,
        );
        let mut state = test_state();
        let mut mode = make(&state).await.expect("node factory always succeeds");

        let mut io = MockIo::with_input(vec!["c 1 VK2DOT"]);
        let left = mode.run(&mut io, &mut state).await;
        assert!(matches!(left, Some(Next::Call(_))), "{left:?}");
        assert_eq!(
            io.take_output(),
            ["Welcome to N7LEM\n", "N7LEM > ", "Connecting to VK2DOT on port vhf0...\n"]
        );

        let mut io = MockIo::with_input(vec!["c 1 VK2DOT"]);
        mode.run(&mut io, &mut state).await;
        assert_eq!(io.take_output(), ["N7LEM > ", "Connecting to VK2DOT on port vhf0...\n"]);
    }

    #[tokio::test]
    async fn factory_creates_working_mode() {
        let (ts, _cancel) = spawn_station();
        let services = ServiceHandles { forward: None, chat: None, aprs: None, bbs_config: None };
        let make = factory::<MockIo>(
            &ts.station_view(),
            &ts.engine_handles(),
            &ts.store_handles(),
            &services,
            &ts.auth,
        );

        let mut state = test_state();
        let mut mode = make(&state).await.expect("node factory always succeeds");
        let mut io = MockIo::with_input(vec![""]);

        // NodeMode should process empty input and return None
        // when IO is exhausted.
        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, None);
        // Should have printed the prompt.
        let output = io.take_output();
        assert!(output.iter().any(|s| s.contains("N7LEM > ")), "expected prompt, got: {output:?}");
    }
}
