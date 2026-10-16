// SPDX-License-Identifier: ISC

//! Node command session mode.
//!
//! Design: [session-modes](/docs/ubbnode/design/session-modes.md),
//! [session-daemon](/docs/stationd/design/session-daemon.md)
//!
//! The node's [`TextUi`] under a [`LineMode`] is the mode for
//! interactive node command sessions — the default mode entered on
//! connection.
//!
//! The adapter and its [`factory`] live with the node application;
//! the session machinery reaches them only through the
//! [`AppModes`](crate::session::mode::AppModes) registry.

use crate::command::line::LineMode;
use crate::services::ServiceHandles;
use crate::session::mode::AppModeFactory;
use crate::session::mode::AppModeFuture;
use crate::session::mode::EngineHandles;
use crate::session::mode::Mode;
use crate::session::mode::StationView;
use urf::store::Stores;

use super::node_commands::{NodeCommands, NodeHandles};
use super::service_commands::{
    AprsCommands, ChatCommands, CmsCommands, ConversCommands, MailCommands, WpCommands, WpHandles,
};
use super::station_commands::{StationCommands, StationHandles};
use super::sysop_commands::SysopHandles;
use super::{TextUi, node_commands, service_commands, station_commands};
use crate::command::definitions_parser::DefinitionsParser;
use crate::command::stack::{CommandParser, CommandStack};

// ── Factory ─────────────────────────────────────────────────────────

/// Build the node-mode factory for the
/// [`AppModes`](crate::session::mode::AppModes) registry.
///
/// Node is the mandatory baseline mode; the factory always succeeds.
/// The parser stack is assembled per session.  Engine-backed command
/// families (IP, AGW, AXIP) return with the
/// packetd — their parsers are simply not on the stack until
/// a backend is attached.  Config-gated parsers (mail, chat, convers, APRS)
/// are added only when their subsystem is configured.
pub(crate) fn factory(
    station: &StationView,
    engine: &EngineHandles,
    stores: &Stores,
    services: &ServiceHandles,
    auth: &urf::auth::AuthService,
) -> AppModeFactory {
    let wired = Wired {
        station: station.clone(),
        engine: engine.clone(),
        mheard: stores.mheard.clone(),
        wp: stores.wp.clone(),
        hadr: stores.hadr.clone(),
        forward: services.forward.clone(),
        aprs: services.aprs.clone(),
        mail_configured: services.bbs().is_some(),
        chat_configured: services.chat(&station.config).is_some(),
        convers_configured: services.convers(&station.config).is_some(),
        auth: auth.clone(),
    };
    Box::new(move |state| -> AppModeFuture {
        let mut ui = wired.ui();
        if state.proven.sysop() {
            ui.admit_sysop();
        }
        Box::pin(async move { Ok(Box::new(LineMode::new(ui)) as Box<dyn Mode>) })
    })
}

#[derive(Clone)]
struct Wired {
    station: StationView,
    engine: EngineHandles,
    mheard: urf::store::mheard::Handle,
    wp: urf::store::wp::Handle,
    hadr: urf::store::hadr::Handle,
    forward: Option<urf::mail::forward::Handle>,
    aprs: Option<urf::aprs::client::Client>,
    mail_configured: bool,
    chat_configured: bool,
    convers_configured: bool,
    auth: urf::auth::AuthService,
}

impl Wired {
    fn stack(&self) -> CommandStack {
        let node = DefinitionsParser::<NodeCommands>::new(
            node_commands::definitions().clone(),
            NodeHandles {
                clock: urf::types::time::Clock::system(),
                packet: self.engine.packet.clone(),
                my_id: self.station.my_id,
                my_alias: self.station.my_alias,
                config: std::sync::Arc::clone(&self.station.config),
                monitor_log: self.station.monitor_log.clone(),
                started_at: self.station.started_at,
                sessions: self.engine.sessions.view(),
                mheard: self.mheard.clone(),
                station: self.engine.station.clone(),
            },
        );
        let station_tables = DefinitionsParser::<StationCommands>::new(
            station_commands::definitions().clone(),
            StationHandles {
                clock: urf::types::time::Clock::system(),
                timezone: jiff::tz::TimeZone::system(),
                packet: self.engine.packet.clone(),
                mheard: self.mheard.clone(),
            },
        );
        let wp = DefinitionsParser::<WpCommands>::new(
            service_commands::wp_definitions().clone(),
            WpHandles { wp: self.wp.clone() },
        );
        let cms =
            DefinitionsParser::<CmsCommands>::new(service_commands::cms_definitions().clone(), ());

        let mut parsers: Vec<Box<dyn CommandParser>> =
            vec![Box::new(station_tables), Box::new(wp), Box::new(cms)];
        if self.mail_configured {
            parsers.push(Box::new(DefinitionsParser::<MailCommands>::new(
                service_commands::mail_definitions().clone(),
                (),
            )));
        }
        if self.chat_configured {
            parsers.push(Box::new(DefinitionsParser::<ChatCommands>::new(
                service_commands::chat_definitions().clone(),
                (),
            )));
        }
        if self.convers_configured {
            parsers.push(Box::new(DefinitionsParser::<ConversCommands>::new(
                service_commands::convers_definitions().clone(),
                (),
            )));
        }
        if let Some(aprs) = self.aprs_handles() {
            parsers.push(Box::new(DefinitionsParser::<AprsCommands>::new(
                service_commands::aprs_definitions().clone(),
                aprs,
            )));
        }
        parsers.push(Box::new(node));
        CommandStack::new(parsers)
    }

    fn aprs_handles(&self) -> Option<service_commands::AprsHandles> {
        self.aprs.as_ref().map(|aprs| service_commands::AprsHandles {
            aprs: aprs.clone(),
            position: self.station.config.station.position,
        })
    }

    fn ui(&self) -> TextUi {
        TextUi::new(
            self.auth.clone(),
            SysopHandles {
                config: std::sync::Arc::clone(&self.station.config),
                sessions: self.engine.sessions.view(),
                hadr: self.hadr.clone(),
                monitor_tx: self.engine.monitor_tx.clone(),
                forward: self.forward.clone(),
                capture: self.engine.capture.clone(),
                aprs: self.aprs_handles(),
            },
            self.stack(),
            self.station.config.station.ctext.clone(),
            self.engine.monitor_tx.clone(),
            self.engine.packet.clone(),
        )
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Proven;
    use crate::session::State;
    use crate::session::mock_io::MockIo;
    use crate::session::mode::Leave;
    use crate::session::mode::Next;
    use crate::test_helpers::spawn_station;
    use urf::types::station;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id, Proven::Nothing, id)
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
        use urf::events::Direction;
        use urf::monitor::MonitorFrame;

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
            port: urf::types::port::Name::parse(port).unwrap(),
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
                "73 de unode\n",
            ]
        );
    }

    #[tokio::test]
    async fn a_session_that_proved_its_sysop_at_login_has_the_sysop_commands() {
        let (ts, _cancel) = spawn_station();
        let services = ServiceHandles::default();
        let make = factory(
            &ts.station_view(),
            &ts.engine_handles(),
            &ts.store_handles(),
            &services,
            &ts.auth,
        );
        let id = station::Id::parse("N7LEM").unwrap();
        let mut state = State::new(id, Proven::Sysop, id);
        let mut mode = make(&state).await.expect("node factory always succeeds");
        let mut io = MockIo::with_input(vec!["maint", "b"]);

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
        assert_eq!(
            io.take_output().await,
            ["N7LEM > ", "Housekeeping error: Mail disabled\n", "N7LEM > ", "73 de unode\n"]
        );
    }

    #[tokio::test]
    async fn entering_the_node_greets_with_the_connect_text_and_returning_prompts() {
        let mut config = urf::test_util::test_config();
        config.station.ctext = Some("Welcome to N7LEM\n".into());
        let (ts, _cancel) = crate::test_helpers::spawn_station_with_config(config);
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
        assert!(matches!(left, Some(Leave::To(Next::Call(_)))), "{left:?}");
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
        let mut config = urf::test_util::test_config();
        config.services.get_or_insert_with(Default::default).convers =
            Some(urf::config::ConversConfig::default());
        let (ts, _cancel) = crate::test_helpers::spawn_station_with_config(config);
        let (bus, _fake) = urf::test_util::fake_bus().await;
        let services = ServiceHandles { bus: Some(bus), ..Default::default() };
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
        assert_eq!(
            io.take_output().await,
            [
                "N7LEM > ",
                concat!(
                    "BYE CMS CONNECT CONVERS DATE DUMP EXIT FLMSG HELP IDLETIME INFO LINKED LINKS\n",
                    "LISTEN MHEARD MHL MHLV MHU MHUV MHV NODES PACLEN PASSWORD PORTS QUIT ROUTES\n",
                    "STATS USERS VERSION WP\n",
                ),
                "N7LEM > ",
            ],
            "the conference is named at the prompt"
        );

        let mut io = MockIo::with_input(vec!["CONVERS"]);
        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::To(Next::Convers)));
    }

    /// The node offers BBS only when the BBS mode is registered, and
    /// that needs the forward task as well as the configuration.
    #[tokio::test]
    async fn the_node_offers_the_bbs_only_when_the_bbs_can_run() {
        let (ts, _cancel) = spawn_station();
        let stores = ts.store_handles();
        let config = urf::mail::bbs::tests_support::bbs_config();
        let forward = urf::mail::bbs::tests_support::forward_for(
            &stores.messages,
            &stores.profiles,
            &stores.wp,
            &stores.hadr,
        );
        for (services, listing) in [
            (
                ServiceHandles { bbs_config: Some(config.clone()), ..Default::default() },
                concat!(
                    "BYE CMS CONNECT DATE DUMP EXIT FLMSG HELP IDLETIME INFO LINKED LINKS LISTEN\n",
                    "MHEARD MHL MHLV MHU MHUV MHV NODES PACLEN PASSWORD PORTS QUIT ROUTES STATS\n",
                    "USERS VERSION WP\n",
                ),
            ),
            (
                ServiceHandles {
                    bbs_config: Some(config.clone()),
                    forward: Some(forward.clone()),
                    ..Default::default()
                },
                concat!(
                    "BBS BYE CMS CONNECT DATE DUMP EXIT FLMSG HELP IDLETIME INFO LINKED LINKS LISTEN\n",
                    "MHEARD MHL MHLV MHU MHUV MHV NODES PACLEN PASSWORD PORTS QUIT ROUTES STATS\n",
                    "USERS VERSION WP\n",
                ),
            ),
        ] {
            let make =
                factory(&ts.station_view(), &ts.engine_handles(), &stores, &services, &ts.auth);
            let mut state = test_state();
            let mut mode = make(&state).await.expect("node factory always succeeds");
            let mut io = MockIo::with_input(vec!["?"]);
            mode.run(io.tty(), &mut state).await;
            assert_eq!(io.take_output().await, ["N7LEM > ", listing, "N7LEM > "]);
        }
    }

    #[tokio::test]
    async fn a_definition_is_collected_without_a_prompt_until_end() {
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
        let mut io = MockIo::with_input(vec!["def t*est", "version", "end", "test", "b"]);

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
        assert_eq!(
            io.take_output().await,
            [
                "N7LEM > ",
                "Defining TEST; end ends it\n",
                "TEST defined\n",
                "N7LEM > ",
                "unode 0.1.0\n",
                "N7LEM > ",
                "73 de unode\n",
            ]
        );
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
        assert_eq!(io.take_output().await, ["N7LEM > ", "N7LEM > "]);
    }
}
