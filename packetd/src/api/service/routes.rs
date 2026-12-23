// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use protocol::rose::route::Mask;
use tonic::Status;
use urf::types::netrom::routing::{self, Word};
use urf::types::station;
use urf::wire::station::{Loopback, RouteRemove, Routes};
use urf::wire::{Bounded, Malformed, ax25, netrom, rose, status};

use super::{Service, not_offered, stopping};
use crate::identity::RoseRoute;
use crate::{port, router};

fn not_found(what: &str) -> Status {
    status::refused(ErrorReason::RouteNotFound, format!("there is no route to {what}"))
}

impl Service {
    pub(super) fn rose_route(&self, route: &rose::Route) -> Result<RoseRoute, Status> {
        let mask = u8::try_from(route.digits.get()).ok().and_then(Mask::new);
        Ok(RoseRoute {
            prefix: route.prefix,
            mask: mask.ok_or_else(|| Malformed::new("rose.digits", "not 0 to 10"))?,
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
            router::Word::Inp3 { hops, time } => Word::Inp3 { hops, rtt: time.duration() },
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

    fn rose_routes(&self) -> Vec<rose::Route> {
        let routes = self.0.stack.routes();
        let given = |route: &RoseRoute| {
            Some(rose::Route {
                prefix: route.prefix,
                digits: Bounded::new(u32::try_from(route.mask.digits()).ok()?)?,
                neighbor: route.neighbor,
                port: self.port_name(route.port)?,
            })
        };
        routes.rose().iter().filter_map(given).collect()
    }

    fn loopback_routes(&self) -> Vec<Loopback> {
        let live = self.live();
        let ax25 = live.ax25.all().filter_map(|(_, open)| station_loopback(&open.name));
        let netrom = live.netrom.all().filter_map(|(_, open)| netrom_loopback(&open.name));
        let rose = live.rose.all().map(|(_, open)| Loopback::Rose(open.name.clone()));
        ax25.chain(netrom).chain(rose).collect()
    }

    pub(super) async fn routes(&self) -> Result<Routes, Status> {
        let known = match self.0.stack.router() {
            Some(router) => router.routes().await.map_err(|router::NoRouter| stopping())?,
            None => router::Snapshot::default(),
        };
        let destinations = known.destinations.iter();
        Ok(Routes {
            destinations: destinations.filter_map(|known| self.destination(known)).collect(),
            rose: self.rose_routes(),
            loopback: self.loopback_routes(),
        })
    }
}

fn netrom_loopback(name: &netrom::Name) -> Option<Loopback> {
    name.station().map(|_| Loopback::Netrom(name.clone()))
}

fn station_loopback(name: &ax25::Name) -> Option<Loopback> {
    matches!(name.role, ax25::Role::Station { .. }).then(|| Loopback::Ax25(name.clone()))
}
