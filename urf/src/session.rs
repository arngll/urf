// SPDX-License-Identifier: ISC

//! Routing for incoming packetd sessions.
//!
//! Design: [session-daemon](/docs/Archive/session-daemon.md)
//!
//! When packetd delivers an incoming session (a network circuit or a
//! direct link), the [`Router`] selects the service that handles it by the
//! destination station ID the remote called, as ax25d does.
//! [`Destinations`] is the table it uses, built from the services the
//! station configures.  Each service declares the station IDs it answers
//! to, and a station ID no service claims belongs to the node.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use thiserror::Error;

use crate::circuit::Circuit;
use crate::config;
use crate::config::services::{Destination, ServicesConfig, TcpBinding};
use crate::packetd::NotConnected;
use crate::transport::{Address, CircuitId, Protocol};
use crate::types::{netrom, port, station};

// ── Destinations ─────────────────────────────────────────────────

/// The service a caller reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Service<T = ()> {
    /// The node's command interface.
    Node,
    /// The BBS.
    Bbs,
    /// Chat.
    Chat,
    /// The CONVERS conference.
    Convers,
    /// An external program.
    Spawn(Arc<config::services::SpawnServiceConfig>),
    Gateway(Arc<config::services::GatewayServiceConfig>),
    Abtp,
    TtyLink(T),
}

impl<T> Service<T> {
    /// The service's name, as used in the destinations table and in
    /// conflict reports.
    pub(crate) fn name(&self) -> config::services::Name {
        match self {
            Self::Node => config::services::Name::given("the node"),
            Self::Bbs => config::services::Name::given("the BBS"),
            Self::Chat => config::services::Name::given("chat"),
            Self::Convers => config::services::Name::given("the conference"),
            Self::Spawn(cfg) => cfg.name.clone(),
            Self::Gateway(cfg) => cfg.name.clone(),
            Self::Abtp => config::services::Name::given("ABTP"),
            Self::TtyLink(_) => config::services::Name::given("ttylink"),
        }
    }

    pub fn destination(&self) -> Destination {
        match self {
            Self::Node => Destination::Node,
            service => Destination::Service(service.name()),
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    #[error("{first} and {second} are both configured as {name}")]
    NameConflict { name: String, first: String, second: String },
    /// Two services cannot answer to the same station ID.
    #[error("{first} and {second} are both configured at {id}")]
    Conflict {
        /// The station ID claimed twice.
        id: station::Id,
        /// The service that claimed it first.
        first: String,
        /// The service that claimed it second.
        second: String,
    },
    #[error(
        "{service} advertises {alias} but answers on no station ID: a NET/ROM alias reaches a station ID of its own"
    )]
    Unreachable { service: String, alias: netrom::Alias },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Advertised<T> {
    alias: netrom::Alias,
    quality: netrom::routing::Quality,
    reaching: station::Id,
    service: Service<T>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listening<T = ()> {
    pub service: Service<T>,
    pub binding: TcpBinding,
}

/// Which service answers at each station ID the station listens on.
///
/// Built from configuration: every service declares the addresses it
/// answers to, and a caller reaching one of them is connected to that
/// service instead of the node prompt.  The node answers at any station ID
/// that no service claims.
#[derive(Debug, Clone)]
pub struct Destinations<T = ()> {
    by_id: HashMap<station::Id, Service<T>>,
    ports: HashMap<station::Id, config::services::Ports>,
    by_name: HashMap<config::services::Name, Service<T>>,
    listening: Vec<Listening<T>>,
    advertised: Vec<Advertised<T>>,
    ttylink: Option<T>,
}

impl Destinations {
    /// Build the table from the station's services.
    ///
    /// It is a configuration error for two services to claim one station
    /// ID, because the station cannot know which the caller wanted.
    pub fn from_config(config: &crate::config::Config) -> Result<Self, Error> {
        Self::with_ttylink(config, |_| ())
    }
}

impl<T: Clone> Destinations<T> {
    pub fn with_ttylink(
        config: &crate::config::Config,
        ttylink: impl FnOnce(&config::ttylink::TtyLink) -> T,
    ) -> Result<Self, Error> {
        let table = Self::of_services(config, ttylink)?;
        table.beside_the_held(config)?;
        Ok(table)
    }

    fn beside_the_held(&self, config: &crate::config::Config) -> Result<(), Error> {
        for Advertised { reaching, service, .. } in &self.advertised {
            if let Some(holder) = config.netrom_holder(reaching) {
                return Err(Error::Conflict {
                    id: *reaching,
                    first: holder,
                    second: service.name().to_string(),
                });
            }
        }
        Ok(())
    }

    fn of_services(
        config: &crate::config::Config,
        ttylink: impl FnOnce(&config::ttylink::TtyLink) -> T,
    ) -> Result<Self, Error> {
        let port = config.ttylink.as_ref().map(|config| (config, ttylink(config)));
        let mut table = Self {
            by_id: HashMap::new(),
            ports: HashMap::new(),
            by_name: HashMap::new(),
            listening: Vec::new(),
            advertised: Vec::new(),
            ttylink: None,
        };
        if let Some((config, port)) = port {
            table.add(&config.addresses, &Service::TtyLink(port.clone()))?;
            table.ttylink = Some(port);
        }
        if let Some(services) = &config.services {
            table.add_services(services)?;
        }
        Ok(table)
    }

    fn add_services(&mut self, services: &ServicesConfig) -> Result<(), Error> {
        let ServicesConfig {
            node,
            bbs,
            chat,
            convers,
            spawn,
            gateway,
            beacons: _,
            heard: _,
            aprs: _,
            telnet: _,
            ssh: _,
            http: _,
            finger: _,
            relay: _,
        } = services;
        if let Some(mail) = bbs {
            self.add(&mail.address, &Service::Bbs)?;
            if let Some(abtp) = &mail.abtp {
                self.add(abtp.address(), &Service::Abtp)?;
            }
        }
        if let Some(chat) = chat {
            self.add(&chat.address, &Service::Chat)?;
        }
        if let Some(convers) = convers {
            self.add(&convers.address, &Service::Convers)?;
        }
        for spawn in spawn {
            let service = Service::Spawn(Arc::new(spawn.clone()));
            self.add(&spawn.address, &service)?;
        }
        for gateway in gateway {
            let service = Service::Gateway(Arc::new(gateway.clone()));
            self.add(&gateway.address, &service)?;
        }
        if let Some(node) = node {
            self.add(node.address(), &Service::Node)?;
        }
        Ok(())
    }

    /// Add a service at its addresses.  A NET/ROM alias reaches the first
    /// AX.25 station ID in the block.
    fn add(
        &mut self,
        addresses: &[config::services::Address],
        service: &Service<T>,
    ) -> Result<(), Error> {
        let name = &service.name();
        if addresses.iter().any(|address| address.tcp().is_some())
            && let Destination::Service(name) = service.destination()
        {
            self.claim_name(&name, service)?;
        }
        let mut reaching = None;
        for address in addresses {
            match address {
                config::services::Address::Ax25 { id, ports } => {
                    if let Some(existing) = self.by_id.get(id) {
                        return Err(Error::Conflict {
                            id: *id,
                            first: existing.name().to_string(),
                            second: name.to_string(),
                        });
                    }
                    self.by_id.insert(*id, service.clone());
                    self.ports.insert(*id, ports.clone());
                    reaching.get_or_insert(*id);
                }
                // A TCP address is a listening socket, not a station ID.
                config::services::Address::Tcp(binding) => self
                    .listening
                    .push(Listening { service: service.clone(), binding: binding.clone() }),
                config::services::Address::Netrom { .. } => {}
            }
        }
        for address in addresses {
            if let config::services::Address::Netrom { alias, quality } = address {
                let Some(reaching) = &reaching else {
                    return Err(Error::Unreachable { service: name.to_string(), alias: *alias });
                };
                self.advertised.push(Advertised {
                    alias: *alias,
                    quality: *quality,
                    reaching: *reaching,
                    service: service.clone(),
                });
            }
        }
        Ok(())
    }

    fn claim_name(
        &mut self,
        name: &config::services::Name,
        service: &Service<T>,
    ) -> Result<(), Error> {
        if let Some(existing) = self.by_name.get(name) {
            return Err(Error::NameConflict {
                name: name.to_string(),
                first: existing.name().to_string(),
                second: name.to_string(),
            });
        }
        self.by_name.insert(name.clone(), service.clone());
        Ok(())
    }

    /// Whether this station answers at `id`, by a service's own address or
    /// by the node's.
    ///
    /// A call placed to one of these is a call to this station, and goes to
    /// packetd's loopback instead of out over the air.
    pub fn answers_at(&self, id: &station::Id) -> bool {
        self.by_id.contains_key(id)
    }

    /// The service answering at `dialled`.
    ///
    /// A service's own station ID is matched first, including the SSID.
    /// Failing that, a caller who dialed a service's NET/ROM alias reaches
    /// it too, whatever SSID is attached to the alias.
    ///
    /// The node answers for any station ID no service claimed, so a caller
    /// always reaches something.  It also answers for every X.121 number
    /// and HAM-64 address, because no service claims those.
    pub fn service_for(&self, dialled: &Address, asked: Option<&Destination>) -> Service<T> {
        let id = match dialled {
            Address::Station(id) => id,
            Address::Socket(_) => {
                return match asked {
                    Some(Destination::Service(name)) => {
                        self.by_name.get(name).cloned().unwrap_or(Service::Node)
                    }
                    Some(Destination::Node) | None => Service::Node,
                };
            }
            Address::X121(_) => return Service::Node,
        };
        if let Some(service) = self.by_id.get(id) {
            return service.clone();
        }
        self.advertised
            .iter()
            .find(|a| a.alias.as_str().eq_ignore_ascii_case(&id.callsign()))
            .map_or(Service::Node, |a| a.service.clone())
    }

    /// The NET/ROM aliases this station advertises, each with the station
    /// ID it reaches and the quality to advertise it at.
    ///
    /// These are for packetd to broadcast; nothing else reads them.
    pub fn advertised(
        &self,
    ) -> impl Iterator<Item = (&station::Id, &netrom::Alias, netrom::routing::Quality)> {
        self.advertised.iter().map(|a| (&a.reaching, &a.alias, a.quality))
    }

    /// The station IDs that services claim.
    ///
    /// packetd is told to listen on each of them, because a caller reaching
    /// one is a session this station runs.  The node's own station ID is
    /// not among them, since no service claims it, and
    /// [`service_for`](Self::service_for) returns the node for anything
    /// unclaimed.
    pub fn ids(&self) -> impl Iterator<Item = (&station::Id, &config::services::Ports)> {
        self.ports.iter()
    }

    pub fn listening(&self) -> impl Iterator<Item = &Listening<T>> {
        self.listening.iter()
    }

    pub fn ttylink(&self) -> Option<&T> {
        self.ttylink.as_ref()
    }
}

pub struct Established {
    pub id: CircuitId,
    pub protocol: Protocol,
    pub port: Option<port::Name>,
    pub circuit: Circuit,
}

/// An incoming session's addressing, passed to the [`Router`].
#[derive(Debug, Clone)]
pub struct Info {
    /// The remote station (who is calling).
    pub remote: Address,
    /// The local station ID the remote called (node call, BBS call,
    /// chat call, …).  The router selects the service by this.
    pub local: Address,
    pub user: Option<station::Id>,
    pub authenticated: bool,
    pub local_echo: bool,
    pub protocol: Protocol,
    /// The port the session arrived on, by name (`None` for circuits).
    pub port: Option<port::Name>,
    pub service: Option<Destination>,
}

impl Info {
    pub fn caller(&self) -> Option<station::Id> {
        if let Some(user) = &self.user {
            return Some(*user);
        }
        match &self.remote {
            Address::Station(id) => Some(*id),
            Address::X121(_) | Address::Socket(_) => None,
        }
    }
}

#[async_trait::async_trait]
pub trait Ringing: Send {
    fn info(&self) -> &Info;
    async fn answer(self: Box<Self>) -> Result<Established, NotConnected>;
    async fn hand(self: Box<Self>) -> Result<OwnedFd, crate::packet::Error>;
}

/// Selects the service for an incoming session.
///
/// The packetd attachment calls [`route`](Router::route) when a call
/// rings.  The implementation decides which handler runs the session,
/// answers the call or hands it over, and owns the session for its
/// lifetime.  A call that is dropped is rejected.
#[async_trait::async_trait]
pub trait Router: Send + Sync + 'static {
    /// Route an incoming session to its service.
    async fn route(&self, call: Box<dyn Ringing>);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::services::{AbtpService, Address, NodeService, ServicesConfig};
    use crate::config::{
        ChatConfig,
        services::{Name, Program, SpawnServiceConfig},
    };
    use crate::types::netrom::testing::alias;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn quality(q: u8) -> netrom::routing::Quality {
        netrom::routing::Quality::new(q).unwrap()
    }

    #[test]
    fn a_caller_at_the_abtp_station_id_reaches_abtp() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.bbs.as_mut().unwrap().abtp = AbtpService::new(vec![
            Address::Ax25 { id: id("N7LEM-5"), ports: crate::config::services::Ports::Every },
            Address::Netrom { alias: alias("LEMABT"), quality: quality(200) },
        ])
        .ok();
        let destinations = Destinations::from_config(&config).unwrap();

        assert_eq!(destinations.service_for(&at("N7LEM-5"), None), Service::Abtp);
        assert_eq!(destinations.service_for(&at("LEMABT"), None), Service::Abtp);
        assert_eq!(destinations.service_for(&at("N7LEM-1"), None), Service::Bbs);
        assert!(destinations.ids().any(|(c, _)| *c == id("N7LEM-5")));
    }

    /// A station whose BBS, chat and one spawn service each have an
    /// address of their own.
    fn configured() -> crate::config::Config {
        let mut config = crate::config::Config::new(crate::config::StationConfig::new(id("N7LEM")));
        config.services = Some(ServicesConfig {
            bbs: Some(crate::config::MailConfig {
                address: vec![
                    Address::Ax25 {
                        id: id("N7LEM-1"),
                        ports: crate::config::services::Ports::Every,
                    },
                    Address::Netrom { alias: alias("LEMBBS"), quality: quality(200) },
                ],
                ..Default::default()
            }),
            chat: Some(ChatConfig {
                address: vec![Address::Ax25 {
                    id: id("N7LEM-4"),
                    ports: crate::config::services::Ports::Every,
                }],
                ..ChatConfig::default()
            }),
            spawn: vec![SpawnServiceConfig {
                name: Name::parse("WX").unwrap(),
                program: Program::parse("/usr/local/bin/wx").unwrap(),
                args: Vec::new(),
                attach: crate::config::services::Attach::Tty,
                address: vec![Address::Ax25 {
                    id: id("N7LEM-3"),
                    ports: crate::config::services::Ports::Every,
                }],
            }],
            ..ServicesConfig::default()
        });
        config
    }

    fn at(s: &str) -> crate::transport::Address {
        crate::transport::Address::Station(id(s))
    }

    #[test]
    fn the_node_service_answers_at_its_addresses_and_advertises_no_alias_of_its_own() {
        let mut config = configured();
        config.netrom = Some(crate::packet::identity::Netrom {
            id: id("N7LEM-3"),
            alias: Some(alias("LEMHUB")),
            routes: Vec::new(),
        });
        config.services.as_mut().unwrap().node = Some(
            NodeService::new(vec![Address::Ax25 {
                id: id("N7LEM-2"),
                ports: crate::config::services::Ports::Every,
            }])
            .unwrap(),
        );
        let table = Destinations::from_config(&config).unwrap();
        assert_eq!(table.service_for(&at("N7LEM-2"), None), Service::Node);
        assert_eq!(table.service_for(&at("LEMHUB"), None), Service::Node);
        assert!(table.ids().any(|(c, _)| *c == id("N7LEM-2")));
        assert_eq!(
            table
                .advertised()
                .map(|(reaching, alias, quality)| (
                    reaching.to_string(),
                    alias.to_string(),
                    quality.get()
                ))
                .collect::<Vec<_>>(),
            [("N7LEM-1".to_string(), "LEMBBS".to_string(), 200)]
        );
        assert_eq!(config.node_alias().map(ToString::to_string), Some("LEMHUB".to_string()));
    }

    #[test]
    fn a_service_is_not_advertised_at_an_address_reserved_for_another_program() {
        let mut config = configured();
        config.reserve.netrom = [id("N7LEM-4")].into();
        assert!(Destinations::from_config(&config).is_ok());
        config.reserve.netrom = [id("N7LEM-1"), id("N7LEM-4")].into();
        assert_eq!(
            Destinations::from_config(&config).unwrap_err().to_string(),
            "the reserve stanza and the BBS are both configured at N7LEM-1"
        );
    }

    #[test]
    fn a_service_is_not_advertised_at_the_address_of_an_interface_of_lsockemuds() {
        let mut config = configured();
        let interface = |address| config::lsockemud::Interface {
            name: crate::types::interface::Name::parse("nr0").unwrap(),
            addressing: config::lsockemud::Addressing::Netrom { id: id(address), alias: None },
        };
        let lsockemud = |address| config::lsockemud::Config {
            socket: "/run/lsockemud/lsockemud.sock".into(),
            allow_routing_updates: true,
            interfaces: vec![interface(address)],
            users: Vec::new(),
            neighbors: Default::default(),
        };
        config.lsockemud = Some(lsockemud("N7LEM-4"));
        assert!(Destinations::from_config(&config).is_ok());
        config.lsockemud = Some(lsockemud("N7LEM-1"));
        assert_eq!(
            Destinations::from_config(&config).unwrap_err().to_string(),
            "lsockemud's interface nr0 and the BBS are both configured at N7LEM-1"
        );
    }

    #[test]
    fn a_caller_reaches_the_service_at_the_station_id_it_dialled() {
        let table = Destinations::from_config(&configured()).unwrap();
        assert_eq!(table.service_for(&at("N7LEM-1"), None), Service::Bbs);
        assert_eq!(table.service_for(&at("N7LEM-4"), None), Service::Chat);
        assert!(
            matches!(table.service_for(&at("N7LEM-3"), None), Service::Spawn(cfg) if cfg.name.as_str() == "WX")
        );
    }

    #[test]
    fn a_spawn_port_on_tcp_is_found_by_the_name_its_listener_answers_for() {
        let mut config = configured();
        config.services.as_mut().unwrap().spawn[0].address.push(Address::Tcp(
            crate::config::services::TcpBinding { addr: "[::]:8023".parse().unwrap(), tls: None },
        ));
        let table = Destinations::from_config(&config).unwrap();
        let socket = |s: &str| crate::transport::Address::Socket(s.parse().unwrap());
        assert!(
            matches!(table.service_for(&socket("[::]:8023"), Some(&named("WX"))), Service::Spawn(cfg) if cfg.name.as_str() == "WX")
        );
        assert_eq!(
            table.service_for(&socket("[::]:8023"), None),
            Service::Node,
            "a socket is where a service answers, not what it is: an arrival naming none is the node's"
        );
        assert_eq!(
            table.service_for(&socket("127.0.0.1:8010"), Some(&Destination::Node)),
            Service::Node
        );
    }

    fn a_spawn_service_of_this_name_and_the_node_are_told_apart(name: &'static str) {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.spawn[0].name = Name::given(name);
        services.spawn[0].address = vec![listening(8023)];
        services.node = Some(NodeService::new(vec![listening(8010)]).unwrap());
        let table = Destinations::from_config(&config).unwrap();
        let reached = |port: u16, asked: &Destination| {
            let at = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            table.service_for(&crate::transport::Address::Socket(at), Some(asked))
        };
        let spawned = Arc::new(config.services.as_ref().unwrap().spawn[0].clone());
        assert_eq!(reached(8023, &named(name)), Service::Spawn(spawned));
        assert_eq!(reached(8010, &Destination::Node), Service::Node);
    }

    #[test]
    fn a_spawn_service_named_telnet_does_not_take_the_nodes_callers() {
        a_spawn_service_of_this_name_and_the_node_are_told_apart("telnet");
    }

    #[test]
    fn a_spawn_service_named_ssh_does_not_take_the_nodes_callers() {
        a_spawn_service_of_this_name_and_the_node_are_told_apart("ssh");
    }

    #[test]
    fn a_spawn_service_named_the_node_does_not_take_the_nodes_callers() {
        a_spawn_service_of_this_name_and_the_node_are_told_apart("the node");
    }

    fn named(name: &'static str) -> Destination {
        Destination::Service(Name::given(name))
    }

    fn listening(port: u16) -> Address {
        Address::Tcp(crate::config::services::TcpBinding {
            addr: std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            tls: None,
        })
    }

    #[test]
    fn a_caller_at_each_tcp_address_reaches_the_service_that_has_it() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.node = Some(NodeService::new(vec![listening(8001)]).unwrap());
        services.bbs.as_mut().unwrap().address.push(listening(8002));
        services.chat.as_mut().unwrap().address.push(listening(8003));
        services.convers = Some(crate::config::ConversConfig {
            address: vec![listening(8004)],
            ..Default::default()
        });
        services.spawn[0].address.push(listening(8005));
        let gateway = config::services::GatewayServiceConfig {
            name: Name::given("DX"),
            call: config::services::GatewayCall::Netrom { dst: id("VK2DOT") },
            address: vec![listening(8006)],
        };
        services.gateway = vec![gateway.clone()];
        let spawn = services.spawn[0].clone();
        let table = Destinations::from_config(&config).unwrap();
        let mut reached: Vec<_> = table
            .listening()
            .map(|Listening { service, binding }| {
                let at = crate::transport::Address::Socket(binding.addr);
                let reached = table.service_for(&at, Some(&service.destination()));
                (binding.addr.port(), reached)
            })
            .collect();
        reached.sort_by_key(|(port, _)| *port);
        assert_eq!(
            reached,
            [
                (8001, Service::Node),
                (8002, Service::Bbs),
                (8003, Service::Chat),
                (8004, Service::Convers),
                (8005, Service::Spawn(Arc::new(spawn))),
                (8006, Service::Gateway(Arc::new(gateway))),
            ]
        );
    }

    #[test]
    fn a_service_may_listen_at_two_tcp_addresses() {
        let mut config = configured();
        config.services.as_mut().unwrap().spawn[0].address = vec![listening(8023), listening(8024)];
        let table = Destinations::from_config(&config).unwrap();
        for socket in ["127.0.0.1:8023", "127.0.0.1:8024"] {
            let dialled = crate::transport::Address::Socket(socket.parse().unwrap());
            let service = table.service_for(&dialled, Some(&named("WX")));
            assert!(matches!(service, Service::Spawn(cfg) if cfg.name.as_str() == "WX"));
        }
    }

    #[test]
    fn two_services_on_tcp_may_not_share_a_name() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.spawn[0].address = vec![listening(8023)];
        services.spawn.push(services.spawn[0].clone());
        assert_eq!(
            Destinations::from_config(&config).unwrap_err(),
            Error::NameConflict { name: "WX".into(), first: "WX".into(), second: "WX".into() }
        );
    }

    #[test]
    fn a_station_id_no_service_claims_reaches_the_node() {
        let table = Destinations::from_config(&configured()).unwrap();
        assert_eq!(table.service_for(&at("N7LEM"), None), Service::Node);
        assert_eq!(table.service_for(&at("N7LEM-9"), None), Service::Node);
    }

    #[test]
    fn a_number_reaches_the_node() {
        let table = Destinations::from_config(&configured()).unwrap();
        let number = crate::transport::Address::X121(
            crate::types::rose::Address::parse("2043651001").unwrap(),
        );
        assert_eq!(table.service_for(&number, None), Service::Node);
    }

    #[test]
    fn a_caller_reaches_a_service_by_its_alias_whatever_the_ssid() {
        let table = Destinations::from_config(&configured()).unwrap();
        assert_eq!(table.service_for(&at("LEMBBS"), None), Service::Bbs);
        assert_eq!(table.service_for(&at("LEMBBS-7"), None), Service::Bbs);
    }

    #[test]
    fn a_station_with_no_services_sends_every_caller_to_the_node() {
        let table = Destinations::from_config(&crate::config::Config::new(
            crate::config::StationConfig::new(id("N7LEM")),
        ))
        .unwrap();
        assert_eq!(table.service_for(&at("N7LEM-1"), None), Service::Node);
    }

    #[test]
    fn two_services_at_one_station_id_is_a_configuration_error() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.chat.as_mut().unwrap().address =
            vec![Address::Ax25 { id: id("N7LEM-1"), ports: crate::config::services::Ports::Every }];

        let err = Destinations::from_config(&config).unwrap_err();
        assert_eq!(
            err,
            Error::Conflict {
                id: id("N7LEM-1"),
                first: "the BBS".to_owned(),
                second: "chat".to_owned()
            }
        );
        assert_eq!(err.to_string(), "the BBS and chat are both configured at N7LEM-1");
    }

    #[test]
    fn an_alias_is_advertised_as_reaching_the_services_own_station_id() {
        let table = Destinations::from_config(&configured()).unwrap();
        let advertised: Vec<_> =
            table.advertised().map(|(at, a, q)| (*at, a.to_string(), q.get())).collect();
        assert_eq!(advertised, vec![(id("N7LEM-1"), "LEMBBS".to_string(), 200)]);
    }

    #[test]
    fn an_alias_with_no_station_id_to_reach_is_a_configuration_error() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.bbs.as_mut().unwrap().address =
            vec![Address::Netrom { alias: alias("LEMBBS"), quality: quality(200) }];

        let err = Destinations::from_config(&config).unwrap_err();
        assert_eq!(
            err,
            Error::Unreachable { service: "the BBS".to_owned(), alias: alias("LEMBBS") }
        );
        assert_eq!(
            err.to_string(),
            "the BBS advertises LEMBBS but answers on no station ID: a NET/ROM alias reaches a station ID of its own"
        );
    }

    #[test]
    fn a_caller_at_a_ttylink_address_reaches_the_operator_port() {
        let mut config = configured();
        config.ttylink = Some(crate::config::ttylink::TtyLink {
            addresses: vec![
                Address::Ax25 { id: id("N7LEM-6"), ports: crate::config::services::Ports::Every },
                Address::Netrom { alias: alias("LEMTLK"), quality: quality(200) },
                Address::Tcp(crate::config::services::TcpBinding {
                    addr: "127.0.0.1:87".parse().unwrap(),
                    tls: None,
                }),
            ],
            operator: crate::config::ttylink::Operator {
                address: "127.0.0.1:9030".parse().unwrap(),
                callsign: crate::types::station::Callsign::new("N7LEM").unwrap(),
                slots: std::num::NonZeroUsize::MIN,
                busy: None,
                away: None,
            },
        });
        let table = Destinations::with_ttylink(&config, |port| port.operator.callsign).unwrap();
        let port = crate::types::station::Callsign::new("N7LEM").unwrap();
        assert_eq!(table.service_for(&at("N7LEM-6"), None), Service::TtyLink(port));
        assert_eq!(table.service_for(&at("LEMTLK"), None), Service::TtyLink(port));
        let socket = crate::transport::Address::Socket("127.0.0.1:87".parse().unwrap());
        assert_eq!(table.service_for(&socket, Some(&named("ttylink"))), Service::TtyLink(port));
        assert_eq!(table.ttylink(), Some(&port));
    }

    #[test]
    fn a_station_without_a_ttylink_port_has_no_ttylink_destination() {
        let table = Destinations::with_ttylink(&configured(), |_| -> u8 {
            panic!("there is no ttylink port to build")
        })
        .unwrap();
        assert_eq!(table.ttylink(), None);
    }
}
