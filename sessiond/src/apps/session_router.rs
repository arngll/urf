// SPDX-License-Identifier: MIT

//! Router for incoming engine sessions.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! [`ServiceRouter`] answers an incoming session as the service the
//! caller asked for: it resolves the called callsign against
//! [`Destinations`], registers the session, and spawns
//! [`radio::handle_radio_session`] over the connection's [`Circuit`]
//! in that service's mode.  A callsign no service claims reaches the
//! node, as it always did.

use crate::apps::radio;
use crate::apps::session::mode::Machinery;
use crate::apps::session::mode::Next;
use crate::core::session::{Answered, Destinations, Info, Router, Service};
use crate::core::sessions::{Origin, SessionRecord};
use crate::core::transport::{Address, Protocol};
use crate::protocol::transport::Circuit;
use crate::types::station;

/// Answers incoming sessions as the service the caller asked for.
pub struct ServiceRouter {
    destinations: Destinations,
    machinery: Machinery,
    auth: crate::apps::auth::AuthService,
    messages: crate::store::message::Handle,
    mheard: crate::store::mheard::Handle,
    chat: Option<crate::core::services::chat::Handle>,
}

impl ServiceRouter {
    /// Create the router over a station's destination table.
    pub fn new(
        destinations: Destinations,
        machinery: Machinery,
        auth: crate::apps::auth::AuthService,
        messages: crate::store::message::Handle,
        mheard: crate::store::mheard::Handle,
        chat: Option<crate::core::services::chat::Handle>,
    ) -> Self {
        Self { destinations, machinery, auth, messages, mheard, chat }
    }

    async fn answer_chat_link(
        &self,
        service: &Service,
        caller: &station::Id,
        circuit: Circuit,
    ) -> Option<Circuit> {
        match (service, &self.chat) {
            (Service::Chat, Some(chat)) => chat.answer(caller, circuit).await.err(),
            _ => Some(circuit),
        }
    }

    fn may_transmit_unproved(&self, info: &Info) -> bool {
        let Address::Socket(listener) = &info.local else { return true };
        self.machinery
            .maker
            .station()
            .config
            .services
            .as_ref()
            .map_or_else(crate::types::config::Transmit::default, |services| {
                services.transmit_at(listener)
            })
            .allows(listener)
    }
}

/// The callsign a session runs for: the operator the engine names
/// behind the circuit, else the caller's station.
///
/// An X.121 number is no callsign, so a ROSE caller the engine names
/// no operator for is declined rather than given a session under a
/// name that is not theirs.
fn caller(info: &Info) -> Option<station::Id> {
    if let Some(user) = &info.user {
        return Some(user.clone());
    }
    match &info.remote {
        Address::Station(id) => Some(id.clone()),
        Address::X121(_) | Address::Socket(_) => None,
    }
}

#[async_trait::async_trait]
impl Router for ServiceRouter {
    async fn route(&self, info: Info, circuit: Circuit) -> Answered {
        let Some(user) = caller(&info) else {
            log::warn!("{} called {}: no callsign to run a session for", info.remote, info.local);
            circuit.disconnect();
            return Answered::Refused;
        };
        if matches!(info.protocol, Protocol::Netrom | Protocol::Inp3 | Protocol::Rose) {
            let heard = crate::types::mheard::Heard {
                id: user.clone(),
                port: info.port.clone(),
                mode: crate::types::mheard::Mode::Connected,
                timestamp: self.machinery.clock.now(),
                digis: Vec::new(),
                frequency: None,
                locator: None,
            };
            if let Err(e) = self.mheard.update(&heard) {
                log::warn!("heard-stations store: {e}");
            }
        }
        let my_id = match &info.local {
            Address::Station(id) => id.clone(),
            Address::X121(_) | Address::Socket(_) => self.machinery.node_id.clone(),
        };
        let inet = matches!(info.protocol, Protocol::Telnet | Protocol::Ssh);
        if self.auth.is_disabled(user.operator()) {
            log::info!("{user} called {}: refused, the station is barred", info.local);
            if info.protocol != Protocol::Sftp {
                let ending: &[u8] = if inet { b".\r\n" } else { b".\r" };
                let mut line = format!("{user} is not allowed here").into_bytes();
                line.extend_from_slice(ending);
                let _ = circuit.send(bytes::Bytes::from(line)).await;
            }
            circuit.disconnect();
            return Answered::Refused;
        }
        if info.protocol == Protocol::Sftp {
            let sftp = crate::apps::ssh::sftp::SftpSession::new(
                self.messages.clone(),
                self.machinery.node_id.clone(),
                user.operator().clone(),
            );
            tokio::spawn(crate::apps::ssh::sftp::serve(sftp, circuit));
            return Answered::Transfer;
        }

        let service = self.destinations.service_for(&info.local, info.service.as_ref());
        let Some(circuit) = self.answer_chat_link(&service, &user, circuit).await else {
            return Answered::Transfer;
        };
        let initial = mode_for(service, &user, info.protocol, self.machinery.maker.station());

        let record = SessionRecord {
            remote: Some(info.remote.clone()),
            circuit: Some(info.circuit),
            port: info.port.clone(),
            ..SessionRecord::new(
                user.clone(),
                my_id,
                Origin::Engine(info.protocol),
                std::time::Instant::now(),
            )
        };
        let session_key = self.machinery.sessions.insert(record);
        let proven = if info.authenticated {
            if self.auth.is_sysop(user.operator()) {
                crate::apps::session::Proven::Sysop
            } else {
                crate::apps::session::Proven::Callsign
            }
        } else if self.may_transmit_unproved(&info) {
            crate::apps::session::Proven::Nothing
        } else {
            crate::apps::session::Proven::ListeningOnly
        };
        let machinery = self.machinery.clone();
        tokio::spawn(async move {
            let () = radio::handle_radio_session(
                machinery,
                radio::Answered {
                    key: session_key,
                    remote: user,
                    circuit,
                    protocol: info.protocol,
                    local_echo: info.local_echo,
                    initial,
                    proven,
                },
            )
            .await;
        });
        Answered::Session(session_key)
    }
}

/// The mode a session answered by `service` starts in.
fn mode_for(
    service: Service,
    user: &station::Id,
    protocol: Protocol,
    station: &crate::apps::session::mode::StationView,
) -> Next {
    use crate::core::transport::Endpoint;
    use crate::types::config::services::GatewayCall;
    match service {
        Service::Node => Next::Node,
        Service::Bbs => Next::Bbs,
        Service::Chat => Next::Chat,
        Service::Convers => Next::Convers,
        Service::Abtp => Next::Abtp,
        Service::Spawn(cfg) => Next::Spawn(cfg),
        Service::Gateway(cfg) => Next::Call(match &cfg.call {
            GatewayCall::Ax25 { port, dst, via } => Endpoint::Ax25 {
                port: Some(port.clone()),
                dst: dst.clone(),
                via: via.clone(),
                src: crate::apps::session::calling_as(
                    Some(Origin::Engine(protocol)),
                    user,
                    &station.my_id,
                    station.config.node_ax25_callsign(),
                ),
            },
            GatewayCall::Netrom { dst } => {
                Endpoint::Netrom { dst: dst.clone(), user: user.clone() }
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::test_helpers::spawn_station;
    use crate::core::transport::CircuitId;
    use crate::core::transport::Protocol;
    use crate::test_util::who;
    use std::sync::Arc;

    fn incoming(protocol: Protocol) -> Info {
        Info {
            remote: Address::Station(station::Id::parse("VK2DOT").unwrap()),
            local: Address::Station(station::Id::parse("N7LEM").unwrap()),
            user: None,
            authenticated: false,
            local_echo: false,
            protocol,
            port: None,
            circuit: CircuitId(7),
            service: None,
        }
    }

    fn router(
        ts: &crate::apps::test_helpers::TestStation,
        destinations: Destinations,
    ) -> ServiceRouter {
        chat_router(ts, destinations, None)
    }

    fn chat_router(
        ts: &crate::apps::test_helpers::TestStation,
        destinations: Destinations,
        chat: Option<crate::core::services::chat::Handle>,
    ) -> ServiceRouter {
        ServiceRouter::new(
            destinations,
            Machinery {
                clock: crate::types::time::Clock::fixed(jiff::Timestamp::constant(
                    1_700_000_000,
                    0,
                )),
                maker: ts.maker(),
                app_modes: ts.app_modes(),
                sessions: ts.sessions.clone(),
                node_id: ts.my_id.clone(),
            },
            ts.auth.clone(),
            ts.messages.clone(),
            ts.mheard.clone(),
            chat,
        )
    }

    #[tokio::test]
    async fn a_caller_over_a_circuit_is_heard() {
        let (ts, _cancel) = spawn_station();
        let over = |protocol, user: &str| Info {
            user: Some(station::Id::parse(user).unwrap()),
            ..incoming(protocol)
        };
        for (protocol, user) in
            [(Protocol::Netrom, "VK2DOT-7"), (Protocol::Rose, "G8BPQ-1"), (Protocol::Ax25, "N7LEM")]
        {
            let (near, _far) = crate::protocol::transport::pair(4);
            router(&ts, Destinations::default()).route(over(protocol, user), near).await;
        }

        let mut heard: Vec<_> = ts
            .mheard
            .all_entries()
            .unwrap()
            .into_iter()
            .map(|e| (e.id.to_string(), e.last_heard))
            .collect();
        heard.sort();
        assert_eq!(
            heard,
            [
                ("G8BPQ-1".to_owned(), jiff::Timestamp::constant(1_700_000_000, 0)),
                ("VK2DOT-7".to_owned(), jiff::Timestamp::constant(1_700_000_000, 0))
            ],
            "a circuit says who called; an AX.25 caller is heard on the air, where the monitor has it"
        );
    }

    pub(super) async fn heard_until(
        far: &mut crate::protocol::transport::Circuit,
        needle: &[u8],
    ) -> Vec<u8> {
        use crate::protocol::transport::Received;
        let mut heard = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !heard.windows(needle.len()).any(|w| w == needle) {
                match far.recv().await {
                    Ok(Received::Data(data)) => heard.extend_from_slice(&data),
                    other => panic!(
                        "expected data, got {other:?} after {:?}",
                        String::from_utf8_lossy(&heard)
                    ),
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("no {needle:?} within five seconds: {:?}", String::from_utf8_lossy(&heard))
        });
        heard
    }

    #[tokio::test]
    async fn a_rose_caller_runs_a_session_as_the_operator_the_engine_names() {
        let (ts, _cancel) = spawn_station();
        let remote = Address::X121(crate::types::rose::Address::parse("2080110001").unwrap());
        let info = Info {
            remote: remote.clone(),
            local: Address::X121(crate::types::rose::Address::parse("2043651001").unwrap()),
            user: Some(station::Id::parse("VK2DOT-7").unwrap()),
            ..incoming(Protocol::Rose)
        };
        let (near, _far) = crate::protocol::transport::pair(4);
        router(&ts, Destinations::default()).route(info, near).await;

        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].record.user, station::Id::parse("VK2DOT-7").unwrap());
        assert_eq!(snapshot[0].record.my_id, ts.my_id);
        assert_eq!(snapshot[0].record.origin, Origin::Engine(Protocol::Rose));
        assert_eq!(snapshot[0].record.remote, Some(remote));
    }

    #[tokio::test]
    async fn a_caller_with_no_callsign_is_declined_rather_than_answered() {
        let (ts, _cancel) = spawn_station();
        let info = Info {
            remote: Address::X121(crate::types::rose::Address::parse("2080110001").unwrap()),
            local: Address::X121(crate::types::rose::Address::parse("2043651001").unwrap()),
            ..incoming(Protocol::Rose)
        };
        let (near, mut far) = crate::protocol::transport::pair(4);
        router(&ts, Destinations::default()).route(info, near).await;

        assert_eq!(ts.sessions.view().len(), 0);
        assert_eq!(
            far.recv().await,
            Ok(crate::protocol::transport::Received::Closed(
                crate::protocol::transport::Close::normal()
            ))
        );
    }

    #[tokio::test]
    async fn incoming_session_is_registered() {
        let (ts, _cancel) = spawn_station();
        let router = router(&ts, Destinations::default());

        let (near, _far) = crate::protocol::transport::pair(4);
        router.route(incoming(Protocol::Ax25), near).await;

        assert_eq!(ts.sessions.view().len(), 1);
        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.origin, Origin::Engine(Protocol::Ax25));
        assert_eq!(snapshot[0].record.user.to_string(), "VK2DOT");
        assert_eq!(snapshot[0].record.circuit, Some(CircuitId(7)));
        assert_eq!(snapshot[0].record.port, None);
    }

    #[tokio::test]
    async fn circuit_kind_registers_circuit_origin() {
        let (ts, _cancel) = spawn_station();
        let router = router(&ts, Destinations::default());

        let (near, _far) = crate::protocol::transport::pair(4);
        router.route(incoming(Protocol::Netrom), near).await;

        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.origin, Origin::Engine(Protocol::Netrom));
        assert_eq!(
            snapshot[0].record.remote,
            Some(Address::Station(station::Id::parse("VK2DOT").unwrap()))
        );
    }

    #[tokio::test]
    async fn a_radio_caller_at_the_node_hears_the_connect_text_then_the_prompt() {
        for protocol in [Protocol::Ax25, Protocol::Netrom] {
            let mut config = crate::test_util::test_config();
            config.station.ctext = Some("Welcome to N7LEM\n".into());
            let (ts, _cancel) = crate::apps::test_helpers::spawn_station_with_config(config);
            let router = router(&ts, Destinations::default());
            let (near, mut far) = crate::protocol::transport::pair(16);
            router.route(incoming(protocol), near).await;

            assert_eq!(
                String::from_utf8_lossy(&heard_until(&mut far, b"N7LEM > ").await),
                "Welcome to N7LEM\rN7LEM > ",
                "{protocol:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_caller_reaching_a_gateway_is_joined_to_the_call_it_places() {
        use crate::types::config::services::{
            Address as Reached, GatewayCall, GatewayServiceConfig,
        };
        let id = |s: &str| station::Id::parse(s).unwrap();
        let mut config = crate::test_util::test_config();
        config.services.get_or_insert_with(Default::default).gateway = vec![GatewayServiceConfig {
            name: crate::types::config::services::Name::parse("RMS").unwrap(),
            call: GatewayCall::Ax25 {
                port: "hf0".into(),
                dst: id("GB7XYZ-10"),
                via: vec![id("RELAY")],
            },
            address: vec![Reached::Ax25 {
                id: id("N7LEM-10"),
                ports: crate::types::config::services::Ports::Every,
            }],
        }];
        let (mut ts, _cancel) = crate::apps::test_helpers::spawn_station_with_config(config);
        let (calls_tx, mut calls) = tokio::sync::mpsc::channel(1);
        ts.connector = Arc::new(crate::apps::test_helpers::Double::answering(calls_tx));
        let router = router(&ts, Destinations::from_config(&ts.config).unwrap());
        let (near, mut far) = crate::protocol::transport::pair(16);
        router
            .route(
                Info { local: Address::Station(id("N7LEM-10")), ..incoming(Protocol::Ax25) },
                near,
            )
            .await;

        let (endpoint, _gb7xyz) =
            tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
                .await
                .expect("the gateway places its call")
                .unwrap();
        assert_eq!(
            endpoint,
            crate::core::transport::Endpoint::Ax25 {
                port: Some("hf0".into()),
                dst: id("GB7XYZ-10"),
                via: vec![id("RELAY")],
                src: id("VK2DOT-15"),
            }
        );
        assert_eq!(heard_until(&mut far, b"Connected\r").await, b"Connected\r");
    }

    fn chat_at_n7lem_4() -> crate::types::station::Config {
        use crate::types::config::ChatConfig;
        use crate::types::config::services::{Address as Reached, Ports};
        let mut config = crate::test_util::test_config();
        config.services.get_or_insert_with(Default::default).chat = Some(ChatConfig {
            address: vec![Reached::Ax25 {
                id: station::Id::parse("N7LEM-4").unwrap(),
                ports: Ports::Every,
            }],
            ..ChatConfig::default()
        });
        config
    }

    fn chat_linked_to_vk2dot(
        cancel: tokio_util::sync::CancellationToken,
    ) -> crate::core::services::chat::Handle {
        let id = |s: &str| station::Id::parse(s).unwrap();
        crate::core::services::chat::spawn_chat_task(
            crate::chat::Config {
                enabled: true,
                node_id: id("N7LEM"),
                node_alias: None,
                welcome_msg: String::new(),
                links: vec![crate::chat::engine::LinkCfg { id: id("VK2DOT"), alias: None }],
            },
            Arc::new(crate::apps::test_helpers::Double::default()),
            cancel,
        )
    }

    #[tokio::test]
    #[ignore]
    async fn a_chat_link_s_node_calling_the_chat_service_is_answered_as_a_link() {
        let (ts, cancel) = crate::apps::test_helpers::spawn_station_with_config(chat_at_n7lem_4());
        let chat = chat_linked_to_vk2dot(cancel.clone());
        let router = chat_router(&ts, Destinations::from_config(&ts.config).unwrap(), Some(chat));
        let (near, mut far) = crate::protocol::transport::pair(16);
        let at_chat = Info {
            local: Address::Station(station::Id::parse("N7LEM-4").unwrap()),
            ..incoming(Protocol::Ax25)
        };

        assert_eq!(router.route(at_chat, near).await, Answered::Transfer);
        assert_eq!(ts.sessions.view().len(), 0);
        far.send(bytes::Bytes::from_static(b"*RTL\r")).await.unwrap();
        let keepalive = format!("noded-{}\r", env!("CARGO_PKG_VERSION"));
        let heard = heard_until(&mut far, keepalive.as_bytes()).await;
        assert_eq!(heard, format!("OK\r\x01KN7LEM VK2DOT {keepalive}").into_bytes());
    }

    #[tokio::test]
    async fn a_caller_at_the_chat_service_that_is_no_chat_link_is_a_chat_user() {
        let (ts, cancel) = crate::apps::test_helpers::spawn_station_with_config(chat_at_n7lem_4());
        let chat = chat_linked_to_vk2dot(cancel.clone());
        let router = chat_router(&ts, Destinations::from_config(&ts.config).unwrap(), Some(chat));
        let (near, _far) = crate::protocol::transport::pair(16);
        let at_chat = Info {
            remote: Address::Station(station::Id::parse("G4ABC").unwrap()),
            local: Address::Station(station::Id::parse("N7LEM-4").unwrap()),
            ..incoming(Protocol::Ax25)
        };

        let answered = router.route(at_chat, near).await;

        assert!(matches!(answered, Answered::Session(_)));
        assert_eq!(ts.sessions.view().len(), 1);
    }

    #[tokio::test]
    async fn a_disabled_station_is_refused_over_the_air() {
        let (ts, _cancel) = spawn_station();
        ts.auth.set_flags(&who("VK2DOT"), crate::identity::Flags::DISABLED).unwrap();
        let (near, mut far) = crate::protocol::transport::pair(16);
        let answered =
            router(&ts, Destinations::default()).route(incoming(Protocol::Ax25), near).await;

        assert_eq!(answered, Answered::Refused);
        assert_eq!(heard_until(&mut far, b"\r").await, b"VK2DOT is not allowed here.\r");
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Ok(crate::protocol::transport::Received::Data(_)) = far.recv().await {}
        })
        .await
        .expect("the circuit ends");
        assert_eq!(ts.sessions.view().len(), 0, "a refused station is no session");
    }

    #[tokio::test]
    async fn a_station_disabled_for_something_else_is_still_refused() {
        let (ts, _cancel) = spawn_station();
        ts.auth
            .set_flags(
                &who("VK2DOT"),
                crate::identity::Flags::KEY_ONLY | crate::identity::Flags::DISABLED,
            )
            .unwrap();
        let (near, mut far) = crate::protocol::transport::pair(16);
        let answered =
            router(&ts, Destinations::default()).route(incoming(Protocol::Ax25), near).await;

        assert_eq!(answered, Answered::Refused);
        assert_eq!(heard_until(&mut far, b"\r").await, b"VK2DOT is not allowed here.\r");
    }

    #[tokio::test]
    async fn a_station_that_is_not_disabled_is_let_in() {
        let (ts, _cancel) = spawn_station();
        ts.auth.set_flags(&who("VK2DOT"), crate::identity::Flags::KEY_ONLY).unwrap();
        let (near, mut far) = crate::protocol::transport::pair(16);
        let answered =
            router(&ts, Destinations::default()).route(incoming(Protocol::Ax25), near).await;

        let Answered::Session(key) = answered else { panic!("a session, not {answered:?}") };
        assert_eq!(ts.sessions.view().snapshot()[0].key, key, "answered before route returned");
        heard_until(&mut far, b"N7LEM > ").await;
    }

    #[tokio::test]
    async fn a_radio_caller_is_not_echoed() {
        for protocol in [Protocol::Ax25, Protocol::Netrom] {
            let (ts, _cancel) = spawn_station();
            let (near, mut far) = crate::protocol::transport::pair(16);
            router(&ts, Destinations::default()).route(incoming(protocol), near).await;
            heard_until(&mut far, b"N7LEM > ").await;

            far.send(bytes::Bytes::from_static(b"V\r")).await.unwrap();

            assert_eq!(
                String::from_utf8_lossy(&heard_until(&mut far, b"N7LEM > ").await),
                format!("noded {}\rN7LEM > ", env!("CARGO_PKG_VERSION")),
                "{protocol:?}"
            );
        }
    }
}

#[cfg(test)]
mod terminal_tests {
    use crate::apps::session::mode::AppModes;
    use std::sync::Arc;
    use std::time::Duration;

    use super::tests::heard_until;
    use super::*;
    use crate::apps::test_helpers::{TestStation, spawn_station, spawn_station_with_config};
    use crate::core::transport::{CircuitId, Protocol};
    use crate::protocol::transport::{Received, pair};
    use crate::test_util::who;

    fn terminal(protocol: Protocol, user: &str, local: &str) -> Info {
        answering(protocol, user, local, "telnet")
    }

    fn answering(protocol: Protocol, user: &str, local: &str, service: &str) -> Info {
        Info {
            remote: Address::Socket("192.0.2.7:40522".parse().unwrap()),
            local: Address::Socket(local.parse().unwrap()),
            user: Some(station::Id::parse(user).unwrap()),
            authenticated: true,
            local_echo: false,
            protocol,
            port: None,
            circuit: CircuitId(11),
            service: Some(crate::types::config::services::Name::parse(service).unwrap()),
        }
    }

    fn router(
        ts: &TestStation,
        destinations: Destinations,
        app_modes: Arc<AppModes>,
    ) -> ServiceRouter {
        ServiceRouter::new(
            destinations,
            Machinery {
                clock: crate::types::time::Clock::fixed(jiff::Timestamp::constant(
                    1_700_000_000,
                    0,
                )),
                maker: ts.maker(),
                app_modes,
                sessions: ts.sessions.clone(),
                node_id: ts.my_id.clone(),
            },
            ts.auth.clone(),
            ts.messages.clone(),
            ts.mheard.clone(),
            None,
        )
    }

    #[tokio::test]
    async fn a_telnet_caller_that_echoes_locally_is_not_echoed() {
        let (ts, _cancel) = spawn_station();
        let (near, mut far) = pair(16);
        let mut info = terminal(Protocol::Telnet, "K1ABC", "127.0.0.1:8010");
        info.local_echo = true;
        router(&ts, Destinations::default(), ts.app_modes()).route(info, near).await;
        heard_until(&mut far, b"N7LEM > ").await;

        far.send(bytes::Bytes::from_static(b"V\r")).await.unwrap();

        assert_eq!(
            String::from_utf8_lossy(&heard_until(&mut far, b"N7LEM > ").await),
            format!("noded {}\r\nN7LEM > ", env!("CARGO_PKG_VERSION")),
        );
    }
    #[tokio::test]
    async fn a_telnet_caller_hears_the_connect_text_and_the_prompt_in_crlf_and_their_own_typing() {
        let mut config = crate::test_util::test_config();
        config.station.ctext = Some("Welcome to N7LEM\n".into());
        let (ts, _cancel) = spawn_station_with_config(config);
        let (near, mut far) = pair(16);
        router(&ts, Destinations::default(), ts.app_modes())
            .route(terminal(Protocol::Telnet, "K1ABC", "127.0.0.1:8010"), near)
            .await;
        assert_eq!(heard_until(&mut far, b"N7LEM > ").await, b"Welcome to N7LEM\r\nN7LEM > ");

        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.user, station::Id::parse("K1ABC").unwrap());
        assert_eq!(snapshot[0].record.origin, Origin::Engine(Protocol::Telnet));
        assert_eq!(
            snapshot[0].record.remote,
            Some(Address::Socket("192.0.2.7:40522".parse().unwrap()))
        );

        far.send(bytes::Bytes::from_static(b"HELP\r")).await.unwrap();
        assert_eq!(
            String::from_utf8_lossy(&heard_until(&mut far, b"N7LEM > ").await),
            concat!(
                "HELP\r\n",
                "Session:\r\n",
                "  B[YE]       Disconnect from node\r\n",
                "  C[ONNECT]   Connect to a station or X.121 address\r\n",
                "  EX[IT]      Disconnect from node\r\n",
                "  IDLE[TIME]  Set idle timeout\r\n",
                "  LIS[TEN]    Set listen ports\r\n",
                "  PAC[LEN]    Set packet length\r\n",
                "  PASS[WORD]  Authenticate as sysop\r\n",
                "  Q[UIT]      Disconnect from node\r\n",
                "Info:\r\n",
                "  ?           List the command names\r\n",
                "  DATE        Current date and time\r\n",
                "  DUMP        Diagnostic dump\r\n",
                "  H[ELP]      Display available commands\r\n",
                "  I[NFO]      Node information\r\n",
                "  LINKED      Gateway sessions\r\n",
                "  S[TATS]     Port statistics\r\n",
                "  U[SERS]     Active sessions\r\n",
                "  V[ERSION]   Software version\r\n",
                "NET/ROM:\r\n",
                "  L[INKS]     Live links and circuits\r\n",
                "  N[ODES]     NET/ROM nodes\r\n",
                "  R[OUTES]    NET/ROM neighbors\r\n",
                "Ports:\r\n",
                "  MHL         Heard stations (local time)\r\n",
                "  MHLV        Heard stations (verbose, local time)\r\n",
                "  MHU         Heard stations (UTC)\r\n",
                "  MHUV        Heard stations (verbose, UTC)\r\n",
                "  MHV         Heard stations (verbose, local time)\r\n",
                "  M[HEARD]    Heard stations list\r\n",
                "  P[ORTS]     Configured ports\r\n",
                "Services:\r\n",
                "  CMS         CMS server status\r\n",
                "  FLMSG       FLMSG integration status\r\n",
                "  WP          White Pages lookup\r\n",
                "Abbreviations:\r\n",
                "  CAL         date\r\n",
                "  NC          connect\r\n",
                "  TIME        date\r\n",
                "  WHO         users\r\n",
                "N7LEM > ",
            ),
            "the caller's typing is echoed in CRLF"
        );

        far.send(bytes::Bytes::from_static(b"BYE\r")).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Ok(Received::Data(_)) = far.recv().await {}
        })
        .await
        .expect("BYE ends the circuit");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(ts.sessions.view().len(), 0, "the session is deregistered");
    }

    #[tokio::test]
    async fn a_disabled_station_is_refused_on_a_terminal() {
        let (ts, _cancel) = spawn_station();
        ts.auth.set_flags(&who("K1ABC"), crate::identity::Flags::DISABLED).unwrap();
        let (near, mut far) = pair(16);
        let answered = router(&ts, Destinations::default(), ts.app_modes())
            .route(terminal(Protocol::Telnet, "K1ABC", "127.0.0.1:8010"), near)
            .await;

        assert_eq!(answered, Answered::Refused);
        assert_eq!(heard_until(&mut far, b"\n").await, b"K1ABC is not allowed here.\r\n");
        assert_eq!(ts.sessions.view().len(), 0, "a refused station is no session");
    }

    #[tokio::test]
    async fn a_callsign_holding_the_sysop_role_is_sysop_on_a_terminal_circuit_and_nowhere_else() {
        let (ts, _cancel) = spawn_station_with_config(crate::test_util::test_config_with_bbs());
        ts.auth.grant(&who("K1ABC"), crate::identity::Role::Sysop).unwrap();
        let stores = ts.store_handles();
        let services = crate::apps::ServiceHandles {
            forward: Some(crate::apps::bbs::controller::tests_support::forward_for(
                &stores.messages,
                &stores.profiles,
                &stores.wp,
                &stores.hadr,
            )),
            bbs_config: crate::mail::BbsConfig::from_station_config(&ts.config),

            ..Default::default()
        };
        let app_modes = Arc::new(crate::apps::app_modes(
            &ts.station_view(),
            &ts.engine_handles(),
            &stores,
            &services,
            &ts.auth,
        ));
        let router = router(&ts, Destinations::default(), app_modes);

        for (user, marked) in [("K1ABC", " [Sysop]"), ("W1AW", "")] {
            let (near, mut far) = pair(16);
            router.route(terminal(Protocol::Ssh, user, "127.0.0.1:8022"), near).await;
            heard_until(&mut far, b"N7LEM > ").await;
            far.send(bytes::Bytes::from_static(b"BBS\r")).await.unwrap();
            let welcome = format!("Welcome to the BBS, {user}{marked}.");
            heard_until(&mut far, welcome.as_bytes()).await;
            far.disconnect();
        }
    }

    #[tokio::test]
    async fn a_spawn_port_runs_its_program_over_a_terminal_circuit() {
        let mut config = crate::test_util::test_config();
        config.services.get_or_insert_with(Default::default).spawn =
            vec![crate::types::config::services::SpawnServiceConfig {
                name: crate::types::config::services::Name::parse("ECHO").unwrap(),
                program: crate::types::config::services::Program::parse("/bin/cat").unwrap(),
                args: Vec::new(),
                address: vec![crate::types::config::services::Address::Tcp(
                    crate::types::config::services::TcpBinding {
                        addr: "127.0.0.1:8023".parse().unwrap(),
                        tls: None,
                    },
                )],
            }];
        let (ts, _cancel) = spawn_station_with_config(config);
        let destinations = Destinations::from_config(&ts.config).unwrap();
        let (near, mut far) = pair(16);
        router(&ts, destinations, ts.app_modes())
            .route(answering(Protocol::Telnet, "K1ABC", "127.0.0.1:8023", "ECHO"), near)
            .await;
        far.send(bytes::Bytes::from_static(b"hello\r")).await.unwrap();
        assert_eq!(
            String::from_utf8_lossy(&heard_until(&mut far, b"hello\r\nhello\r\n").await),
            "hello\r\nhello\r\n"
        );
    }

    #[tokio::test]
    async fn an_sftp_circuit_is_answered_by_the_mailbox_sftp_server() {
        let (ts, _cancel) = spawn_station();
        let (near, mut far) = pair(16);
        router(&ts, Destinations::default(), ts.app_modes())
            .route(terminal(Protocol::Sftp, "K1ABC", "127.0.0.1:8022"), near)
            .await;
        far.send(bytes::Bytes::from_static(&[0, 0, 0, 5, 1, 0, 0, 0, 3])).await.unwrap();
        let reply = heard_until(&mut far, &[2, 0, 0, 0, 3]).await;
        assert_eq!(&reply[4..9], &[2, 0, 0, 0, 3], "SSH_FXP_VERSION 3: {reply:?}");
        assert_eq!(ts.sessions.view().len(), 0, "an SFTP circuit is not a node session");
    }

    #[test]
    fn a_station_that_arrived_over_the_air_may_transmit_having_proved_nothing() {
        let (ts, _) = spawn_station();
        let router = router(&ts, Destinations::default(), ts.app_modes());
        let mut arrival = terminal(Protocol::Telnet, "K1ABC", "127.0.0.1:8010");
        arrival.remote = Address::Station(station::Id::parse("VK2DOT").unwrap());
        arrival.local = Address::Station(station::Id::parse("N7LEM").unwrap());
        arrival.protocol = Protocol::Ax25;
        assert!(
            router.may_transmit_unproved(&arrival),
            "a station on the air gains nothing by the hop through us"
        );
    }

    #[test]
    fn a_caller_who_proved_nothing_transmits_from_a_loopback_listener_only() {
        let (ts, _) = spawn_station();
        let router = router(&ts, Destinations::default(), ts.app_modes());
        assert!(
            router.may_transmit_unproved(&terminal(Protocol::Telnet, "K1ABC", "127.0.0.1:8010")),
            "a listener on loopback serves the operator's own machine"
        );
        assert!(
            !router.may_transmit_unproved(&terminal(Protocol::Telnet, "K1ABC", "192.0.2.1:8010")),
            "anyone at all can reach a listener on a public address"
        );
    }
}
