// SPDX-License-Identifier: ISC

//! Node command session mode.
//!
//! Design: [session-modes](/docs/ubbnode/design/session-modes.md),
//! [session-daemon](/docs/Archive/session-daemon.md)
//!
//! An interactive node session is the node's [`TextUi`] run in a
//! [`LineMode`].  It is the default mode on connection.  The session code
//! does not name either one.  It gets the mode from the [`factory`]
//! registered in [`AppModes`](crate::session::mode::AppModes).

use crate::command::line::LineMode;
use crate::session::mode::AppModeFactory;
use crate::session::mode::AppModeFuture;
use crate::session::mode::Handles;
use crate::session::mode::Mode;
use crate::session::mode::Next;
use crate::session::mode::ServiceHandles;
use crate::session::mode::StationView;
use urf::store::Stores;

use super::node_commands::{NodeCommands, NodeHandles};
use super::service_commands::{AprsCommands, CmsCommands, Enter, WpCommands, WpHandles};
use super::station_commands::{StationCommands, StationHandles};
use super::sysop_commands::SysopHandles;
use super::{TextUi, node_commands, service_commands, station_commands};
use crate::command::definitions_parser::DefinitionsParser;
use crate::command::stack::{CommandParser, CommandStack};

/// Build the node-mode factory for the
/// [`AppModes`](crate::session::mode::AppModes) registry.
///
/// The factory always succeeds.  Each session gets its own parser stack,
/// which has the mail, chat, CONVERS and APRS parsers only when those
/// services are configured.
pub(crate) fn factory(
    station: &StationView,
    handles: &Handles,
    stores: &Stores,
    messagesd: &messagesd_client::Client,
    services: &ServiceHandles,
    auth: &urf::auth::AuthService,
) -> AppModeFactory {
    let wired = Wired {
        station: station.clone(),
        handles: handles.clone(),
        mheard: stores.mheard.clone(),
        wp: stores.wp.clone(),
        hadr: messagesd.hadr.clone(),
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
    handles: Handles,
    mheard: urf::store::mheard::Handle,
    wp: urf::store::wp::Handle,
    hadr: messagesd_client::hadr::Handle,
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
                packet: self.handles.packet.clone(),
                my_id: self.station.my_id,
                my_alias: self.station.my_alias,
                config: std::sync::Arc::clone(&self.station.config),
                monitor_log: self.station.monitor_log.clone(),
                started_at: self.station.started_at,
                sessions: self.handles.sessions.clone(),
                mheard: self.mheard.clone(),
            },
        );
        let station_tables = DefinitionsParser::<StationCommands>::new(
            station_commands::definitions().clone(),
            StationHandles {
                clock: urf::types::time::Clock::system(),
                timezone: jiff::tz::TimeZone::system(),
                packet: self.handles.packet.clone(),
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
            parsers.push(Box::new(DefinitionsParser::<Enter>::new(
                service_commands::mail_definitions().clone(),
                Next::Bbs,
            )));
        }
        if self.chat_configured {
            parsers.push(Box::new(DefinitionsParser::<Enter>::new(
                service_commands::chat_definitions().clone(),
                Next::Chat,
            )));
        }
        if self.convers_configured {
            parsers.push(Box::new(DefinitionsParser::<Enter>::new(
                service_commands::convers_definitions().clone(),
                Next::Convers,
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
                sessions: self.handles.sessions.clone(),
                hadr: self.hadr.clone(),
                monitor_tx: self.handles.monitor_tx.clone(),
                forward: self.forward.clone(),
                capture: self.handles.capture.clone(),
                aprs: self.aprs_handles(),
            },
            self.stack(),
            self.station.config.station.ctext.clone(),
            self.handles.monitor_tx.clone(),
            self.handles.packet.clone(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Proven;
    use crate::session::State;
    use crate::session::mock_io::MockIo;
    use crate::session::mode::Leave;
    use crate::test_util::{spawn_station, test_state};
    use urf::types::station;

    fn ui_frame(src: &str, dst: &str, text: &[u8]) -> urf::types::ax25::Frame {
        use urf_protocol::ax25::{ControlField, Poll, PollFinal, UnnumberedKind};
        urf::types::ax25::Frame {
            src: station::Id::parse(src).unwrap(),
            dst: station::Id::parse(dst).unwrap(),
            via: Vec::new(),
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            },
            pid: Some(urf_protocol::ax25::Pid::NoLayer3),
            info: bytes::Bytes::copy_from_slice(text),
        }
    }

    #[tokio::test]
    async fn listen_prints_frames_heard_on_the_listed_ports_between_prompts() {
        use urf::wire::monitor::{Event, Frame, How, Observed, Seen};

        let (ts, _cancel) = spawn_station();
        let monitor = ts.handles().monitor_tx.clone();
        let services = ServiceHandles::default();
        let make = factory(
            &ts.station_view(),
            &ts.handles(),
            &ts.store_handles(),
            &ts.messagesd,
            &services,
            &ts.auth,
        );
        let mut state = test_state();
        let mut mode = make(&state).await.expect("node factory always succeeds");
        let mut io = MockIo::new();
        let user = io.feed();
        let heard = |port: &str| {
            Event::Observed(Box::new(Observed {
                port: urf::types::port::Name::parse(port).unwrap(),
                at: jiff::Timestamp::from_second(45296).unwrap(),
                how: How::Received(None),
                frame: Frame::Ax25(Seen {
                    frame: ui_frame("W1AW", "CQ", b"hello"),
                    modulus_known: false,
                }),
            }))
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
            &ts.handles(),
            &ts.store_handles(),
            &ts.messagesd,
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
        let (ts, _cancel) = crate::test_util::spawn_station_with_config(config);
        let services = ServiceHandles::default();
        let make = factory(
            &ts.station_view(),
            &ts.handles(),
            &ts.store_handles(),
            &ts.messagesd,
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

    /// The station that hosts the conference offers it at its own node
    /// prompt, as well as to other stations.
    #[tokio::test]
    async fn a_station_running_the_conference_reaches_it_from_its_own_node_prompt() {
        let mut config = urf::test_util::test_config();
        config.services.get_or_insert_with(Default::default).convers =
            Some(urf::config::ConversConfig::default());
        let (ts, _cancel) = crate::test_util::spawn_station_with_config(config);
        let (conferences, _fake) = chatd_client::test_util::fake_conferences().await;
        let services = ServiceHandles { conferences: Some(conferences), ..Default::default() };
        let make = factory(
            &ts.station_view(),
            &ts.handles(),
            &ts.store_handles(),
            &ts.messagesd,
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

    /// The node offers BBS only when the BBS mode is registered, which
    /// takes the forward task as well as the configuration.
    #[tokio::test]
    async fn the_node_offers_the_bbs_only_when_the_bbs_can_run() {
        let (ts, _cancel) = spawn_station();
        let stores = ts.store_handles();
        let config = messagesd::test_util::bbs::bbs_config();
        let forward = messagesd::test_util::bbs::forward_for(&ts.messagesd.messages);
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
            let make = factory(
                &ts.station_view(),
                &ts.handles(),
                &stores,
                &ts.messagesd,
                &services,
                &ts.auth,
            );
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
            &ts.handles(),
            &ts.store_handles(),
            &ts.messagesd,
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
            &ts.handles(),
            &ts.store_handles(),
            &ts.messagesd,
            &services,
            &ts.auth,
        );

        let mut state = test_state();
        let mut mode = make(&state).await.expect("node factory always succeeds");
        let mut io = MockIo::with_input(vec![""]);

        // Empty input is ignored, and the mode returns None when the input
        // ends.
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, None);
        assert_eq!(io.take_output().await, ["N7LEM > ", "N7LEM > "]);
    }
}
