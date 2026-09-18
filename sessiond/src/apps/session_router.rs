// SPDX-License-Identifier: MIT

//! Placeholder router for incoming engine sessions.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! [`ServiceRouter`] answers an incoming session as the service the
//! caller asked for: it resolves the called callsign against
//! [`Destinations`], registers the session, and spawns
//! [`radio::handle_radio_session`] over the connection's [`Adapter`]
//! in that service's mode.  A callsign no service claims reaches the
//! node, as it always did.

use std::sync::Arc;

use crate::apps::radio;
use crate::apps::session::mode::{AppModes, Maker};
use crate::apps::session::mode::{Next, SpawnCommand};
use crate::apps::tty::TtyIo;
use crate::core::session::{Answered, Destinations, Info, Router, Service};
use crate::core::sessions::{Origin, SessionRecord, Sessions};
use crate::core::transport::{Address, Protocol};
use crate::protocol::transport::Adapter;
use crate::types::station;

/// Answers incoming sessions as the service the caller asked for.
pub struct ServiceRouter {
    destinations: Destinations,
    maker: Maker,
    app_modes: Arc<AppModes<TtyIo>>,
    sessions: Sessions,
    node_id: station::Id,
    auth: crate::apps::auth::AuthService,
    messages: crate::store::message::Handle,
    mheard: crate::store::mheard::Handle,
}

impl ServiceRouter {
    /// Create the router over a station's destination table.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        destinations: Destinations,
        maker: Maker,
        app_modes: Arc<AppModes<TtyIo>>,
        sessions: Sessions,
        node_id: station::Id,
        auth: crate::apps::auth::AuthService,
        messages: crate::store::message::Handle,
        mheard: crate::store::mheard::Handle,
    ) -> Self {
        Self { destinations, maker, app_modes, sessions, node_id, auth, messages, mheard }
    }

    fn may_transmit_unproved(&self, info: &Info) -> bool {
        let Address::Socket(listener) = &info.local else { return true };
        self.maker
            .station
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
    async fn route(&self, info: Info, adapter: Arc<dyn Adapter>) -> Answered {
        let Some(user) = caller(&info) else {
            log::warn!("{} called {}: no callsign to run a session for", info.remote, info.local);
            adapter.disconnect();
            return Answered::Refused;
        };
        if matches!(info.protocol, Protocol::Netrom | Protocol::Inp3 | Protocol::Rose) {
            let heard = crate::types::mheard::Heard {
                id: user.clone(),
                port: info.port.map_or(0, crate::types::port::Num::get),
                mode: crate::types::mheard::Mode::Connected,
                timestamp: jiff::Timestamp::now(),
                digis: Vec::new(),
                frequency: String::new(),
                locator: String::new(),
            };
            if let Err(e) = self.mheard.update(&heard) {
                log::warn!("heard-stations store: {e}");
            }
        }
        let my_id = match &info.local {
            Address::Station(id) => id.clone(),
            Address::X121(_) | Address::Socket(_) => self.node_id.clone(),
        };
        let inet = matches!(info.protocol, Protocol::Telnet | Protocol::Ssh);
        if self.auth.is_disabled(&user.to_string()).await {
            log::info!("{user} called {}: refused, the station is barred", info.local);
            if info.protocol != Protocol::Sftp {
                let ending: &[u8] = if inet { b".\r\n" } else { b".\r" };
                let mut line = format!("{user} is not allowed here").into_bytes();
                line.extend_from_slice(ending);
                let _ = adapter.send(bytes::Bytes::from(line)).await;
            }
            adapter.disconnect();
            return Answered::Refused;
        }
        if info.protocol == Protocol::Sftp {
            let sftp = crate::apps::ssh::sftp::SftpSession::new(
                self.messages.clone(),
                self.node_id.to_string(),
                user.to_string(),
            );
            tokio::spawn(serve_sftp(sftp, adapter));
            return Answered::Transfer;
        }

        let Some(initial) = mode_for(
            self.destinations.service_for(&info.local, info.service.as_deref()),
            &user,
            info.protocol,
            &self.maker.station,
            self.maker.engine.connector.as_ref(),
        ) else {
            log::warn!("{user} called {}: the service has no port to call on", info.local);
            adapter.disconnect();
            return Answered::Refused;
        };

        let record = SessionRecord {
            remote: Some(info.remote.clone()),
            circuit: Some(info.circuit),
            port: info.port,
            ..SessionRecord::new(user.clone(), my_id, Origin::Engine(info.protocol))
        };
        let session_key = self.sessions.inner().write().unwrap().insert(record);
        let proven = if info.authenticated {
            if self.auth.is_sysop(&user.to_string()).await {
                crate::apps::session::Proven::sysop()
            } else {
                crate::apps::session::Proven::callsign()
            }
        } else if self.may_transmit_unproved(&info) {
            crate::apps::session::Proven::nothing()
        } else {
            crate::apps::session::Proven::listening_only()
        };
        let maker = self.maker.clone();
        let app_modes = self.app_modes.clone();
        let sessions = self.sessions.clone();
        let node_id = self.node_id.clone();
        tokio::spawn(async move {
            let _ = radio::handle_radio_session(
                maker,
                app_modes,
                sessions,
                session_key,
                user,
                adapter,
                node_id,
                info.protocol,
                initial,
                proven,
            )
            .await;
        });
        Answered::Session(session_key)
    }
}

async fn serve_sftp(sftp: crate::apps::ssh::sftp::SftpSession, circuit: Arc<dyn Adapter>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let (mut from_server, mut to_server) = tokio::io::split(ours);
    let inbound = circuit.clone();
    tokio::spawn(async move {
        while let Ok(received) = inbound.recv().await {
            match received {
                crate::protocol::transport::Received::Data(data) => {
                    if to_server.write_all(&data).await.is_err() {
                        break;
                    }
                }
                crate::protocol::transport::Received::Reset(_) => {}
                crate::protocol::transport::Received::Closed(_) => break,
            }
        }
        let _ = to_server.shutdown().await;
    });
    tokio::spawn(async move {
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            match from_server.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if circuit.send(bytes::Bytes::copy_from_slice(&chunk[..n])).await.is_err() {
                        return;
                    }
                }
            }
        }
        circuit.disconnect();
    });
    russh_sftp::server::run(theirs, sftp).await;
}

/// The mode a session answered by `service` starts in.
fn mode_for(
    service: Service,
    user: &station::Id,
    protocol: Protocol,
    station: &crate::apps::session::mode::StationView,
    connector: &dyn crate::core::transport::Connector,
) -> Option<Next> {
    use crate::core::transport::Endpoint;
    use crate::types::config::services::GatewayCall;
    match service {
        Service::Node => Some(Next::Node),
        Service::Bbs => Some(Next::Bbs),
        Service::Chat => Some(Next::Chat),
        Service::Abtp => Some(Next::Abtp),
        Service::Spawn(cfg) => Some(Next::Spawn(SpawnCommand {
            name: cfg.name.clone(),
            program: cfg.program.clone(),
            args: cfg.args.iter().map(|a| a.to_string_lossy().into_owned()).collect(),
        })),
        Service::Gateway(cfg) => Some(Next::Call(match cfg.call {
            GatewayCall::Ax25 { port, dst, via } => Endpoint::Ax25 {
                port: crate::core::transport::named_port(
                    &connector.ports(),
                    &port,
                    &format!("gateway {}", cfg.name),
                )?,
                dst,
                via,
                src: crate::apps::session::calling_as(
                    Some(Origin::Engine(protocol)),
                    user,
                    &station.my_id,
                    station
                        .config
                        .services
                        .as_ref()
                        .and_then(|svc| svc.node.as_ref())
                        .and_then(|node| node.ax25_callsign()),
                ),
            },
            GatewayCall::Netrom { dst } => Endpoint::Netrom { dst, user: user.clone() },
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::test_helpers::spawn_station;
    use crate::core::transport::CircuitId;
    use crate::core::transport::Protocol;

    fn incoming(protocol: Protocol) -> Info {
        Info {
            remote: Address::Station(station::Id::parse("VK2DOT").unwrap()),
            local: Address::Station(station::Id::parse("N7LEM").unwrap()),
            user: None,
            authenticated: false,
            protocol,
            port: None,
            circuit: CircuitId(7),
            service: None,
        }
    }

    fn router(ts: &crate::apps::test_helpers::TestStation) -> ServiceRouter {
        ServiceRouter::new(
            Destinations::default(),
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            ts.my_id.clone(),
            ts.auth.clone(),
            ts.messages.clone(),
            ts.mheard.clone(),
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
            router(&ts).route(over(protocol, user), Arc::new(near)).await;
        }

        let mut heard: Vec<String> =
            ts.mheard.all_entries().unwrap().into_iter().map(|e| e.id.to_string()).collect();
        heard.sort();
        assert_eq!(
            heard,
            ["G8BPQ-1", "VK2DOT-7"],
            "a circuit says who called; an AX.25 caller is heard on the air, where the monitor has it"
        );
    }

    pub(super) async fn heard_until(
        far: &crate::protocol::transport::ChannelAdapter,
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
        router(&ts).route(info, Arc::new(near)).await;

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
        let (near, far) = crate::protocol::transport::pair(4);
        router(&ts).route(info, Arc::new(near)).await;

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
        let router = ServiceRouter::new(
            Destinations::default(),
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            ts.my_id.clone(),
            ts.auth.clone(),
            ts.messages.clone(),
            ts.mheard.clone(),
        );

        let (near, _far) = crate::protocol::transport::pair(4);
        router.route(incoming(Protocol::Ax25), Arc::new(near)).await;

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
        let router = ServiceRouter::new(
            Destinations::default(),
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            ts.my_id.clone(),
            ts.auth.clone(),
            ts.messages.clone(),
            ts.mheard.clone(),
        );

        let (near, _far) = crate::protocol::transport::pair(4);
        router.route(incoming(Protocol::Netrom), Arc::new(near)).await;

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
            config.station.ctext = "Welcome to N7LEM\n".into();
            let (ts, _cancel) = crate::apps::test_helpers::spawn_station_with_config(config);
            let router = router(&ts);
            let (near, far) = crate::protocol::transport::pair(16);
            router.route(incoming(protocol), Arc::new(near)).await;

            assert_eq!(
                String::from_utf8_lossy(&heard_until(&far, b"N7LEM > ").await),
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
            name: "RMS".into(),
            call: GatewayCall::Ax25 {
                port: "hf0".to_owned(),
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
        ts.connector = Arc::new(crate::apps::test_helpers::Answering(calls_tx));
        let router = ServiceRouter::new(
            Destinations::from_config(ts.config).unwrap(),
            ts.maker(),
            ts.app_modes(),
            ts.sessions.clone(),
            ts.my_id.clone(),
            ts.auth.clone(),
            ts.messages.clone(),
            ts.mheard.clone(),
        );
        let (near, far) = crate::protocol::transport::pair(16);
        router
            .route(
                Info { local: Address::Station(id("N7LEM-10")), ..incoming(Protocol::Ax25) },
                Arc::new(near),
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
                port: crate::types::port::Num::new(7).unwrap(),
                dst: id("GB7XYZ-10"),
                via: vec![id("RELAY")],
                src: id("VK2DOT-15"),
            }
        );
        assert_eq!(heard_until(&far, b"Connected\r").await, b"Connected\r");
    }

    #[tokio::test]
    async fn a_disabled_station_is_refused_over_the_air() {
        let (ts, _cancel) = spawn_station();
        ts.auth.set_flags("VK2DOT", crate::identity::Flags::DISABLED).await.unwrap();
        let (near, far) = crate::protocol::transport::pair(16);
        let answered = router(&ts).route(incoming(Protocol::Ax25), Arc::new(near)).await;

        assert_eq!(answered, Answered::Refused);
        assert_eq!(heard_until(&far, b"\r").await, b"VK2DOT is not allowed here.\r");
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
                "VK2DOT",
                crate::identity::Flags::HAS_PASSWORD | crate::identity::Flags::DISABLED,
            )
            .await
            .unwrap();
        let (near, far) = crate::protocol::transport::pair(16);
        let answered = router(&ts).route(incoming(Protocol::Ax25), Arc::new(near)).await;

        assert_eq!(answered, Answered::Refused);
        assert_eq!(heard_until(&far, b"\r").await, b"VK2DOT is not allowed here.\r");
    }

    #[tokio::test]
    async fn a_station_that_is_not_disabled_is_let_in() {
        let (ts, _cancel) = spawn_station();
        ts.auth.set_flags("VK2DOT", crate::identity::Flags::HAS_PASSWORD).await.unwrap();
        let (near, far) = crate::protocol::transport::pair(16);
        let answered = router(&ts).route(incoming(Protocol::Ax25), Arc::new(near)).await;

        let Answered::Session(key) = answered else { panic!("a session, not {answered:?}") };
        assert_eq!(ts.sessions.view().snapshot()[0].key, key, "answered before route returned");
        heard_until(&far, b"N7LEM > ").await;
    }

    #[tokio::test]
    async fn a_radio_caller_is_not_echoed() {
        for protocol in [Protocol::Ax25, Protocol::Netrom] {
            let (ts, _cancel) = spawn_station();
            let (near, far) = crate::protocol::transport::pair(16);
            router(&ts).route(incoming(protocol), Arc::new(near)).await;
            heard_until(&far, b"N7LEM > ").await;

            far.send(bytes::Bytes::from_static(b"V\r")).await.unwrap();

            assert_eq!(
                String::from_utf8_lossy(&heard_until(&far, b"N7LEM > ").await),
                format!("noded {}\rN7LEM > ", env!("CARGO_PKG_VERSION")),
                "{protocol:?}"
            );
        }
    }
}

#[cfg(test)]
mod terminal_tests {
    use std::time::Duration;

    use super::tests::heard_until;
    use super::*;
    use crate::apps::test_helpers::{TestStation, spawn_station, spawn_station_with_config};
    use crate::core::transport::{CircuitId, Protocol};
    use crate::protocol::transport::{Received, pair};

    fn terminal(protocol: Protocol, user: &str, local: &str) -> Info {
        answering(protocol, user, local, "telnet")
    }

    fn answering(protocol: Protocol, user: &str, local: &str, service: &str) -> Info {
        Info {
            remote: Address::Socket("192.0.2.7:40522".parse().unwrap()),
            local: Address::Socket(local.parse().unwrap()),
            user: Some(station::Id::parse(user).unwrap()),
            authenticated: true,
            protocol,
            port: None,
            circuit: CircuitId(11),
            service: Some(service.to_owned()),
        }
    }

    fn router(
        ts: &TestStation,
        destinations: Destinations,
        app_modes: Arc<AppModes<TtyIo>>,
    ) -> ServiceRouter {
        ServiceRouter::new(
            destinations,
            ts.maker(),
            app_modes,
            ts.sessions.clone(),
            ts.my_id.clone(),
            ts.auth.clone(),
            ts.messages.clone(),
            ts.mheard.clone(),
        )
    }

    #[tokio::test]
    async fn a_telnet_caller_hears_the_connect_text_and_the_prompt_in_crlf_and_their_own_typing() {
        let mut config = crate::test_util::test_config();
        config.station.ctext = "Welcome to N7LEM\n".into();
        let (ts, _cancel) = spawn_station_with_config(config);
        let (near, far) = pair(16);
        router(&ts, Destinations::default(), ts.app_modes())
            .route(terminal(Protocol::Telnet, "K1ABC", "127.0.0.1:8010"), Arc::new(near))
            .await;
        assert_eq!(heard_until(&far, b"N7LEM > ").await, b"Welcome to N7LEM\r\nN7LEM > ");

        let snapshot = ts.sessions.view().snapshot();
        assert_eq!(snapshot[0].record.user, station::Id::parse("K1ABC").unwrap());
        assert_eq!(snapshot[0].record.origin, Origin::Engine(Protocol::Telnet));
        assert_eq!(
            snapshot[0].record.remote,
            Some(Address::Socket("192.0.2.7:40522".parse().unwrap()))
        );

        far.send(bytes::Bytes::from_static(b"HELP\r")).await.unwrap();
        let text = heard_until(&far, b"N7LEM > ").await;
        let text = String::from_utf8_lossy(&text);
        assert!(text.starts_with("HELP\r\n"), "the caller's typing is echoed in CRLF: {text:?}");
        assert!(text.contains("B[YE]"), "{text:?}");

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
        ts.auth.set_flags("K1ABC", crate::identity::Flags::DISABLED).await.unwrap();
        let (near, far) = pair(16);
        let answered = router(&ts, Destinations::default(), ts.app_modes())
            .route(terminal(Protocol::Telnet, "K1ABC", "127.0.0.1:8010"), Arc::new(near))
            .await;

        assert_eq!(answered, Answered::Refused);
        assert_eq!(heard_until(&far, b"\n").await, b"K1ABC is not allowed here.\r\n");
        assert_eq!(ts.sessions.view().len(), 0, "a refused station is no session");
    }

    #[tokio::test]
    async fn a_callsign_holding_the_sysop_role_is_sysop_on_a_terminal_circuit_and_nowhere_else() {
        let (ts, _cancel) = spawn_station_with_config(crate::test_util::test_config_with_bbs());
        ts.auth.grant("K1ABC", crate::identity::Role::Sysop).await.unwrap();
        let stores = ts.store_handles();
        let services = crate::apps::ServiceHandles {
            forward: Some(crate::apps::bbs::controller::tests_support::forward_for(
                &stores.messages,
                &stores.profiles,
                &stores.wp,
            )),
            chat: None,
            aprs: None,
            bbs_config: crate::mail::BbsConfig::from_station_config(ts.config),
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
            let (near, far) = pair(16);
            router.route(terminal(Protocol::Ssh, user, "127.0.0.1:8022"), Arc::new(near)).await;
            heard_until(&far, b"N7LEM > ").await;
            far.send(bytes::Bytes::from_static(b"BBS\r")).await.unwrap();
            let welcome = format!("Welcome to the BBS, {user}{marked}.");
            heard_until(&far, welcome.as_bytes()).await;
            far.disconnect();
        }
    }

    #[tokio::test]
    async fn a_spawn_port_runs_its_program_over_a_terminal_circuit() {
        let mut config = crate::test_util::test_config();
        config.services.get_or_insert_with(Default::default).spawn = vec![
            crate::types::config::services::SpawnServiceConfigBuilder::default()
                .name("ECHO")
                .program("/bin/cat")
                .address(vec![crate::types::config::services::Address::Tcp(
                    crate::types::config::services::TcpBinding {
                        addr: "127.0.0.1:8023".parse().unwrap(),
                        tls: None,
                    },
                )])
                .build()
                .unwrap(),
        ];
        let (ts, _cancel) = spawn_station_with_config(config);
        let destinations = Destinations::from_config(ts.config).unwrap();
        let (near, far) = pair(16);
        router(&ts, destinations, ts.app_modes())
            .route(answering(Protocol::Telnet, "K1ABC", "127.0.0.1:8023", "ECHO"), Arc::new(near))
            .await;
        far.send(bytes::Bytes::from_static(b"hello\r")).await.unwrap();
        let heard = heard_until(&far, b"hello\r\nhello\r\n").await;
        assert!(heard.ends_with(b"hello\r\nhello\r\n"), "{:?}", String::from_utf8_lossy(&heard));
    }

    #[tokio::test]
    async fn an_sftp_circuit_is_answered_by_the_mailbox_sftp_server() {
        let (ts, _cancel) = spawn_station();
        let (near, far) = pair(16);
        router(&ts, Destinations::default(), ts.app_modes())
            .route(terminal(Protocol::Sftp, "K1ABC", "127.0.0.1:8022"), Arc::new(near))
            .await;
        far.send(bytes::Bytes::from_static(&[0, 0, 0, 5, 1, 0, 0, 0, 3])).await.unwrap();
        let reply = heard_until(&far, &[2, 0, 0, 0, 3]).await;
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
