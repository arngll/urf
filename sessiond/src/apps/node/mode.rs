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

use std::sync::Arc;

use crate::apps::session::State;
use crate::apps::session::mode::{
    AppModeFactory, AppModeFuture, EngineHandles, Mode, Next, StationView,
};
use crate::apps::tty::Tty;
use crate::apps::{ServiceHandles, StoreHandles};
use crate::core::monitor::MonitorFrame;
use crate::core::transport::Connector;

use super::definitions_parser::DefinitionsParser;
use super::node_commands::{NodeCommands, NodeHandles};
use super::service_commands::{
    AprsCommands, ChatCommands, CmsCommands, ConversCommands, MailCommands, WpCommands, WpHandles,
};
use super::station_commands::{StationCommands, StationHandles};
use super::sysop_commands::SysopHandles;
use super::{
    CommandParser, CommandStack, Response, TextUi, node_commands, service_commands,
    station_commands,
    text_ui::{Collect, Collected},
};
use async_trait::async_trait;
use tokio::sync::broadcast;

// ── Factory ─────────────────────────────────────────────────────────

/// Build the node-mode factory for the
/// [`AppModes`](crate::apps::session::mode::AppModes) registry.
///
/// Node is the mandatory baseline mode; the factory always succeeds.
/// The parser stack is assembled per session.  Engine-backed command
/// families (IP, AGW, AXIP) return with the
/// protocol engine — their parsers are simply not on the stack until
/// a backend is attached.  Config-gated parsers (mail, chat, convers, APRS)
/// are added only when their subsystem is configured.
pub(crate) fn factory(
    station: &StationView,
    engine: &EngineHandles,
    stores: &StoreHandles,
    services: &ServiceHandles,
    auth: &crate::apps::auth::AuthService,
) -> AppModeFactory {
    let station = station.clone();
    let engine = engine.clone();
    let mheard = stores.mheard.clone();
    let wp = stores.wp.clone();
    let hadr = stores.hadr.clone();
    let forward = services.forward.clone();
    let aprs = services.aprs.clone();
    let mail_configured = services.bbs_config.is_some();
    let chat_configured = services.chat.is_some();
    let convers_configured = services.convers.is_some();
    let auth = auth.clone();

    Box::new(move |_state| -> AppModeFuture {
        let node = DefinitionsParser::<NodeCommands>::new(
            node_commands::definitions().clone(),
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
            station_commands::definitions().clone(),
            StationHandles { connector: engine.connector.clone(), mheard: mheard.clone() },
        )
        .expect("station.kdl binds StationCommands");
        let wp = DefinitionsParser::<WpCommands>::new(
            service_commands::wp_definitions().clone(),
            WpHandles { wp: wp.clone() },
        )
        .expect("wp.kdl binds WpCommands");
        let cms =
            DefinitionsParser::<CmsCommands>::new(service_commands::cms_definitions().clone(), ())
                .expect("cms.kdl binds CmsCommands");

        let mut parsers: Vec<Box<dyn CommandParser>> =
            vec![Box::new(station_tables), Box::new(wp), Box::new(cms)];

        if mail_configured {
            parsers.push(Box::new(
                DefinitionsParser::<MailCommands>::new(
                    service_commands::mail_definitions().clone(),
                    (),
                )
                .expect("mail.kdl binds MailCommands"),
            ));
        }
        if chat_configured {
            parsers.push(Box::new(
                DefinitionsParser::<ChatCommands>::new(
                    service_commands::chat_definitions().clone(),
                    (),
                )
                .expect("chat.kdl binds ChatCommands"),
            ));
        }
        if convers_configured {
            parsers.push(Box::new(
                DefinitionsParser::<ConversCommands>::new(
                    service_commands::convers_definitions().clone(),
                    (),
                )
                .expect("convers.kdl binds ConversCommands"),
            ));
        }
        if let Some(ref aprs) = aprs {
            parsers.push(Box::new(
                DefinitionsParser::<AprsCommands>::new(
                    service_commands::aprs_definitions().clone(),
                    service_commands::AprsHandles {
                        aprs: aprs.clone(),
                        position: station.config.station.position,
                    },
                )
                .expect("aprs.kdl binds AprsCommands"),
            ));
        }

        parsers.push(Box::new(node));

        let ui = TextUi::new(
            auth.clone(),
            SysopHandles {
                config: station.config,
                sessions: engine.sessions.view(),
                hadr: hadr.clone(),
                monitor_tx: engine.monitor_tx.clone(),
                forward: forward.clone(),
                capture: engine.capture.clone(),
            },
            CommandStack::new(parsers),
        );
        let greeting = Some(station.config.station.ctext.clone()).filter(|text| !text.is_empty());
        let monitor = engine.monitor_tx.clone();
        let connector = engine.connector.clone();
        Box::pin(async move {
            Some(Box::new(NodeMode::new(ui, greeting, monitor, connector)) as Box<dyn Mode>)
        })
    })
}

async fn overheard(
    heard: &mut Option<broadcast::Receiver<MonitorFrame>>,
) -> Result<MonitorFrame, broadcast::error::RecvError> {
    match heard {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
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
    greeting: Option<String>,
    monitor: broadcast::Sender<MonitorFrame>,
    connector: Arc<dyn Connector>,
    /// The monitor subscription, held while the session's LISTEN
    /// names any port.
    heard: Option<broadcast::Receiver<MonitorFrame>>,
}

impl NodeMode {
    /// Create a new node mode wrapping the given text UI.
    fn new(
        ui: TextUi,
        greeting: Option<String>,
        monitor: broadcast::Sender<MonitorFrame>,
        connector: Arc<dyn Connector>,
    ) -> Self {
        Self { ui, greeting, monitor, connector, heard: None }
    }

    /// The interactive node command loop.
    ///
    /// Reads lines, dispatches through the text UI, and sends
    /// responses to IO.  Returns `Some(Next)` for mode transitions
    /// or `None` to end the session.
    async fn say(tty: &mut Tty, responses: Vec<Response>) -> Result<(), Option<Next>> {
        for resp in responses {
            match resp {
                Response::Output(text) => {
                    if tty.send(&text).await.is_err() {
                        return Err(None);
                    }
                }
                Response::Disconnect => {
                    let _ = tty.send("73 de noded\n").await;
                    return Err(None);
                }
                Response::Transition(next) => return Err(Some(next)),
            }
        }
        Ok(())
    }

    async fn next_line(&mut self, tty: &mut Tty, state: &mut State) -> Option<String> {
        let deadline = tokio::time::Instant::now() + state.remaining_idle_time();
        if state.listen.is_empty() {
            self.heard = None;
        } else if self.heard.is_none() {
            self.heard = Some(self.monitor.subscribe());
        }
        loop {
            tokio::select! {
                line = tty.read_line() => {
                    return match line {
                        Ok(line) => {
                            state.touch();
                            Some(String::from_utf8_lossy(&line).into_owned())
                        }
                        Err(e) => {
                            log::debug!("node command loop: {e}");
                            None
                        }
                    };
                }
                heard = overheard(&mut self.heard) => match heard {
                    Ok(frame) => {
                        if let Some(text) = self.listened(&frame, state)
                            && tty.send(&text).await.is_err()
                        {
                            return None;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => self.heard = None,
                },
                _ = tokio::time::sleep_until(deadline) => {
                    let _ = tty.send("Timeout\n").await;
                    log::debug!("node command loop: idle timeout");
                    return None;
                }
            }
        }
    }

    /// A heard frame as LISTEN shows it, when it was heard on a port
    /// the session listens to.
    fn listened(&self, frame: &MonitorFrame, state: &State) -> Option<String> {
        let num = crate::core::transport::numbered(&self.connector.ports(), &frame.port)?;
        let port = u8::try_from(num.get()).ok()?;
        if !state.listen.contains(port) {
            return None;
        }
        let decoded = crate::core::monitor::decode_frame(
            &frame.raw,
            &frame.port,
            frame.direction,
            frame.timestamp,
        )?;
        Some(format!("{}\n", decoded.full_text))
    }

    async fn command_loop(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        loop {
            if tty.send(&state.prompt()).await.is_err() {
                return None;
            }
            let line = self.next_line(tty, state).await?;

            let responses = self.ui.process_line(&line, state).await;
            if let Err(transition) = Self::say(tty, responses).await {
                return transition;
            }
            if let Some(collect) = self.ui.to_collect() {
                let collected = match collect {
                    Collect::Proof(token) => self.prove(tty, state, token).await,
                    Collect::Definition(definition) => self.define(tty, state, *definition).await,
                };
                if let Err(transition) = collected {
                    return transition;
                }
            }
        }
    }

    async fn prove(
        &mut self,
        tty: &mut Tty,
        state: &mut State,
        token: crate::identity::Token,
    ) -> Result<(), Option<Next>> {
        let Some(line) = self.next_line(tty, state).await else { return Err(None) };
        let said = self.ui.proving(&line, state, token).await;
        Self::say(tty, said).await
    }

    async fn define(
        &mut self,
        tty: &mut Tty,
        state: &mut State,
        mut definition: crate::apps::command::macros::Definition,
    ) -> Result<(), Option<Next>> {
        loop {
            let Some(line) = self.next_line(tty, state).await else { return Err(None) };
            match self.ui.defining(&mut definition, line.trim()) {
                Collected::More => {}
                Collected::Said(said) => Self::say(tty, said).await?,
                Collected::Done(said) => return Self::say(tty, said).await,
            }
        }
    }
}

// ── Mode implementation ──────────────────────────────────────────────

#[async_trait]
impl Mode for NodeMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        if let Some(greeting) = self.greeting.take()
            && tty.send(&greeting).await.is_err()
        {
            return None;
        }
        self.command_loop(tty, state).await
    }

    fn suspend(&mut self, _tty: &mut Tty) {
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
        State::new(id.clone(), Proven::Nothing, id)
    }

    fn ui_frame(src: &str, dst: &str, text: &[u8]) -> Vec<u8> {
        fn address(call: &str, last: bool) -> [u8; 7] {
            let mut out = [b' ' << 1; 7];
            for (slot, ch) in out[..6].iter_mut().zip(call.bytes()) {
                *slot = ch << 1;
            }
            out[6] = 0x60 | u8::from(last);
            out
        }
        let mut raw = address(dst, false).to_vec();
        raw.extend_from_slice(&address(src, true));
        raw.push(0x03);
        raw.push(0xF0);
        raw.extend_from_slice(text);
        raw
    }

    #[tokio::test]
    async fn listen_prints_frames_heard_on_the_listed_ports_between_prompts() {
        use crate::core::events::Direction;
        use crate::core::monitor::MonitorFrame;

        let (ts, _cancel) = spawn_station();
        let monitor = ts.engine_handles().monitor_tx.clone();
        let services = ServiceHandles::default();
        let make = factory(
            &ts.station_view(),
            &ts.engine_handles(),
            &ts.store_handles(),
            &services,
            &ts.auth,
        );
        let mut state = test_state();
        let mut mode = make(&state).await.expect("node factory always succeeds");
        let mut io = MockIo::new();
        let user = io.feed();
        let heard = |port: &str| MonitorFrame {
            port: port.into(),
            direction: Direction::Rx,
            raw: bytes::Bytes::from(ui_frame("W1AW", "CQ", b"hello")),
            timestamp: jiff::Timestamp::from_second(45296).unwrap(),
        };
        tokio::spawn(async move {
            user.send(bytes::Bytes::from("listen 1\r")).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            monitor.send(heard("vhf1")).unwrap();
            monitor.send(heard("vhf0")).unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            user.send(bytes::Bytes::from("b\r")).await.unwrap();
        });

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
        assert_eq!(
            io.take_output().await,
            [
                "N7LEM > ",
                "Listen mode ON for port(s): 1\n",
                "N7LEM > ",
                "12:34:56 rx vhf0  W1AW>CQ  UI pid=F0 len=5\n    hello\n",
                "73 de noded\n",
            ]
        );
    }

    #[tokio::test]
    async fn entering_the_node_greets_with_the_connect_text_and_returning_prompts() {
        let mut config = crate::test_util::test_config();
        config.station.ctext = "Welcome to N7LEM\n".into();
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station_with_config(config);
        let services = ServiceHandles::default();
        let make = factory(
            &ts.station_view(),
            &ts.engine_handles(),
            &ts.store_handles(),
            &services,
            &ts.auth,
        );
        let mut state = test_state();
        let mut mode = make(&state).await.expect("node factory always succeeds");

        let mut io = MockIo::with_input(vec!["c 1 VK2DOT"]);
        let left = mode.run(io.tty(), &mut state).await;
        assert!(matches!(left, Some(Next::Call(_))), "{left:?}");
        assert_eq!(
            io.take_output().await,
            ["Welcome to N7LEM\n", "N7LEM > ", "Connecting to VK2DOT on port vhf0...\n"]
        );

        let mut io = MockIo::with_input(vec!["c 1 VK2DOT"]);
        mode.run(io.tty(), &mut state).await;
        assert_eq!(io.take_output().await, ["N7LEM > ", "Connecting to VK2DOT on port vhf0...\n"]);
    }

    /// The station hosting the conference can reach it, which is the
    /// whole point: a conference reachable from everywhere but here
    /// is not reachable.
    #[tokio::test]
    async fn a_station_running_the_conference_reaches_it_from_its_own_node_prompt() {
        let (ts, _cancel) = spawn_station();
        let convers = crate::core::services::convers::spawn(
            &crate::types::config::ConversConfig::default(),
            ts.my_id.clone(),
            ts.connector.clone(),
            tokio_util::sync::CancellationToken::new(),
        );
        let services = ServiceHandles { convers: Some(convers), ..Default::default() };
        let make = factory(
            &ts.station_view(),
            &ts.engine_handles(),
            &ts.store_handles(),
            &services,
            &ts.auth,
        );
        let mut state = test_state();
        let mut mode = make(&state).await.expect("node factory always succeeds");

        let mut io = MockIo::with_input(vec!["?"]);
        mode.run(io.tty(), &mut state).await;
        let listing = io.take_output().await.concat();
        assert!(listing.contains("CONVERS"), "the conference is named at the prompt: {listing}");

        let mut io = MockIo::with_input(vec!["CONVERS"]);
        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Convers));
    }

    #[tokio::test]
    async fn factory_creates_working_mode() {
        let (ts, _cancel) = spawn_station();
        let services = ServiceHandles::default();
        let make = factory(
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
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, None);
        // Should have printed the prompt.
        let output = io.take_output().await;
        assert!(output.iter().any(|s| s.contains("N7LEM > ")), "expected prompt, got: {output:?}");
    }
}
