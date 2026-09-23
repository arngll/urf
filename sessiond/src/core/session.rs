// SPDX-License-Identifier: MIT

//! Routing for incoming engine sessions.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! When the protocol engine delivers an incoming session (a network
//! circuit or a direct link), the [`Router`] selects the service that
//! handles it, by the destination station ID the remote called — the
//! ax25d model.  [`Destinations`] is that table, read from the
//! services the station configures: each declares the station IDs it
//! answers to, and a station ID no service claims belongs to the node.

use std::collections::HashMap;
use std::sync::Arc;

use thiserror::Error;

use crate::core::transport::{Address, CircuitId, Protocol};
use crate::protocol::transport::Circuit;
use crate::types::{config, netrom, station};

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
    pub port: Option<String>,
    pub circuit: CircuitId,
    pub service: Option<config::services::Name>,
}

/// What the router did with an arrival.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answered {
    Session(crate::types::keys::SessionKey),
    Transfer,
    Refused,
}

/// Selects the service for an incoming session.
///
/// The protocol engine calls [`route`](Router::route) when a new
/// session is accepted, handing over the connected [`Circuit`].  The
/// implementation decides which handler runs the session, spawns it,
/// and owns the session for its lifetime.
#[async_trait::async_trait]
pub trait Router: Send + Sync + 'static {
    /// Route an incoming session to its service.
    ///
    /// Awaited on the engine's task.  Implementations must not block;
    /// spawn any long-running work as a separate task.
    async fn route(&self, info: Info, circuit: Circuit) -> Answered;
}

// ── Destinations ─────────────────────────────────────────────────

/// The service a caller reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Service {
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
struct Advertised {
    alias: netrom::Alias,
    quality: netrom::routing::Quality,
    reaching: station::Id,
    service: Service,
}

/// Which service answers at each station ID the station listens on.
///
/// Built from configuration: every service declares the addresses it
/// answers to, and a caller reaching one of them lands in that
/// service rather than at the node prompt.  A station ID no service
/// claims is the node's own — the node answers.
#[derive(Debug, Clone, Default)]
pub struct Destinations {
    by_id: HashMap<station::Id, Service>,
    ports: HashMap<station::Id, config::services::Ports>,
    by_name: HashMap<config::services::Name, Service>,
    advertised: Vec<Advertised>,
}

impl Destinations {
    /// Read the station's services into a table of who answers where.
    ///
    /// Two services claiming one station ID is a configuration error:
    /// the station cannot know which the caller wanted.
    pub fn from_config(config: &station::Config) -> Result<Self, Error> {
        let mut table = Self::default();
        let Some(services) = &config.services else { return Ok(table) };

        if let Some(mail) = &services.bbs {
            table.add(
                &config::services::Name::given("the BBS"),
                &mail.address,
                &Service::Bbs,
                None,
            )?;
            if let Some(abtp) = &mail.abtp {
                table.add(
                    &config::services::Name::given("ABTP"),
                    &abtp.address,
                    &Service::Abtp,
                    None,
                )?;
            }
        }
        if let Some(chat) = &services.chat {
            table.add(
                &config::services::Name::given("chat"),
                &chat.address,
                &Service::Chat,
                None,
            )?;
        }
        if let Some(convers) = &services.convers {
            table.add(
                &config::services::Name::given("the conference"),
                &convers.address,
                &Service::Convers,
                None,
            )?;
        }
        for spawn in &services.spawn {
            let service = Service::Spawn(Arc::new(spawn.clone()));
            table.add(&spawn.name, &spawn.address, &service, None)?;
        }
        for gateway in &services.gateway {
            let service = Service::Gateway(Arc::new(gateway.clone()));
            table.add(&gateway.name, &gateway.address, &service, None)?;
        }
        // The node's aliases reach the station ID NET/ROM circuits are
        // addressed to, which no address block need name.
        if let Some(node) = &services.node {
            let circuits =
                config.netrom.as_ref().map_or(&config.station.id, |netrom| &netrom.id).clone();
            table.add(
                &config::services::Name::given("the node"),
                &node.address,
                &Service::Node,
                Some(circuits),
            )?;
        }
        Ok(table)
    }

    /// Enter a service at its addresses.  A NET/ROM alias reaches the
    /// block's first AX.25 station ID, or `reaching` when the block
    /// names none.
    fn add(
        &mut self,
        name: &config::services::Name,
        addresses: &[config::services::Address],
        service: &Service,
        reaching: Option<station::Id>,
    ) -> Result<(), Error> {
        let mut reaching = reaching;
        for address in addresses {
            match address {
                config::services::Address::Ax25 { id, ports } => {
                    if let Some(existing) = self.by_id.get(id) {
                        return Err(Error::Conflict {
                            id: id.clone(),
                            first: describe(existing),
                            second: name.to_string(),
                        });
                    }
                    self.by_id.insert(id.clone(), service.clone());
                    self.ports.insert(id.clone(), ports.clone());
                    reaching.get_or_insert_with(|| id.clone());
                }
                config::services::Address::Netrom { .. } => {}
                // A TCP address is a listening socket, not a station ID.
                config::services::Address::Tcp(_) => {
                    if let Some(existing) = self.by_name.get(name) {
                        return Err(Error::NameConflict {
                            name: name.to_string(),
                            first: describe(existing),
                            second: describe(service),
                        });
                    }
                    self.by_name.insert(name.clone(), service.clone());
                }
            }
        }
        for address in addresses {
            if let config::services::Address::Netrom { alias, quality } = address {
                let Some(reaching) = &reaching else {
                    return Err(Error::Unreachable {
                        service: name.to_string(),
                        alias: alias.clone(),
                    });
                };
                self.advertised.push(Advertised {
                    alias: alias.clone(),
                    quality: *quality,
                    reaching: reaching.clone(),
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
    /// to the engine's loopback rather than out over the air.
    pub(crate) fn answers_at(&self, id: &station::Id) -> bool {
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
    pub(crate) fn service_for(
        &self,
        dialled: &Address,
        named: Option<&config::services::Name>,
    ) -> Service {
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
            .find(|a| a.alias.as_str().eq_ignore_ascii_case(id.callsign()))
            .map_or(Service::Node, |a| a.service.clone())
    }

    /// The NET/ROM aliases this station advertises: each with the
    /// station ID it reaches and the quality to advertise it at.
    ///
    /// The protocol engine broadcasts these; nothing else reads them.
    pub fn advertised(
        &self,
    ) -> impl Iterator<Item = (&station::Id, &netrom::Alias, netrom::routing::Quality)> {
        self.advertised.iter().map(|a| (&a.reaching, &a.alias, a.quality))
    }

    /// The station IDs a service claims.
    ///
    /// The engine is told to listen on each of them, since a caller
    /// reaching one is a session this station runs.  The node's own
    /// station ID is not among them: no service claims it, and
    /// [`service_for`](Self::service_for) answers the node for
    /// anything unclaimed.
    pub(crate) fn ids(&self) -> impl Iterator<Item = (&station::Id, &config::services::Ports)> {
        self.ports.iter()
    }
}

/// How a service is named in a conflict report.
fn describe(service: &Service) -> String {
    match service {
        Service::Node => "the node".to_string(),
        Service::Bbs => "the BBS".to_string(),
        Service::Chat => "chat".to_string(),
        Service::Convers => "the conference".to_string(),
        Service::Spawn(cfg) => cfg.name.to_string(),
        Service::Gateway(cfg) => cfg.name.to_string(),
        Service::Abtp => "ABTP".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::config::services::{AbtpService, Address, NodeService, ServicesConfig};
    use crate::types::config::{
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
                Address::Ax25 {
                    id: id("N7LEM-5"),
                    ports: crate::types::config::services::Ports::Every,
                },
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
    fn configured() -> station::Config {
        let mut config =
            station::Config::new(crate::types::config::StationConfig::new(id("N7LEM")));
        config.services = Some(ServicesConfig {
            bbs: Some(crate::types::config::MailConfig {
                address: vec![
                    Address::Ax25 {
                        id: id("N7LEM-1"),
                        ports: crate::types::config::services::Ports::Every,
                    },
                    Address::Netrom { alias: alias("LEMBBS"), quality: quality(200) },
                ],
                ..Default::default()
            }),
            chat: Some(ChatConfig {
                address: vec![Address::Ax25 {
                    id: id("N7LEM-4"),
                    ports: crate::types::config::services::Ports::Every,
                }],
                ..ChatConfig::default()
            }),
            spawn: vec![SpawnServiceConfig {
                name: Name::parse("WX").unwrap(),
                program: Program::parse("/usr/local/bin/wx").unwrap(),
                args: Vec::new(),
                address: vec![Address::Ax25 {
                    id: id("N7LEM-3"),
                    ports: crate::types::config::services::Ports::Every,
                }],
            }],
            ..ServicesConfig::default()
        });
        config
    }

    fn at(s: &str) -> crate::core::transport::Address {
        crate::core::transport::Address::Station(id(s))
    }

    #[test]
    fn the_node_service_answers_at_its_addresses_and_its_alias_is_the_nodes() {
        let mut config = configured();
        config.netrom = Some(config::NetromStation { id: id("N7LEM-3") });
        config.services.as_mut().unwrap().node = Some(NodeService {
            address: vec![
                Address::Ax25 {
                    id: id("N7LEM-2"),
                    ports: crate::types::config::services::Ports::Every,
                },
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
            crate::types::config::services::TcpBinding {
                addr: "[::]:8023".parse().unwrap(),
                tls: None,
            },
        ));
        let table = Destinations::from_config(&config).unwrap();
        let socket = |s: &str| crate::core::transport::Address::Socket(s.parse().unwrap());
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
        let number = crate::core::transport::Address::X121(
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
        let table = Destinations::from_config(&station::Config::new(
            crate::types::config::StationConfig::new(id("N7LEM")),
        ))
        .unwrap();
        assert_eq!(table.service_for(&at("N7LEM-1"), None), Service::Node);
    }

    #[test]
    fn two_services_at_one_station_id_is_a_configuration_error() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.chat.as_mut().unwrap().address = vec![Address::Ax25 {
            id: id("N7LEM-1"),
            ports: crate::types::config::services::Ports::Every,
        }];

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
            table.advertised().map(|(at, a, q)| (at.clone(), a.to_string(), q.get())).collect();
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
}
