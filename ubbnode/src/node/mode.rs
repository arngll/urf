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

use super::network_commands::{
    Ax25Commands, FlexnetCommands, NetromCommands, NetworkHandles, RoseCommands,
};
use super::node_commands::{NodeCommands, NodeHandles};
use super::service_commands::{AprsCommands, CmsCommands, Enter, WpCommands, WpHandles};
use super::station_commands::{StationCommands, StationHandles};
use super::sysop_commands::SysopHandles;
use super::{TextUi, network_commands, node_commands, service_commands, station_commands};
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
    users: &userd_client::Client,
    messagesd: &messagesd_client::Client,
    mheard: &urf::stationd::heard::List,
    services: &ServiceHandles,
) -> AppModeFactory {
    let wired = Wired {
        station: station.clone(),
        handles: handles.clone(),
        mheard: mheard.clone(),
        wp: users.wp.clone(),
        hadr: messagesd.hadr.clone(),
        aprs: services.aprs.clone(),
        mail_configured: services.bbs_config.is_some(),
        chat_configured: services.chat(&station.config).is_some(),
        convers_configured: services.convers(&station.config).is_some(),
        auth: users.auth.clone(),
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
    mheard: urf::stationd::heard::List,
    wp: userd_client::wp::Handle,
    hadr: messagesd_client::hadr::Handle,
    aprs: Option<aprsd_client::Client>,
    mail_configured: bool,
    chat_configured: bool,
    convers_configured: bool,
    auth: userd_client::auth::AuthService,
}

impl Wired {
    fn stack(&self) -> CommandStack {
        let node = DefinitionsParser::<NodeCommands>::new(
            node_commands::definitions().clone(),
            NodeHandles {
                clock: urf::time::Clock::system(),
                packet: self.handles.packet.clone(),
                my_id: self.station.my_id,
                my_alias: self.station.my_alias,
                config: std::sync::Arc::clone(&self.station.config),
                sessions: self.handles.sessions.clone(),
                mheard: self.mheard.clone(),
                station_started: self.station.started,
            },
        );
        let station_tables = DefinitionsParser::<StationCommands>::new(
            station_commands::definitions().clone(),
            StationHandles {
                clock: urf::time::Clock::system(),
                timezone: jiff::tz::TimeZone::system(),
                packet: self.handles.packet.clone(),
                config: std::sync::Arc::clone(&self.station.config),
                mheard: self.mheard.clone(),
            },
        );
        let wp = DefinitionsParser::<WpCommands>::new(
            service_commands::wp_definitions().clone(),
            WpHandles { wp: self.wp.clone() },
        );
        let cms =
            DefinitionsParser::<CmsCommands>::new(service_commands::cms_definitions().clone(), ());
        let networks = NetworkHandles {
            packet: self.handles.packet.clone(),
            config: std::sync::Arc::clone(&self.station.config),
        };
        let ax25 = DefinitionsParser::<Ax25Commands>::new(
            network_commands::ax25_definitions().clone(),
            networks.clone(),
        );

        let mut parsers: Vec<Box<dyn CommandParser>> =
            vec![Box::new(station_tables), Box::new(ax25), Box::new(wp), Box::new(cms)];
        if self.station.config.netrom.is_some() {
            parsers.push(Box::new(DefinitionsParser::<NetromCommands>::new(
                network_commands::netrom_definitions().clone(),
                networks.clone(),
            )));
        }
        if self.station.config.rose.is_some() {
            parsers.push(Box::new(DefinitionsParser::<RoseCommands>::new(
                network_commands::rose_definitions().clone(),
                networks.clone(),
            )));
        }
        if self.station.config.flexnet.is_some() {
            parsers.push(Box::new(DefinitionsParser::<FlexnetCommands>::new(
                network_commands::flexnet_definitions().clone(),
                networks,
            )));
        }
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
                forward: self.handles.mail.forward.clone(),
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
    use crate::session::Call;
    use crate::session::Proven;
    use crate::session::State;
    use crate::session::mock_io::MockIo;
    use crate::session::mode::Leave;
    use crate::test_util::{FIVE_MINUTES, config_with_every_network, spawn_station, test_state};
    use tokio::sync::watch;
    use urf::monitor::wire::{Event, Frame, How, Observed, Seen};
    use urf::netrom::codec::frame::Frame as Netrom;
    use urf::netrom::codec::header::{NetworkHeader, TransportHeader};
    use urf::packet::identity;
    use urf::port;
    use urf::session::{Info, Link};
    use urf::station;
    use urf::station::testing::id;
    use urf::transport::{Address, Protocol};
    use userd_client::auth::Role;

    fn ui_frame(src: &str, dst: &str, text: &[u8]) -> urf::monitor::Frame {
        use urf_protocol::ax25::{ControlField, Poll, PollFinal, UnnumberedKind};
        urf::monitor::Frame {
            src: src.parse::<station::Id>().unwrap(),
            dst: dst.parse::<station::Id>().unwrap(),
            via: Vec::new(),
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            },
            pid: Some(urf_protocol::ax25::Pid::NoLayer3),
            info: bytes::Bytes::copy_from_slice(text),
        }
    }

    fn passed(port: &str, how: How, seen: Seen) -> Event {
        Event::Observed(Box::new(Observed {
            port: port.parse::<port::Name>().unwrap(),
            at: jiff::Timestamp::from_second(45296).unwrap(),
            how,
            octets: bytes::Bytes::new(),
            frame: Frame::Ax25(seen),
        }))
    }

    fn observed(port: &str, how: How, src: &str, dst: &str) -> Event {
        passed(port, how, Seen { frame: ui_frame(src, dst, b"hello"), modulus_known: false })
    }

    #[tokio::test]
    async fn listen_prints_frames_heard_on_the_listed_ports_between_prompts() {
        let (ts, _cancel) = spawn_station();
        let monitor = ts.handles().monitor_tx.clone();
        let services = ServiceHandles::default();
        let make = factory(
            &ts.station_view(),
            &ts.handles(),
            &ts.users,
            &ts.messagesd,
            &ts.mheard,
            &services,
        );
        let mut state = test_state();
        let mut mode = make(&state).await.expect("node factory always succeeds");
        let mut io = MockIo::new();
        let user = io.feed();
        let heard = |port: &str| observed(port, How::Received(None), "W1AW", "CQ");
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
                "73 de N7LEM\n",
            ]
        );
    }

    fn netrom_frame(link: [&str; 2], nodes: [&str; 2]) -> urf::monitor::Frame {
        use urf_protocol::ax25::{ControlField, Modulus, Pid, Poll, Seq};
        use urf_protocol::netrom::Opcode;
        let network = NetworkHeader::new(id(nodes[0]).into(), id(nodes[1]).into(), 7);
        let transport = TransportHeader::new(1, 2, 3, 5, Opcode::Information);
        urf::monitor::Frame {
            src: id(link[0]),
            dst: id(link[1]),
            via: Vec::new(),
            control: ControlField::I {
                ns: Seq::new(3, Modulus::Mod8).unwrap(),
                nr: Seq::new(5, Modulus::Mod8).unwrap(),
                poll: Poll::NoPoll,
            },
            pid: Some(Pid::NetRom),
            info: Netrom::new(network, &transport, b"hello").encode().into(),
        }
    }

    fn observed_netrom(port: &str, how: How, link: [&str; 2], nodes: [&str; 2]) -> Event {
        passed(port, how, Seen { frame: netrom_frame(link, nodes), modulus_known: true })
    }

    async fn listening(call: Call, events: Vec<Event>) -> Vec<String> {
        let (ts, _cancel) = spawn_station();
        let monitor = ts.handles().monitor_tx.clone();
        let services = ServiceHandles::default();
        let make = factory(
            &ts.station_view(),
            &ts.handles(),
            &ts.users,
            &ts.messagesd,
            &ts.mheard,
            &services,
        );
        let mut state = test_state().on_call(Some(call));
        let mut mode = make(&state).await.expect("node factory always succeeds");
        let mut io = MockIo::new();
        let user = io.feed();
        tokio::spawn(async move {
            user.send(bytes::Bytes::from("listen 1,2\r")).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            for event in events {
                monitor.send(event).unwrap();
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            user.send(bytes::Bytes::from("b\r")).await.unwrap();
        });

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
        io.take_output().await
    }

    fn link_to(port: &str, neighbor: &str) -> Link {
        Link { port: port.parse().unwrap(), local: id("N7LEM"), remote: id(neighbor) }
    }

    fn call_on(protocol: Protocol, link: watch::Receiver<Link>) -> Call {
        let info = Info {
            remote: Address::Station(id("W1AW-5")),
            local: Address::Station(id("N7LEM")),
            user: None,
            protocol,
            link: link.borrow().clone(),
        };
        Call::new(&info, link)
    }

    fn call_from_w1aw_5(protocol: Protocol, neighbor: &str) -> Call {
        call_on(protocol, watch::channel(link_to("vhf0", neighbor)).1)
    }

    #[tokio::test]
    async fn listen_does_not_print_the_frames_of_the_link_the_session_is_on() {
        let events = vec![
            observed("vhf0", How::Transmitted(None), "N7LEM", "W1AW-5"),
            observed("vhf0", How::Received(None), "W1AW-5", "N7LEM"),
            observed("vhf0", How::Received(None), "W1AW-5", "CQ"),
            observed("vhf0", How::Transmitted(None), "N7LEM", "K1ABC"),
            observed("vhf1", How::Received(None), "W1AW-5", "N7LEM"),
        ];
        assert_eq!(
            listening(call_from_w1aw_5(Protocol::Ax25, "W1AW-5"), events).await,
            [
                "N7LEM > ",
                "Listen mode ON for port(s): 1, 2\n",
                "N7LEM > ",
                "12:34:56 rx vhf0  W1AW-5>CQ  UI pid=F0 len=5\n    hello\n",
                "12:34:56 tx vhf0  N7LEM>K1ABC  UI pid=F0 len=5\n    hello\n",
                "12:34:56 rx vhf1  W1AW-5>N7LEM  UI pid=F0 len=5\n    hello\n",
                "73 de N7LEM\n",
            ]
        );
    }

    #[tokio::test]
    async fn listen_prints_a_frame_that_could_not_be_decoded() {
        let unreadable = Event::Observed(Box::new(Observed {
            port: "vhf0".parse::<port::Name>().unwrap(),
            at: jiff::Timestamp::from_second(45296).unwrap(),
            how: How::Received(None),
            octets: bytes::Bytes::from_static(&[0xC0, 0x00, 0xFF]),
            frame: Frame::Undecodable,
        }));
        assert_eq!(
            listening(call_from_w1aw_5(Protocol::Ax25, "W1AW-5"), vec![unreadable]).await,
            [
                "N7LEM > ",
                "Listen mode ON for port(s): 1, 2\n",
                "N7LEM > ",
                "12:34:56 rx vhf0  unreadable, 3 octets\n    C0 00 FF\n",
                "73 de N7LEM\n",
            ]
        );
    }

    #[tokio::test]
    async fn listen_does_not_print_a_net_rom_callers_circuit_on_any_link() {
        let ours = ["N7LEM", "W1AW-5"];
        let theirs = ["W1AW-5", "N7LEM"];
        let events = vec![
            observed_netrom("vhf0", How::Received(None), ["W7AAA", "N7LEM"], theirs),
            observed_netrom("vhf1", How::Transmitted(None), ["N7LEM", "W7BBB"], ours),
            observed_netrom("vhf1", How::Received(None), ["W7BBB", "N7LEM"], theirs),
            observed_netrom("vhf1", How::Received(None), ["W7BBB", "W1AW-5"], ours),
            observed_netrom(
                "vhf1",
                How::Transmitted(None),
                ["N7LEM", "W7BBB"],
                ["N7LEM", "VK2DOT"],
            ),
            observed_netrom("vhf1", How::Received(None), ["W7BBB", "N7LEM"], ["W1AW-5", "VK2DOT"]),
        ];
        assert_eq!(
            listening(call_from_w1aw_5(Protocol::Netrom, "W7AAA"), events).await,
            [
                "N7LEM > ",
                "Listen mode ON for port(s): 1, 2\n",
                "N7LEM > ",
                "12:34:56 tx vhf1  N7LEM>W7BBB  I s3 r5 pid=CF len=25\n    \
                 NET/ROM N7LEM>VK2DOT ttl 7\n    info s3 r5 circuit 01:02 len 5\n",
                "12:34:56 rx vhf1  W7BBB>N7LEM  I s3 r5 pid=CF len=25\n    \
                 NET/ROM W1AW-5>VK2DOT ttl 7\n    info s3 r5 circuit 01:02 len 5\n",
                "73 de N7LEM\n",
            ]
        );
    }

    #[tokio::test]
    async fn listen_follows_a_net_rom_callers_circuit_to_another_link() {
        let (moved, link) = watch::channel(link_to("vhf0", "W7AAA"));
        let call = call_on(Protocol::Netrom, link);
        moved.send_replace(link_to("vhf1", "W7BBB"));
        let events = vec![
            observed("vhf1", How::Transmitted(None), "N7LEM", "W7BBB"),
            observed("vhf1", How::Received(None), "W7BBB", "N7LEM"),
            observed("vhf0", How::Transmitted(None), "N7LEM", "W7AAA"),
            observed("vhf0", How::Received(None), "W7AAA", "N7LEM"),
            observed_netrom("vhf0", How::Received(None), ["W7AAA", "N7LEM"], ["W1AW-5", "N7LEM"]),
        ];
        assert_eq!(
            listening(call, events).await,
            [
                "N7LEM > ",
                "Listen mode ON for port(s): 1, 2\n",
                "N7LEM > ",
                "12:34:56 tx vhf0  N7LEM>W7AAA  UI pid=F0 len=5\n    hello\n",
                "12:34:56 rx vhf0  W7AAA>N7LEM  UI pid=F0 len=5\n    hello\n",
                "73 de N7LEM\n",
            ]
        );
    }

    #[tokio::test]
    async fn listen_prints_the_net_rom_circuits_between_an_ax25_caller_and_the_node() {
        let events = vec![observed_netrom(
            "vhf1",
            How::Received(None),
            ["W7BBB", "N7LEM"],
            ["W1AW-5", "N7LEM"],
        )];
        assert_eq!(
            listening(call_from_w1aw_5(Protocol::Ax25, "W1AW-5"), events).await,
            [
                "N7LEM > ",
                "Listen mode ON for port(s): 1, 2\n",
                "N7LEM > ",
                "12:34:56 rx vhf1  W7BBB>N7LEM  I s3 r5 pid=CF len=25\n    \
                 NET/ROM W1AW-5>N7LEM ttl 7\n    info s3 r5 circuit 01:02 len 5\n",
                "73 de N7LEM\n",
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
            &ts.users,
            &ts.messagesd,
            &ts.mheard,
            &services,
        );
        let id = "N7LEM".parse::<station::Id>().unwrap();
        let mut state = State::new(
            id,
            Proven::Callsign(Role::Sysop.into()),
            id,
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        let mut mode = make(&state).await.expect("node factory always succeeds");
        let mut io = MockIo::with_input(vec!["maint", "b"]);

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
        assert_eq!(
            io.take_output().await,
            [
                "N7LEM > ",
                "Housekeeping complete: expired=0, ndr=0, purged=0, bids_removed=0\n",
                "N7LEM > ",
                "73 de N7LEM\n"
            ]
        );
    }

    #[tokio::test]
    async fn entering_the_node_greets_with_the_connect_text_and_returning_prompts() {
        let mut config = urf_config::testing::config();
        config.station.ctext = Some("Welcome to N7LEM\n".into());
        let (ts, _cancel) = crate::test_util::spawn_station_with_config(config);
        let services = ServiceHandles::default();
        let make = factory(
            &ts.station_view(),
            &ts.handles(),
            &ts.users,
            &ts.messagesd,
            &ts.mheard,
            &services,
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
        let mut config = urf_config::testing::config();
        config.services.get_or_insert_with(Default::default).convers =
            Some(urf_config::ConversConfig::default());
        let (ts, _cancel) = crate::test_util::spawn_station_with_config(config);
        let (conferences, _fake) = chatd_client::test_util::fake_conferences().await;
        let services = ServiceHandles { conferences: Some(conferences), ..Default::default() };
        let make = factory(
            &ts.station_view(),
            &ts.handles(),
            &ts.users,
            &ts.messagesd,
            &ts.mheard,
            &services,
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
                    "AC BYE CMS CONNECT CONVERS DATE DUMP EXIT FLMSG HELP IDLETIME INFO LINKED LINKS\n",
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

    #[tokio::test]
    async fn the_node_offers_the_bbs_only_when_it_is_configured() {
        let (ts, _cancel) = spawn_station();
        for (services, listing) in [
            (
                ServiceHandles::default(),
                concat!(
                    "AC BYE CMS CONNECT DATE DUMP EXIT FLMSG HELP IDLETIME INFO LINKED LINKS LISTEN\n",
                    "MHEARD MHL MHLV MHU MHUV MHV NODES PACLEN PASSWORD PORTS QUIT ROUTES STATS\n",
                    "USERS VERSION WP\n",
                ),
            ),
            (
                ServiceHandles {
                    bbs_config: Some(crate::bbs::BbsConfig::default()),
                    ..Default::default()
                },
                concat!(
                    "AC BBS BYE CMS CONNECT DATE DUMP EXIT FLMSG HELP IDLETIME INFO LINKED LINKS\n",
                    "LISTEN MHEARD MHL MHLV MHU MHUV MHV NODES PACLEN PASSWORD PORTS QUIT ROUTES\n",
                    "STATS USERS VERSION WP\n",
                ),
            ),
        ] {
            let make = factory(
                &ts.station_view(),
                &ts.handles(),
                &ts.users,
                &ts.messagesd,
                &ts.mheard,
                &services,
            );
            let mut state = test_state();
            let mut mode = make(&state).await.expect("node factory always succeeds");
            let mut io = MockIo::with_input(vec!["?"]);
            mode.run(io.tty(), &mut state).await;
            assert_eq!(io.take_output().await, ["N7LEM > ", listing, "N7LEM > "]);
        }
    }

    async fn listing(config: urf_config::Config) -> Vec<String> {
        let (ts, _cancel) = crate::test_util::spawn_station_with_config(config);
        let make = factory(
            &ts.station_view(),
            &ts.handles(),
            &ts.users,
            &ts.messagesd,
            &ts.mheard,
            &ServiceHandles::default(),
        );
        let mut state = test_state();
        let mut mode = make(&state).await.expect("node factory always succeeds");
        let mut io = MockIo::with_input(vec!["?"]);
        mode.run(io.tty(), &mut state).await;
        io.take_output().await
    }

    #[tokio::test]
    async fn a_station_with_a_netrom_node_has_the_netrom_commands() {
        let mut config = urf_config::testing::config();
        config.netrom = Some(identity::Netrom { id: id("N7LEM-3"), routes: Vec::new() });
        assert_eq!(
            listing(config).await,
            [
                "N7LEM > ",
                concat!(
                    "AC BYE CMS CONNECT DATE DUMP EXIT FLMSG HELP IDLETIME INFO LINKED LINKS LISTEN\n",
                    "MHEARD MHL MHLV MHU MHUV MHV NC NNODES NODES NROUTES PACLEN PASSWORD PORTS QUIT\n",
                    "ROUTES STATS USERS VERSION WP\n",
                ),
                "N7LEM > ",
            ]
        );
    }

    #[tokio::test]
    async fn a_station_with_a_rose_node_has_the_rose_commands() {
        let mut config = urf_config::testing::config();
        config.rose = Some(identity::Rose {
            node: urf::rose::wire::Node {
                ax25: id("N7LEM"),
                address: "3100555123".parse::<urf::rose::Address>().unwrap(),
                coverage: Vec::new(),
                far_ends: urf::rose::wire::FarEnds::default(),
            },
            routes: Vec::new(),
            named_nodes: Vec::new(),
        });
        assert_eq!(
            listing(config).await,
            [
                "N7LEM > ",
                concat!(
                    "AC BYE CMS CONNECT DATE DUMP EXIT FLMSG HELP IDLETIME INFO LINKED LINKS LISTEN\n",
                    "MHEARD MHL MHLV MHU MHUV MHV NODES PACLEN PASSWORD PORTS QUIT RC RNODES ROUTES\n",
                    "RROUTES STATS USERS VERSION WP\n",
                ),
                "N7LEM > ",
            ]
        );
    }

    #[tokio::test]
    async fn a_station_with_a_flexnet_node_has_the_flexnet_commands() {
        let mut config = urf_config::testing::config();
        config.flexnet = config_with_every_network().flexnet;
        assert_eq!(
            listing(config).await,
            [
                "N7LEM > ",
                concat!(
                    "AC BYE CMS CONNECT DATE DUMP EXIT FC FLMSG FNODES FROUTES HELP IDLETIME INFO\n",
                    "LINKED LINKS LISTEN MHEARD MHL MHLV MHU MHUV MHV NODES PACLEN PASSWORD PORTS\n",
                    "QUIT ROUTES STATS USERS VERSION WP\n",
                ),
                "N7LEM > ",
            ]
        );
    }

    #[tokio::test]
    async fn a_definition_is_collected_without_a_prompt_until_end() {
        let (ts, _cancel) = spawn_station();
        let services = ServiceHandles::default();
        let make = factory(
            &ts.station_view(),
            &ts.handles(),
            &ts.users,
            &ts.messagesd,
            &ts.mheard,
            &services,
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
                "ubbnode 0.1.0\n",
                "N7LEM > ",
                "73 de N7LEM\n",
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
            &ts.users,
            &ts.messagesd,
            &ts.mheard,
            &services,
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
