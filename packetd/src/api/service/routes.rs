// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use tonic::Status;
use urf::netrom::routing::{self, Word};
use urf::packet::status;
use urf::station;
use urf::station::wire::{Loopback, RouteRemove, Routes};
use urf::{ax25, flexnet as urf_flexnet, netrom, rose};

use super::{Service, not_offered, stopping};
use crate::identity::{self, RoseRoute};
use crate::{flexnet, port, router};

fn not_found(what: &str) -> Status {
    status::refused(ErrorReason::RouteNotFound, format!("there is no route to {what}"))
}

fn no_named_node(node: &rose::wire::NamedNode) -> Status {
    let why = format!("there is no ROSE node {} at {}", node.ax25, node.address);
    status::refused(ErrorReason::RouteNotFound, why)
}

impl Service {
    pub(super) fn rose_route(&self, route: &rose::wire::Route) -> Result<RoseRoute, Status> {
        Ok(RoseRoute {
            prefix: route.prefix,
            digits: route.digits,
            neighbor: route.neighbor,
            port: self.port_named(&route.port, "rose.port")?,
        })
    }

    pub(super) async fn remove_route(&self, route: RouteRemove) -> Result<(), Status> {
        match route {
            RouteRemove::Forget(node) => self.forget(node).await,
            RouteRemove::Rose(route) => {
                let removed = self.0.stack.remove_rose(&self.rose_route(&route)?)?;
                removed.then_some(()).ok_or_else(|| not_found(&route.prefix.to_string()))
            }
            RouteRemove::RoseNode(node) => {
                let removed = self.0.stack.remove_rose_node(&node)?;
                removed.then_some(()).ok_or_else(|| no_named_node(&node))
            }
        }
    }

    async fn forget(&self, node: station::Id) -> Result<(), Status> {
        if !self.0.stack.offers_netrom() {
            return Err(not_offered("NET/ROM"));
        }
        let forgotten = match self.0.stack.router() {
            Some(router) => router.forget(node).await.map_err(|router::NoRouter| stopping())?,
            None => false,
        };
        forgotten.then_some(()).ok_or_else(|| not_found(&node.to_string()))
    }

    pub(super) fn port_name(&self, port: port::Num) -> Option<port::Name> {
        self.0.switch.port_name(port)
    }

    pub(super) fn destination(&self, known: &router::Destination) -> Option<routing::Destination> {
        let word = match known.word {
            router::Word::Netrom { obsolescence } => Word::Netrom { obsolescence },
            router::Word::Inp3 { hops, time } => Word::Inp3 { hops, rtt: time },
        };
        Some(routing::Destination {
            station: known.station,
            aliases: known.aliases.clone(),
            neighbor: known.neighbor,
            quality: known.quality,
            word,
            port: self.port_name(known.port)?,
        })
    }

    fn rose_routes(&self, routes: &identity::Routes) -> Vec<rose::wire::Route> {
        let given = |route: &RoseRoute| {
            Some(rose::wire::Route {
                prefix: route.prefix,
                digits: route.digits,
                neighbor: route.neighbor,
                port: self.port_name(route.port)?,
            })
        };
        routes.rose().iter().filter_map(given).collect()
    }

    fn flexnet_destination(
        &self,
        known: &flexnet::Destination,
    ) -> Option<urf_flexnet::wire::Destination> {
        let flexnet::Destination { addresses, cost, via, held_down } = *known;
        Some(urf_flexnet::wire::Destination {
            addresses,
            cost,
            neighbor: via.id,
            port: self.port_name(via.port)?,
            held_down,
        })
    }

    fn loopback_routes(&self) -> Vec<Loopback> {
        let live = self.live();
        let ax25 = live.ax25.all().filter_map(|(_, open)| station_loopback(&open.name));
        let netrom = live.netrom.all().filter_map(|(_, open)| netrom_loopback(&open.name));
        let rose = live.rose.all().filter_map(|(_, open)| rose_loopback(&open.name));
        ax25.chain(netrom).chain(rose).collect()
    }

    pub(super) async fn routes(&self) -> Result<Routes, Status> {
        let known = match self.0.stack.router() {
            Some(router) => router.routes().await.map_err(|router::NoRouter| stopping())?,
            None => router::Snapshot::default(),
        };
        let flexnet = match self.0.stack.flexnet() {
            Some(flexnet) => {
                flexnet.destinations().await.map_err(|flexnet::NoFlexnet| stopping())?
            }
            None => Vec::new(),
        };
        let destinations = known.destinations.iter();
        let configured = self.0.stack.routes();
        Ok(Routes {
            destinations: destinations.filter_map(|known| self.destination(known)).collect(),
            rose: self.rose_routes(&configured),
            rose_nodes: configured.rose_nodes().to_vec(),
            flexnet: flexnet.iter().filter_map(|known| self.flexnet_destination(known)).collect(),
            loopback: self.loopback_routes(),
        })
    }
}

fn netrom_loopback(name: &netrom::wire::Name) -> Option<Loopback> {
    name.station().map(|_| Loopback::Netrom(name.clone()))
}

fn station_loopback(name: &ax25::wire::Name) -> Option<Loopback> {
    matches!(name.role, ax25::wire::Role::Station { .. }).then(|| Loopback::Ax25(name.clone()))
}

fn rose_loopback(name: &rose::wire::Name) -> Option<Loopback> {
    matches!(name, rose::wire::Name::Station { .. }).then(|| Loopback::Rose(name.clone()))
}
