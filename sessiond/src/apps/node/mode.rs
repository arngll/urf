// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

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

use super::{
    CommandParser, CommandStack, Response, TextUi, base_parser, engine_parser, port_parser,
    service_parsers,
};

// ── Factory ─────────────────────────────────────────────────────────

/// Build the node-mode factory for the
/// [`AppModes`](crate::apps::session::mode::AppModes) registry.
///
/// Node is the mandatory baseline mode; the factory always succeeds.
/// The parser stack is assembled per session.  Engine-backed command
/// families (LINKS, IP, AGW, AXIP) return with the
/// protocol engine — their parsers are simply not on the stack until
/// a backend is attached.  Config-gated parsers (mail, chat, APRS)
/// are added only when their subsystem is configured.
pub(crate) fn factory<I: Io>(
    station: &StationView,
    engine: &EngineHandles,
    stores: &StoreHandles,
    services: &ServiceHandles,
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

    Box::new(move |_state| -> AppModeFuture<I> {
        let base = base_parser::BaseParser::new(
            station.my_id.clone(),
            station.my_alias.clone(),
            station.config,
            station.monitor_log.clone(),
            station.started_at,
            engine.sessions.view(),
            mheard.clone(),
        );

        let mut parsers: Vec<Box<dyn CommandParser>> = vec![
            // Port/heard-stations — PORTS renders the engine's port
            // set (empty while unattached); MHEARD reads the store.
            Box::new(port_parser::PortParser::new(engine.connector.clone(), mheard.clone())),
            Box::new(engine_parser::EngineParser::new(engine.connector.clone())),
            // WP — always present (WP store is always available).
            Box::new(service_parsers::WpParser::new(station.my_id.clone(), wp.clone())),
            // CMS/FLMSG stubs — always present.
            Box::new(service_parsers::CmsParser),
        ];

        if mail_configured {
            parsers.push(Box::new(service_parsers::MailParser));
        }
        if chat_configured {
            parsers.push(Box::new(service_parsers::ChatParser));
        }
        if let Some(ref aprs) = aprs {
            parsers.push(Box::new(service_parsers::AprsParser::new(aprs.clone())));
        }

        // Base parser — always last (handles unknown commands).
        parsers.push(Box::new(base));

        let ui = TextUi::new(
            station.config,
            hadr.clone(),
            engine.monitor_tx.clone(),
            forward.clone(),
            CommandStack::new(parsers),
        );
        Box::pin(async move { Some(Box::new(NodeMode::new(ui)) as Box<dyn Mode<I>>) })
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
}

impl NodeMode {
    /// Create a new node mode wrapping the given text UI.
    fn new(ui: TextUi) -> Self {
        Self { ui }
    }

    /// Read a line with idle-timeout enforcement.
    async fn read_line<I: Io>(io: &mut I, state: &State) -> Result<String, Error> {
        let deadline = state.remaining_idle_time();
        match tokio::time::timeout(deadline, io.read_line()).await {
            Ok(result) => result,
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
    async fn command_loop<I: Io>(&mut self, io: &mut I, state: &mut State) -> Option<Next> {
        loop {
            let line = match Self::read_line(io, state).await {
                Ok(l) => l,
                Err(e) => {
                    log::debug!("node command_loop: read_line error: {e} → None");
                    return None;
                }
            };
            state.touch();

            let responses = self.ui.process_line(&line, state).await;
            for resp in responses {
                match resp {
                    Response::Output(text) => {
                        if io.send(&text).await.is_err() {
                            return None;
                        }
                    }
                    Response::Prompt => {
                        if io.send(&state.prompt()).await.is_err() {
                            return None;
                        }
                    }
                    Response::Disconnect => {
                        let _ = io.send("73 de ubpq\n").await;
                        return None;
                    }
                    Response::Transition(next) => return Some(next),
                }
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
        Box::pin(self.command_loop(io, state))
    }

    fn suspend(&mut self, _io: &mut I) {
        // Node mode is line-oriented — no unconsumed bytes to push back.
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::session::mock_io::MockIo;
    use crate::apps::test_helpers::spawn_station;
    use crate::types::station;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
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
