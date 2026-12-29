// SPDX-License-Identifier: ISC

//! Design: [session-daemon](/docs/Archive/session-daemon.md)
//!
//! [`Destinations`] is the table that the station's
//! [`Router`](urf::session::Router) uses, built from the services the
//! station configures.  Each service declares the station IDs it answers
//! to, and a station ID no service claims belongs to the node.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

use thiserror::Error;
use urf::netrom;
use urf::port;
use urf::station;
use urf::transport::Address;

use crate::services::{Ax25Address, Destination, ServicesConfig, TcpBinding};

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
    Spawn(Arc<crate::services::SpawnServiceConfig>),
    Gateway(Arc<crate::services::GatewayServiceConfig>),
    Abtp,
    TtyLink(T),
}

impl<T> Service<T> {
    /// The service's name, as used in the destinations table and in
    /// conflict reports.
    pub(crate) fn name(&self) -> crate::services::Name {
        match self {
            Self::Node => crate::services::Name::given("the node"),
            Self::Bbs => crate::services::Name::given("the BBS"),
            Self::Chat => crate::services::Name::given("chat"),
            Self::Convers => crate::services::Name::given("the conference"),
            Self::Spawn(cfg) => cfg.name.clone(),
            Self::Gateway(cfg) => cfg.name.clone(),
            Self::Abtp => crate::services::Name::given("ABTP"),
            Self::TtyLink(_) => crate::services::Name::given("ttylink"),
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
    #[error("{first} and {second} both advertise the alias {alias}")]
    AliasConflict { alias: netrom::Alias, first: String, second: String },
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
    ports: HashMap<station::Id, port::Ports>,
    by_name: HashMap<crate::services::Name, Service<T>>,
    listening: Vec<Listening<T>>,
    advertised: Vec<Advertised<T>>,
    ttylink: Option<T>,
}

impl Destinations {
    /// Build the table from the station's services.
    ///
    /// It is a configuration error for two services to claim one station
    /// ID, because the station cannot know which the caller wanted.
    pub fn from_config(config: &crate::Config) -> Result<Self, Error> {
        Self::with_ttylink(config, |_| ())
    }
}

impl<T: Clone> Destinations<T> {
    pub fn with_ttylink(
        config: &crate::Config,
        ttylink: impl FnOnce(&crate::ttylink::TtyLink) -> T,
    ) -> Result<Self, Error> {
        let table = Self::of_services(config, ttylink)?;
        table.beside_the_held(config)?;
        table.beside_the_flexnet_node(config)?;
        table.each_alias_claimed_once(config)?;
        Ok(table)
    }

    fn beside_the_flexnet_node(&self, config: &crate::Config) -> Result<(), Error> {
        let Some(id) = config.flexnet.as_ref().map(|node| node.addresses.lowest()) else {
            return Ok(());
        };
        match self.by_id.get(&id) {
            None => Ok(()),
            Some(service) => Err(Error::Conflict {
                id,
                first: "the flexnet block".to_owned(),
                second: service.name().to_string(),
            }),
        }
    }

    fn beside_the_held(&self, config: &crate::Config) -> Result<(), Error> {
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

    fn each_alias_claimed_once(&self, config: &crate::Config) -> Result<(), Error> {
        let services = self
            .advertised
            .iter()
            .map(|Advertised { alias, service, .. }| (*alias, service.name().to_string()));
        let node = config.node_alias().map(|alias| (*alias, Service::<T>::Node.name().to_string()));
        let interfaces = config
            .interfaces()
            .filter_map(|interface| Some((interface.addressing.alias()?, interface.holder())));
        let mut claimed = HashMap::new();
        for (alias, claimant) in services.chain(node).chain(interfaces) {
            match claimed.entry(alias) {
                Entry::Vacant(free) => {
                    free.insert(claimant);
                }
                Entry::Occupied(taken) => {
                    let first = taken.remove();
                    return Err(Error::AliasConflict { alias, first, second: claimant });
                }
            }
        }
        Ok(())
    }

    fn of_services(
        config: &crate::Config,
        ttylink: impl FnOnce(&crate::ttylink::TtyLink) -> T,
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
        let station = &config.station.id;
        if !table.answers_at(station) {
            table.claim_id(station, &port::Ports::Every, &Service::Node)?;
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
            for Ax25Address { id, ports } in &node.ax25 {
                self.claim_id(id, ports, &Service::Node)?;
            }
            for binding in &node.tcp {
                self.listen(binding, &Service::Node);
            }
        }
        Ok(())
    }

    /// Add a service at its addresses.  A NET/ROM alias reaches the first
    /// AX.25 station ID in the block.
    fn add(
        &mut self,
        addresses: &[crate::services::Address],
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
                crate::services::Address::Ax25 { id, ports } => {
                    self.claim_id(id, ports, service)?;
                    reaching.get_or_insert(*id);
                }
                // A TCP address is a listening socket, not a station ID.
                crate::services::Address::Tcp(binding) => self.listen(binding, service),
                crate::services::Address::Netrom { .. } => {}
            }
        }
        for address in addresses {
            if let crate::services::Address::Netrom { alias, quality } = address {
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

    fn claim_id(
        &mut self,
        id: &station::Id,
        ports: &port::Ports,
        service: &Service<T>,
    ) -> Result<(), Error> {
        if let Some(existing) = self.by_id.get(id) {
            return Err(Error::Conflict {
                id: *id,
                first: existing.name().to_string(),
                second: service.name().to_string(),
            });
        }
        self.by_id.insert(*id, service.clone());
        self.ports.insert(*id, ports.clone());
        Ok(())
    }

    fn listen(&mut self, binding: &TcpBinding, service: &Service<T>) {
        self.listening.push(Listening { service: service.clone(), binding: binding.clone() });
    }

    fn claim_name(
        &mut self,
        name: &crate::services::Name,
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
    pub fn service_for(&self, dialled: &Address) -> Service<T> {
        let id = match dialled {
            Address::Station(id) => id,
            Address::X121(_) | Address::Socket(_) => return Service::Node,
        };
        if let Some(service) = self.by_id.get(id) {
            return service.clone();
        }
        self.advertised
            .iter()
            .find(|a| a.alias.as_str().eq_ignore_ascii_case(&id.callsign()))
            .map_or(Service::Node, |a| a.service.clone())
    }

    pub fn service_named(&self, destination: &Destination) -> Service<T> {
        match destination {
            Destination::Node => Service::Node,
            Destination::Service(name) => self.by_name.get(name).cloned().unwrap_or(Service::Node),
        }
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

    /// The station IDs that the services and the node claim.
    ///
    /// packetd is told to listen on each of them, because a caller reaching
    /// one is a session this station runs.  The station's own ID is the
    /// node's unless a service claims it, and
    /// [`service_for`](Self::service_for) returns the node for anything
    /// unclaimed.
    pub fn ids(&self) -> impl Iterator<Item = (&station::Id, &port::Ports)> {
        self.ports.iter()
    }

    pub fn listening(&self) -> impl Iterator<Item = &Listening<T>> {
        self.listening.iter()
    }

    pub fn ttylink(&self) -> Option<&T> {
        self.ttylink.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::{AbtpService, Address, Ax25Address, NodeService, ServicesConfig};
    use crate::{
        ChatConfig,
        services::{Name, Program, SpawnServiceConfig},
    };
    use urf::netrom::testing::alias;

    fn id(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    fn quality(q: u8) -> netrom::routing::Quality {
        netrom::routing::Quality::new(q).unwrap()
    }

    #[test]
    fn a_caller_at_the_abtp_station_id_reaches_abtp() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.bbs.as_mut().unwrap().abtp = AbtpService::new(vec![
            Address::Ax25 { id: id("N7LEM-5"), ports: port::Ports::Every },
            Address::Netrom { alias: alias("LEMABT"), quality: quality(200) },
        ])
        .ok();
        let destinations = Destinations::from_config(&config).unwrap();

        assert_eq!(destinations.service_for(&at("N7LEM-5")), Service::Abtp);
        assert_eq!(destinations.service_for(&at("LEMABT")), Service::Abtp);
        assert_eq!(destinations.service_for(&at("N7LEM-1")), Service::Bbs);
        assert!(destinations.ids().any(|(c, _)| *c == id("N7LEM-5")));
    }

    /// A station whose BBS, chat and one spawn service each have an
    /// address of their own.
    fn configured() -> crate::Config {
        let mut config = crate::Config::new(crate::StationConfig::new(id("N7LEM")));
        config.services = Some(ServicesConfig {
            bbs: Some(crate::MailConfig {
                address: vec![
                    Address::Ax25 { id: id("N7LEM-1"), ports: port::Ports::Every },
                    Address::Netrom { alias: alias("LEMBBS"), quality: quality(200) },
                ],
                ..Default::default()
            }),
            chat: Some(ChatConfig {
                address: vec![Address::Ax25 { id: id("N7LEM-4"), ports: port::Ports::Every }],
                ..ChatConfig::default()
            }),
            spawn: vec![SpawnServiceConfig {
                name: Name::parse("WX").unwrap(),
                program: Program::parse("/usr/local/bin/wx").unwrap(),
                args: Vec::new(),
                attach: crate::services::Attach::Tty,
                address: vec![Address::Ax25 { id: id("N7LEM-3"), ports: port::Ports::Every }],
            }],
            ..ServicesConfig::default()
        });
        config
    }

    fn at(s: &str) -> urf::transport::Address {
        urf::transport::Address::Station(id(s))
    }

    #[test]
    fn the_node_service_answers_at_its_addresses_and_its_alias_is_no_services() {
        let mut config = configured();
        config.netrom =
            Some(urf::packet::identity::Netrom { id: id("N7LEM-3"), routes: Vec::new() });
        config.services.as_mut().unwrap().node = Some(NodeService {
            ax25: vec![Ax25Address { id: id("N7LEM-2"), ports: port::Ports::Every }],
            alias: Some(alias("LEMHUB")),
            tcp: Vec::new(),
        });
        let table = Destinations::from_config(&config).unwrap();
        assert_eq!(table.service_for(&at("N7LEM-2")), Service::Node);
        assert_eq!(table.service_for(&at("LEMHUB")), Service::Node);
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
        let interface = |address| crate::lsockemud::Interface {
            name: urf::interface::Name::parse("nr0").unwrap(),
            addressing: crate::lsockemud::Addressing::Netrom { id: id(address), alias: None },
        };
        let lsockemud = |address| crate::lsockemud::Config {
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
        assert_eq!(table.service_for(&at("N7LEM-1")), Service::Bbs);
        assert_eq!(table.service_for(&at("N7LEM-4")), Service::Chat);
        assert!(
            matches!(table.service_for(&at("N7LEM-3")), Service::Spawn(cfg) if cfg.name.as_str() == "WX")
        );
    }

    #[test]
    fn a_spawn_port_on_tcp_is_found_by_the_name_its_listener_answers_for() {
        let mut config = configured();
        config.services.as_mut().unwrap().spawn[0].address.push(Address::Tcp(
            crate::services::TcpBinding { addr: "[::]:8023".parse().unwrap(), tls: None },
        ));
        let table = Destinations::from_config(&config).unwrap();
        let socket = |s: &str| urf::transport::Address::Socket(s.parse().unwrap());
        assert!(
            matches!(table.service_named(&named("WX")), Service::Spawn(cfg) if cfg.name.as_str() == "WX")
        );
        assert_eq!(
            table.service_for(&socket("[::]:8023")),
            Service::Node,
            "a socket is where a service answers, not what it is: an arrival naming none is the node's"
        );
        assert_eq!(table.service_named(&Destination::Node), Service::Node);
    }

    fn a_spawn_service_of_this_name_and_the_node_are_told_apart(name: &'static str) {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.spawn[0].name = Name::given(name);
        services.spawn[0].address = vec![listening(8023)];
        services.node = Some(NodeService { tcp: vec![binding(8010)], ..NodeService::default() });
        let table = Destinations::from_config(&config).unwrap();
        let spawned = Arc::new(config.services.as_ref().unwrap().spawn[0].clone());
        assert_eq!(table.service_named(&named(name)), Service::Spawn(spawned));
        assert_eq!(table.service_named(&Destination::Node), Service::Node);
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

    fn binding(port: u16) -> TcpBinding {
        TcpBinding { addr: std::net::SocketAddr::from(([127, 0, 0, 1], port)), tls: None }
    }

    fn listening(port: u16) -> Address {
        Address::Tcp(binding(port))
    }

    #[test]
    fn a_caller_at_each_tcp_address_reaches_the_service_that_has_it() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.node = Some(NodeService { tcp: vec![binding(8001)], ..NodeService::default() });
        services.bbs.as_mut().unwrap().address.push(listening(8002));
        services.chat.as_mut().unwrap().address.push(listening(8003));
        services.convers =
            Some(crate::ConversConfig { address: vec![listening(8004)], ..Default::default() });
        services.spawn[0].address.push(listening(8005));
        let gateway = crate::services::GatewayServiceConfig {
            name: Name::given("DX"),
            call: crate::services::GatewayCall::Netrom { dst: id("VK2DOT") },
            address: vec![listening(8006)],
        };
        services.gateway = vec![gateway.clone()];
        let spawn = services.spawn[0].clone();
        let table = Destinations::from_config(&config).unwrap();
        let mut reached: Vec<_> = table
            .listening()
            .map(|Listening { service, binding }| {
                (binding.addr.port(), table.service_named(&service.destination()))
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
        let listed: Vec<_> = table
            .listening()
            .map(|Listening { service, binding }| (binding.addr.port(), service.destination()))
            .collect();
        assert_eq!(listed, [(8023, named("WX")), (8024, named("WX"))]);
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
        assert_eq!(table.service_for(&at("N7LEM")), Service::Node);
        assert_eq!(table.service_for(&at("N7LEM-9")), Service::Node);
    }

    fn node_ids(config: &crate::Config) -> Vec<station::Id> {
        let table = Destinations::from_config(config).unwrap();
        let mut ids: Vec<_> = table
            .ids()
            .map(|(id, _)| *id)
            .filter(|id| table.service_for(&urf::transport::Address::Station(*id)) == Service::Node)
            .collect();
        ids.sort();
        ids
    }

    #[test]
    fn the_node_answers_at_the_stations_own_id_unless_a_service_claims_it() {
        let mut config = configured();
        assert_eq!(node_ids(&config), [id("N7LEM")]);
        config.services.as_mut().unwrap().node = Some(NodeService {
            ax25: vec![Ax25Address { id: id("N7LEM-2"), ports: port::Ports::Every }],
            ..NodeService::default()
        });
        assert_eq!(node_ids(&config), [id("N7LEM"), id("N7LEM-2")]);
        config.services.as_mut().unwrap().chat.as_mut().unwrap().address =
            vec![Address::Ax25 { id: id("N7LEM"), ports: port::Ports::Every }];
        assert_eq!(node_ids(&config), [id("N7LEM-2")]);
    }

    #[test]
    fn a_number_reaches_the_node() {
        let table = Destinations::from_config(&configured()).unwrap();
        let number =
            urf::transport::Address::X121("2043651001".parse::<urf::rose::Address>().unwrap());
        assert_eq!(table.service_for(&number), Service::Node);
    }

    #[test]
    fn a_caller_reaches_a_service_by_its_alias_whatever_the_ssid() {
        let table = Destinations::from_config(&configured()).unwrap();
        assert_eq!(table.service_for(&at("LEMBBS")), Service::Bbs);
        assert_eq!(table.service_for(&at("LEMBBS-7")), Service::Bbs);
    }

    #[test]
    fn a_station_with_no_services_sends_every_caller_to_the_node() {
        let table =
            Destinations::from_config(&crate::Config::new(crate::StationConfig::new(id("N7LEM"))))
                .unwrap();
        assert_eq!(table.service_for(&at("N7LEM-1")), Service::Node);
    }

    #[test]
    fn two_services_at_one_station_id_is_a_configuration_error() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.chat.as_mut().unwrap().address =
            vec![Address::Ax25 { id: id("N7LEM-1"), ports: port::Ports::Every }];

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
    fn no_service_answers_at_the_flexnet_nodes_lowest_address() {
        let refused = |lowest: u8| {
            let mut config = configured();
            config.flexnet = Some(urf::flexnet::wire::Node {
                addresses: urf::flexnet::Addresses {
                    callsign: id("N7LEM").callsign(),
                    ssids: station::Ssid::try_from(lowest).unwrap().into(),
                },
                neighbors: Default::default(),
            });
            Destinations::from_config(&config).err().map(|refused| refused.to_string())
        };
        let both = |service: &str, at: &str| {
            Some(format!("the flexnet block and {service} are both configured at {at}"))
        };
        assert_eq!(refused(4), both("chat", "N7LEM-4"));
        assert_eq!(refused(0), both("the node", "N7LEM"));
        assert_eq!(refused(9), None);
    }

    fn aliases_refused(rest: &str) -> String {
        let kdl = format!(
            "station {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\n\
             netrom {{ id \"N7LEM-9\" }}\n\
             tnc {{ address unix \"/run/packetd/sessions.sock\" }}\n{rest}"
        );
        let config = crate::testing::parse(&kdl).unwrap();
        Destinations::from_config(&config).unwrap_err().to_string()
    }

    #[test]
    fn two_services_may_not_advertise_one_alias() {
        assert_eq!(
            aliases_refused(
                r#"
services {
    bbs { address ax25 "N7LEM-1"; address netrom "LEMBBS" quality=200 }
    chat { address ax25 "N7LEM-2"; address netrom "lembbs" quality=100 }
}
"#
            ),
            "the BBS and chat both advertise the alias LEMBBS"
        );
    }

    #[test]
    fn a_service_may_not_advertise_the_nodes_alias() {
        assert_eq!(
            aliases_refused(
                r#"
services {
    node { address netrom "LEMHUB" }
    bbs { address ax25 "N7LEM-1"; address netrom "LEMHUB" quality=200 }
}
"#
            ),
            "the BBS and the node both advertise the alias LEMHUB"
        );
    }

    #[test]
    fn a_ttylink_port_may_not_advertise_a_services_alias() {
        assert_eq!(
            aliases_refused(
                r#"
services {
    bbs { address ax25 "N7LEM-1"; address netrom "LEMBBS" quality=200 }
}
ttylink {
    address ax25 "N7LEM-6"
    address netrom "LEMBBS" quality=200
    operator { address tcp "127.0.0.1" 9030; callsign "N7LEM"; slots 1 }
}
"#
            ),
            "ttylink and the BBS both advertise the alias LEMBBS"
        );
    }

    #[test]
    fn an_interface_of_lsockemuds_may_not_advertise_the_nodes_alias() {
        assert_eq!(
            aliases_refused(
                r#"
services { node { address netrom "LEMHUB" }; }
lsockemud { interface "nr0" { netrom { id "N7LEM-5"; alias "LEMHUB" }; }; }
"#
            ),
            "the node and lsockemud's interface nr0 both advertise the alias LEMHUB"
        );
    }

    #[test]
    fn two_interfaces_of_lsockemuds_may_not_advertise_one_alias() {
        assert_eq!(
            aliases_refused(
                r#"
lsockemud {
    interface "nr0" { netrom { id "N7LEM-5"; alias "LEMLNX" }; }
    interface "nr1" { netrom { id "N7LEM-6"; alias "LEMLNX" }; }
}
"#
            ),
            "lsockemud's interface nr0 and lsockemud's interface nr1 both advertise the alias LEMLNX"
        );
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
        config.ttylink = Some(crate::ttylink::TtyLink {
            addresses: vec![
                Address::Ax25 { id: id("N7LEM-6"), ports: port::Ports::Every },
                Address::Netrom { alias: alias("LEMTLK"), quality: quality(200) },
                Address::Tcp(crate::services::TcpBinding {
                    addr: "127.0.0.1:87".parse().unwrap(),
                    tls: None,
                }),
            ],
            operator: crate::ttylink::Operator {
                address: "127.0.0.1:9030".parse().unwrap(),
                callsign: "N7LEM".parse::<urf::station::Callsign>().unwrap(),
                slots: std::num::NonZeroUsize::MIN,
                busy: None,
                away: None,
            },
        });
        let table = Destinations::with_ttylink(&config, |port| port.operator.callsign).unwrap();
        let port = "N7LEM".parse::<urf::station::Callsign>().unwrap();
        assert_eq!(table.service_for(&at("N7LEM-6")), Service::TtyLink(port));
        assert_eq!(table.service_for(&at("LEMTLK")), Service::TtyLink(port));
        assert_eq!(table.service_named(&named("ttylink")), Service::TtyLink(port));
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
