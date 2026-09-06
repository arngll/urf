// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Routing for incoming engine sessions.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! When the protocol engine delivers an incoming session (a network
//! circuit or a direct link), the [`Router`] selects the service that
//! handles it, by the destination callsign the remote called — the
//! ax25d model.  [`Destinations`] is that table, read from the
//! services the station configures: each declares the callsigns it
//! answers to, and a callsign no service claims belongs to the node.

use std::collections::HashMap;
use std::sync::Arc;

use thiserror::Error;

use crate::core::transport::CircuitId;
use crate::protocol::transport::Adapter;
use crate::types::{config, netrom, port, station};

/// An incoming session's addressing, passed to the [`Router`].
#[derive(Debug)]
pub struct Info {
    /// The remote station (who is calling).
    pub remote: station::Id,
    /// The local callsign the remote called (node call, BBS call,
    /// chat call, …).  The router selects the service by this.
    pub local: station::Id,
    /// Whether this is a network circuit or a direct link.
    pub kind: Kind,
    /// The port the session arrived on (`None` for circuits).
    pub port: Option<port::Num>,
    pub circuit: CircuitId,
}

/// The kind of incoming session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Network circuit session (NET/ROM).
    Circuit,
    /// Direct link session (AX.25).
    Link,
}

/// Selects the service for an incoming session.
///
/// The protocol engine calls [`route`](Router::route) when a new
/// session is accepted, handing over the connected [`Adapter`].  The
/// implementation decides which handler runs the session, spawns it,
/// and owns the session for its lifetime.
pub trait Router: Send + Sync + 'static {
    /// Route an incoming session to its service.
    ///
    /// Called on the engine's task.  Implementations must not block;
    /// spawn any long-running work as a separate task.
    fn route(&self, info: Info, adapter: Arc<dyn Adapter>);
}

// ── Destinations ─────────────────────────────────────────────────

/// The service a caller reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Service {
    /// The node's command interface.
    Node,
    /// The BBS.
    Bbs,
    /// Chat.
    Chat,
    /// An external program.
    Spawn(Box<config::services::SpawnServiceConfig>),
}

/// Two services cannot answer to the same callsign.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{first} and {second} are both configured at {callsign}")]
pub struct Conflict {
    /// The callsign claimed twice.
    pub callsign: station::Id,
    /// The service that claimed it first.
    pub first: String,
    /// The service that claimed it second.
    pub second: String,
}

/// Which service answers at each callsign the station listens on.
///
/// Built from configuration: every service declares the addresses it
/// answers to, and a caller reaching one of them lands in that
/// service rather than at the node prompt.  A callsign no service
/// claims is the node's own — the node answers.
#[derive(Debug, Clone, Default)]
pub struct Destinations {
    by_callsign: HashMap<station::Id, Service>,
    advertised: Vec<(netrom::Alias, netrom::routing::Quality, Service)>,
}

impl Destinations {
    /// Read the station's services into a table of who answers where.
    ///
    /// Two services claiming one callsign is a configuration error:
    /// the station cannot know which the caller wanted.
    pub fn from_config(config: &station::Config) -> Result<Self, Conflict> {
        let mut table = Self::default();
        let Some(services) = &config.services else { return Ok(table) };

        if let Some(mail) = &services.mail {
            table.add("the BBS", &mail.address, Service::Bbs)?;
        }
        if let Some(chat) = &services.chat {
            table.add("chat", &chat.address, Service::Chat)?;
        }
        for spawn in &services.spawn {
            let service = Service::Spawn(Box::new(spawn.clone()));
            table.add(&spawn.name.clone(), &spawn.address, service)?;
        }
        Ok(table)
    }

    fn add(
        &mut self,
        name: &str,
        addresses: &[config::services::Address],
        service: Service,
    ) -> Result<(), Conflict> {
        for address in addresses {
            match address {
                config::services::Address::Ax25(id) => {
                    if let Some(existing) = self.by_callsign.get(id) {
                        return Err(Conflict {
                            callsign: id.clone(),
                            first: describe(existing),
                            second: name.to_string(),
                        });
                    }
                    self.by_callsign.insert(id.clone(), service.clone());
                }
                config::services::Address::Netrom { alias, quality } => {
                    self.advertised.push((alias.clone(), *quality, service.clone()));
                }
                // A TCP address is a listening socket, not a callsign.
                config::services::Address::Tcp(_) => {}
            }
        }
        Ok(())
    }

    /// The service answering at `callsign`.
    ///
    /// A service's own callsign is matched first, SSID and all.
    /// Failing that, a caller who dialled a service's NET/ROM alias
    /// reaches it too — an alias names the service whatever SSID is
    /// attached, which is how a caller reaches the BBS by typing
    /// `C LEMBBS` rather than its callsign.
    ///
    /// The node answers for any callsign no service claimed, so a
    /// caller always reaches something.
    pub fn service_for(&self, callsign: &station::Id) -> Service {
        if let Some(service) = self.by_callsign.get(callsign) {
            return service.clone();
        }
        self.advertised
            .iter()
            .find(|(alias, _, _)| alias.as_str().eq_ignore_ascii_case(callsign.callsign()))
            .map(|(_, _, service)| service.clone())
            .unwrap_or(Service::Node)
    }

    /// The NET/ROM aliases this station advertises, with the quality
    /// to advertise each at.
    ///
    /// The protocol engine broadcasts these; nothing else reads them.
    pub fn advertised(&self) -> impl Iterator<Item = (&netrom::Alias, netrom::routing::Quality)> {
        self.advertised.iter().map(|(alias, quality, _)| (alias, *quality))
    }

    /// The callsigns a service claims.
    ///
    /// The engine is told to listen on each of them, since a caller
    /// reaching one is a session this station runs.  The node's own
    /// callsign is not among them: no service claims it, and
    /// [`service_for`](Self::service_for) answers the node for
    /// anything unclaimed.
    pub fn callsigns(&self) -> impl Iterator<Item = &station::Id> {
        self.by_callsign.keys()
    }
}

/// How a service is named in a conflict report.
fn describe(service: &Service) -> String {
    match service {
        Service::Node => "the node".to_string(),
        Service::Bbs => "the BBS".to_string(),
        Service::Chat => "chat".to_string(),
        Service::Spawn(cfg) => cfg.name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::config::services::{Address, MailProtocols, ServicesConfig};
    use crate::types::config::{ChatConfig, services::SpawnServiceConfigBuilder};

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn alias(s: &str) -> netrom::Alias {
        netrom::Alias::parse(s).unwrap()
    }

    fn quality(q: u8) -> netrom::routing::Quality {
        netrom::routing::Quality::new(q).unwrap()
    }

    /// A station whose BBS, chat and one spawn service each answer
    /// somewhere of their own.
    fn configured() -> station::Config {
        let mut config = station::Config::default();
        config.identity.node_id = Some(id("N7LEM"));
        config.services = Some(ServicesConfig {
            mail: Some(MailProtocols {
                address: vec![
                    Address::Ax25(id("N7LEM-1")),
                    Address::Netrom { alias: alias("LEMBBS"), quality: quality(200) },
                ],
                smtp: None,
                pop3: None,
                nntp: None,
                imap: None,
                ftp: None,
            }),
            chat: Some(ChatConfig {
                address: vec![Address::Ax25(id("N7LEM-4"))],
                ..ChatConfig::default()
            }),
            spawn: vec![
                SpawnServiceConfigBuilder::default()
                    .name("WX")
                    .program("/usr/local/bin/wx")
                    .address(vec![Address::Ax25(id("N7LEM-3"))])
                    .build()
                    .unwrap(),
            ],
            ..ServicesConfig::default()
        });
        config
    }

    #[test]
    fn a_caller_reaches_the_service_at_the_callsign_it_dialled() {
        let table = Destinations::from_config(&configured()).unwrap();
        assert_eq!(table.service_for(&id("N7LEM-1")), Service::Bbs);
        assert_eq!(table.service_for(&id("N7LEM-4")), Service::Chat);
        assert!(
            matches!(table.service_for(&id("N7LEM-3")), Service::Spawn(cfg) if cfg.name == "WX")
        );
    }

    #[test]
    fn a_callsign_no_service_claims_reaches_the_node() {
        let table = Destinations::from_config(&configured()).unwrap();
        assert_eq!(table.service_for(&id("N7LEM")), Service::Node);
        assert_eq!(table.service_for(&id("N7LEM-9")), Service::Node);
    }

    #[test]
    fn a_caller_reaches_a_service_by_its_alias_whatever_the_ssid() {
        let table = Destinations::from_config(&configured()).unwrap();
        assert_eq!(table.service_for(&id("LEMBBS")), Service::Bbs);
        assert_eq!(table.service_for(&id("LEMBBS-7")), Service::Bbs);
    }

    #[test]
    fn a_station_with_no_services_sends_every_caller_to_the_node() {
        let table = Destinations::from_config(&station::Config::default()).unwrap();
        assert_eq!(table.service_for(&id("N7LEM-1")), Service::Node);
    }

    #[test]
    fn two_services_at_one_callsign_is_a_configuration_error() {
        let mut config = configured();
        let services = config.services.as_mut().unwrap();
        services.chat.as_mut().unwrap().address = vec![Address::Ax25(id("N7LEM-1"))];

        let err = Destinations::from_config(&config).unwrap_err();
        assert_eq!(err.callsign, id("N7LEM-1"));
        assert_eq!(err.first, "the BBS");
        assert_eq!(err.second, "chat");
        assert_eq!(err.to_string(), "the BBS and chat are both configured at N7LEM-1");
    }

    #[test]
    fn the_aliases_a_station_advertises_carry_their_quality() {
        let table = Destinations::from_config(&configured()).unwrap();
        let advertised: Vec<_> =
            table.advertised().map(|(a, q)| (a.to_string(), q.get())).collect();
        assert_eq!(advertised, vec![("LEMBBS".to_string(), 200)]);
    }
}
