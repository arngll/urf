// SPDX-License-Identifier: ISC

//! Routing for incoming packetd sessions.
//!
//! Design: [session-daemon](/docs/stationd/design/session-daemon.md)
//!
//! When packetd delivers an incoming session (a network
//! circuit or a direct link), the [`Router`] selects the service that
//! handles it, by the destination station ID the remote called — the
//! ax25d model.  [`Destinations`] is that table, read from the
//! services the station configures: each declares the station IDs it
//! answers to, and a station ID no service claims belongs to the node.

use std::collections::HashMap;
use std::sync::Arc;

use thiserror::Error;

use crate::circuit::Circuit;
use crate::config;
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
    /// What the service is called, as the destinations table enters it
    /// and a conflict report names it.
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
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    /// Two services cannot answer to the same station ID.
    #[error("{first} and {second} are both configured as {name}")]
    NameConflict { name: String, first: String, second: String },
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

/// Which service answers at each station ID the station listens on.
///
/// Built from configuration: every service declares the addresses it
/// answers to, and a caller reaching one of them lands in that
/// service rather than at the node prompt.  A station ID no service
/// claims is the node's own — the node answers.
#[derive(Debug, Clone)]
pub struct Destinations<T = ()> {
    by_id: HashMap<station::Id, Service<T>>,
    ports: HashMap<station::Id, config::services::Ports>,
    by_name: HashMap<config::services::Name, Service<T>>,
    advertised: Vec<Advertised<T>>,
    ttylink: Option<T>,
}

impl Destinations {
    /// Read the station's services into a table of who answers where.
    ///
    /// Two services claiming one station ID is a configuration error:
    /// the station cannot know which the caller wanted.
    pub fn from_config(config: &crate::config::Config) -> Result<Self, Error> {
        Self::with_ttylink(config, |_| ())
    }
}

impl<T: Clone> Destinations<T> {
    pub fn with_ttylink(
        config: &crate::config::Config,
        ttylink: impl FnOnce(&config::ttylink::TtyLink) -> T,
    ) -> Result<Self, Error> {
        let port = config.ttylink.as_ref().map(|config| (config, ttylink(config)));
        let mut table = Self {
            by_id: HashMap::new(),
            ports: HashMap::new(),
            by_name: HashMap::new(),
            advertised: Vec::new(),
            ttylink: None,
        };
        if let Some((config, port)) = port {
            table.add(&config.addresses, &Service::TtyLink(port.clone()), None)?;
            table.ttylink = Some(port);
        }
        let Some(services) = &config.services else { return Ok(table) };

        if let Some(mail) = &services.bbs {
            table.add(&mail.address, &Service::Bbs, None)?;
            if let Some(abtp) = &mail.abtp {
                table.add(&abtp.address, &Service::Abtp, None)?;
            }
        }
        if let Some(chat) = &services.chat {
            table.add(&chat.address, &Service::Chat, None)?;
        }
        if let Some(convers) = &services.convers {
            table.add(&convers.address, &Service::Convers, None)?;
        }
        for spawn in &services.spawn {
            let service = Service::Spawn(Arc::new(spawn.clone()));
            table.add(&spawn.address, &service, None)?;
        }
        for gateway in &services.gateway {
            let service = Service::Gateway(Arc::new(gateway.clone()));
            table.add(&gateway.address, &service, None)?;
        }
        // The node's aliases reach the station ID NET/ROM circuits are
        // addressed to, which no address block need name.
        if let Some(node) = &services.node {
            let circuits = *config.netrom.as_ref().map_or(&config.station.id, |netrom| &netrom.id);
            table.add(&node.address, &Service::Node, Some(circuits))?;
        }
        Ok(table)
    }

    /// Enter a service at its addresses.  A NET/ROM alias reaches the
    /// block's first AX.25 station ID, or `reaching` when the block
    /// names none.
    fn add(
        &mut self,
        addresses: &[config::services::Address],
        service: &Service<T>,
        reaching: Option<station::Id>,
    ) -> Result<(), Error> {
        let name = &service.name();
        let mut reaching = reaching;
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
                config::services::Address::Netrom { .. } => {}
                // A TCP address is a listening socket, not a station ID.
                config::services::Address::Tcp(_) => {
                    if let Some(existing) = self.by_name.get(name) {
                        return Err(Error::NameConflict {
                            name: name.to_string(),
                            first: existing.name().to_string(),
                            second: service.name().to_string(),
                        });
                    }
                    self.by_name.insert(name.clone(), service.clone());
                }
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

    /// Whether this station answers at `id`, by a service's own
    /// address or by the node's.
    ///
    /// A call placed to one of these is a call to ourselves, and goes
    /// to packetd's loopback rather than out over the air.
    pub fn answers_at(&self, id: &station::Id) -> bool {
        self.by_id.contains_key(id)
    }

    /// The service answering at `dialled`.
    ///
    /// A service's own station ID is matched first, SSID and all.
    /// Failing that, a caller who dialled a service's NET/ROM alias
    /// reaches it too — an alias names the service whatever SSID is
    /// attached.
    ///
    /// The node answers for any station ID no service claimed, so a
    /// caller always reaches something, and for every X.121 number
    /// and HAM-64 address, since no service claims those.
    pub fn service_for(
        &self,
        dialled: &Address,
        named: Option<&config::services::Name>,
    ) -> Service<T> {
        let id = match dialled {
            Address::Station(id) => id,
            Address::Socket(_) => {
                return named
                    .and_then(|name| self.by_name.get(name))
                    .cloned()
                    .unwrap_or(Service::Node);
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

    /// The NET/ROM aliases this station advertises: each with the
    /// station ID it reaches and the quality to advertise it at.
    ///
    /// packetd broadcasts these; nothing else reads them.
    pub fn advertised(
        &self,
    ) -> impl Iterator<Item = (&station::Id, &netrom::Alias, netrom::routing::Quality)> {
        self.advertised.iter().map(|a| (&a.reaching, &a.alias, a.quality))
    }

    /// The station IDs a service claims.
    ///
    /// packetd is told to listen on each of them, since a caller
    /// reaching one is a session this station runs.  The node's own
    /// station ID is not among them: no service claims it, and
    /// [`service_for`](Self::service_for) answers the node for
    /// anything unclaimed.
    pub fn ids(&self) -> impl Iterator<Item = (&station::Id, &config::services::Ports)> {
        self.ports.iter()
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
#[derive(Debug)]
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
    pub circuit: CircuitId,
    pub service: Option<config::services::Name>,
}

/// What the router did with an arrival.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answered {
    Transfer,
    Refused,
}

/// Selects the service for an incoming session.
///
/// The packetd calls [`route`](Router::route) when a new
/// session is accepted, handing over the connected [`Circuit`].  The
/// implementation decides which handler runs the session, spawns it,
/// and owns the session for its lifetime.
#[async_trait::async_trait]
pub trait Router: Send + Sync + 'static {
    /// Route an incoming session to its service.
    ///
    /// Awaited on packetd's task.  Implementations must not block;
    /// spawn any long-running work as a separate task.
    async fn route(&self, info: Info, circuit: Circuit) -> Answered;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::services::{AbtpService, Address, NodeService, ServicesConfig};
    use crate::config::{
        ChatConfig,
        services::{Name, Program, SpawnServiceConfig},
    };

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn alias(s: &str) -> netrom::Alias {
        netrom::Alias::parse(s).unwrap()
    }

    fn quality(q: u8) -> netrom::routing::Quality {
        netrom::routing::Quality::new(q).unwrap()
    }

    #[test]
    fn a_caller_at_the_abtp_station_id_reaches_abtp() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.bbs.as_mut().unwrap().abtp = Some(AbtpService {
            address: vec![
                Address::Ax25 { id: id("N7LEM-5"), ports: crate::config::services::Ports::Every },
                Address::Netrom { alias: alias("LEMABT"), quality: quality(200) },
            ],
        });
        let destinations = Destinations::from_config(&config).unwrap();

        assert_eq!(destinations.service_for(&at("N7LEM-5"), None), Service::Abtp);
        assert_eq!(destinations.service_for(&at("LEMABT"), None), Service::Abtp);
        assert_eq!(destinations.service_for(&at("N7LEM-1"), None), Service::Bbs);
        assert!(destinations.ids().any(|(c, _)| *c == id("N7LEM-5")));
    }

    /// A station whose BBS, chat and one spawn service each answer
    /// somewhere of their own.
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
    fn the_node_service_answers_at_its_addresses_and_its_alias_is_the_nodes() {
        let mut config = configured();
        config.netrom = Some(config::NetromStation { id: id("N7LEM-3"), routes: Vec::new() });
        config.services.as_mut().unwrap().node = Some(NodeService {
            address: vec![
                Address::Ax25 { id: id("N7LEM-2"), ports: crate::config::services::Ports::Every },
                Address::Netrom { alias: alias("LEMHUB"), quality: quality(200) },
            ],
        });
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
            [
                ("N7LEM-1".to_string(), "LEMBBS".to_string(), 200),
                ("N7LEM-3".to_string(), "LEMHUB".to_string(), 200)
            ],
            "the node's alias reaches the station ID NET/ROM circuits are addressed to"
        );
        assert_eq!(config.node_alias().map(ToString::to_string), Some("LEMHUB".to_string()));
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
            matches!(table.service_for(&socket("[::]:8023"), Some(&config::services::Name::given("WX"))), Service::Spawn(cfg) if cfg.name.as_str() == "WX")
        );
        assert_eq!(
            table.service_for(&socket("[::]:8023"), None),
            Service::Node,
            "a socket is where a service answers, not what it is: an arrival naming none is the node's"
        );
        assert_eq!(
            table.service_for(
                &socket("127.0.0.1:8010"),
                Some(&config::services::Name::given("telnet"))
            ),
            Service::Node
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
        assert_eq!(
            table.service_for(&socket, Some(&config::services::Name::given("ttylink"))),
            Service::TtyLink(port)
        );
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
