// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use rax25_wire::Reply;
use rustix::io::Errno;
use urf::ax25::wire::Path;
use urf::netrom::routing::Quality;
use urf::netrom::wire::NeighborSettings;
use urf::packet::{Control, Error};
use urf::port;
use urf::rose::wire::Route;
use urf::station;
use urf::station::wire::{Neighbor, NeighborOptions, NeighborRemove, RouteAdd, RouteRemove};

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

pub(crate) async fn change(control: Option<&Control>, change: Change) -> Reply {
    let Some(control) = control else { return Reply::failed(Errno::PERM) };
    match change.make(control).await {
        Ok(()) => Reply::done(Vec::new()),
        Err(errno) => Reply::failed(errno),
    }
}

impl Change {
    pub(crate) async fn make(self, control: &Control) -> Result<(), Errno> {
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
                add_ax25(control, given).await
            }
            Self::AddNetrom { port, address, via, quality } => {
                let configured = configured(control, &port, address).await?;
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
                control.neighbor_add(neighbor).await.map_err(|why| linux::errno_of(&why))
            }
            Self::RemoveAx25 { port, address } => {
                let removed = control.neighbor_remove(NeighborRemove { port, address }).await;
                done_when_absent(removed, ErrorReason::NeighborNotFound)
            }
            Self::RemoveNetrom { port, address } => {
                let removed = control.neighbor_remove(NeighborRemove { port, address }).await;
                einval_when_absent(removed, ErrorReason::NeighborNotFound)
            }
            Self::AddRose { route, via } => add_rose(control, route, via).await,
            Self::RemoveRose(route) => {
                let removed = control.route_remove(RouteRemove::Rose(route)).await;
                einval_when_absent(removed, ErrorReason::RouteNotFound)
            }
            Self::ClearRose => clear_rose(control).await,
        }
    }
}

async fn configured(
    control: &Control,
    port: &port::Name,
    address: station::Id,
) -> Result<Option<Neighbor>, Errno> {
    let neighbors = control.neighbors().await.map_err(|why| linux::errno_of(&why))?;
    let found = neighbors.into_iter().find(|status| {
        status.configured && status.neighbor.port == *port && status.neighbor.address == address
    });
    Ok(found.map(|status| status.neighbor))
}

async fn add_ax25(control: &Control, given: Neighbor) -> Result<(), Errno> {
    let neighbor = match configured(control, &given.port, given.address).await? {
        Some(configured) => Neighbor { via: given.via, ..configured },
        None => given,
    };
    control.neighbor_add(neighbor).await.map_err(|why| linux::errno_of(&why))
}

fn with_quality(neighbor: Neighbor, quality: Quality) -> Neighbor {
    let inp3 = neighbor.netrom.and_then(|settings| settings.inp3);
    Neighbor { netrom: Some(NeighborSettings { quality: Some(quality), inp3 }), ..neighbor }
}

async fn add_rose(control: &Control, route: Route, via: Path) -> Result<(), Errno> {
    if configured(control, &route.port, route.neighbor).await?.is_none() {
        let neighbor = Neighbor {
            port: route.port.clone(),
            address: route.neighbor,
            via,
            mode: None,
            netrom: None,
            max_calls: None,
            options: NeighborOptions::default(),
        };
        control.neighbor_add(neighbor).await.map_err(|why| linux::errno_of(&why))?;
    }
    control.route_add(RouteAdd::Rose(route)).await.map_err(|why| linux::errno_of(&why))
}

async fn clear_rose(control: &Control) -> Result<(), Errno> {
    let routes = control.routes().await.map_err(|why| linux::errno_of(&why))?;
    for route in routes.rose {
        let removed = control.route_remove(RouteRemove::Rose(route)).await;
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
