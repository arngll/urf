// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use rax25_wire::Reply;
use rustix::io::Errno;
use tokio::sync::watch;
use urf::packet::{self, Error};
use urf::types::netrom::routing::Quality;
use urf::types::{port, station};
use urf::wire::ax25::Path;
use urf::wire::netrom::NeighborSettings;
use urf::wire::rose::Route;
use urf::wire::station::{Neighbor, NeighborOptions, NeighborRemove, RouteRemove};

use crate::linux;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    AddAx25 { port: port::Name, address: station::Id, via: Path },
    RemoveAx25 { port: port::Name, address: station::Id },
    AddNetrom { port: port::Name, address: station::Id, via: Path, quality: Quality },
    RemoveNetrom { port: port::Name, address: station::Id },
    AddRose { route: Route, via: Path },
    RemoveRose(Route),
    ClearRose,
}

pub(crate) async fn change(
    packetd: &watch::Receiver<Option<packet::Handle>>,
    change: Change,
) -> Reply {
    let Some(packetd) = packetd.borrow().clone() else { return Reply::failed(Errno::NETDOWN) };
    match change.make(&packetd).await {
        Ok(()) => Reply::done(Vec::new()),
        Err(errno) => Reply::failed(errno),
    }
}

impl Change {
    pub(crate) async fn make(self, packetd: &packet::Handle) -> Result<(), Errno> {
        match self {
            Self::AddAx25 { port, address, via } => {
                let given = Neighbor {
                    port,
                    address,
                    via,
                    mode: None,
                    netrom: None,
                    max_calls: None,
                    options: NeighborOptions::default(),
                };
                add_ax25(packetd, given).await
            }
            Self::AddNetrom { port, address, via, quality } => {
                let configured = configured(packetd, &port, address).await?;
                let given = Neighbor {
                    port,
                    address,
                    via,
                    mode: None,
                    netrom: None,
                    max_calls: None,
                    options: NeighborOptions::default(),
                };
                let neighbor = with_quality(configured.unwrap_or(given), quality);
                packetd.neighbor_add(neighbor).await.map_err(|why| linux::errno_of(&why))
            }
            Self::RemoveAx25 { port, address } => {
                let removed = packetd.neighbor_remove(NeighborRemove { port, address }).await;
                done_when_absent(removed, ErrorReason::NeighborNotFound)
            }
            Self::RemoveNetrom { port, address } => {
                let removed = packetd.neighbor_remove(NeighborRemove { port, address }).await;
                einval_when_absent(removed, ErrorReason::NeighborNotFound)
            }
            Self::AddRose { route, via } => add_rose(packetd, route, via).await,
            Self::RemoveRose(route) => {
                let removed = packetd.route_remove(RouteRemove::Rose(route)).await;
                einval_when_absent(removed, ErrorReason::RouteNotFound)
            }
            Self::ClearRose => clear_rose(packetd).await,
        }
    }
}

async fn configured(
    packetd: &packet::Handle,
    port: &port::Name,
    address: station::Id,
) -> Result<Option<Neighbor>, Errno> {
    let neighbors = packetd.neighbors().await.map_err(|why| linux::errno_of(&why))?;
    let found = neighbors.into_iter().find(|status| {
        status.configured && status.neighbor.port == *port && status.neighbor.address == address
    });
    Ok(found.map(|status| status.neighbor))
}

async fn add_ax25(packetd: &packet::Handle, given: Neighbor) -> Result<(), Errno> {
    let neighbor = match configured(packetd, &given.port, given.address).await? {
        Some(configured) => Neighbor { via: given.via, ..configured },
        None => given,
    };
    packetd.neighbor_add(neighbor).await.map_err(|why| linux::errno_of(&why))
}

fn with_quality(neighbor: Neighbor, quality: Quality) -> Neighbor {
    let inp3 = neighbor.netrom.is_some_and(|settings| settings.inp3);
    Neighbor { netrom: Some(NeighborSettings { quality: Some(quality), inp3 }), ..neighbor }
}

async fn add_rose(packetd: &packet::Handle, route: Route, via: Path) -> Result<(), Errno> {
    if configured(packetd, &route.port, route.neighbor).await?.is_none() {
        let neighbor = Neighbor {
            port: route.port.clone(),
            address: route.neighbor,
            via,
            mode: None,
            netrom: None,
            max_calls: None,
            options: NeighborOptions::default(),
        };
        packetd.neighbor_add(neighbor).await.map_err(|why| linux::errno_of(&why))?;
    }
    packetd.route_add(route).await.map_err(|why| linux::errno_of(&why))
}

async fn clear_rose(packetd: &packet::Handle) -> Result<(), Errno> {
    let routes = packetd.routes().await.map_err(|why| linux::errno_of(&why))?;
    for route in routes.rose {
        let removed = packetd.route_remove(RouteRemove::Rose(route)).await;
        done_when_absent(removed, ErrorReason::RouteNotFound)?;
    }
    Ok(())
}

fn done_when_absent(removed: Result<(), Error>, absent: ErrorReason) -> Result<(), Errno> {
    match removed {
        Err(why) if why.reason() == Some(absent) => Ok(()),
        removed => removed.map_err(|why| linux::errno_of(&why)),
    }
}

fn einval_when_absent(removed: Result<(), Error>, absent: ErrorReason) -> Result<(), Errno> {
    match removed {
        Err(why) if why.reason() == Some(absent) => Err(Errno::INVAL),
        removed => removed.map_err(|why| linux::errno_of(&why)),
    }
}

#[cfg(test)]
mod tests;
