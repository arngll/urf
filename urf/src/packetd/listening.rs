// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use packet_api::v1::ErrorReason;
use tokio::task::JoinSet;

use super::calls::Carries;
use super::{LONGEST_RETRY, circuit, retrying};
use crate::config::services::Ports;
use crate::packet::identity::Identity;
use crate::packet::{Arrival, Handle, Rung};
use crate::session::{Destinations, Router};
use crate::transport::{self, CircuitId};
use crate::types::netrom::{Alias, routing::Quality};
use crate::types::{port, station};
use crate::wire::calls::{Ax25, Bind, Netrom, Protocol, Rose};
use crate::wire::{Settings, ax25, netrom, rose};

type Offered = BTreeMap<port::Num, transport::Port>;

#[derive(Debug, Clone)]
pub struct Listeners {
    node: station::Id,
    ax25: BTreeMap<station::Id, Ports>,
    netrom: BTreeMap<station::Id, Vec<(Alias, Quality)>>,
}

impl Listeners {
    pub fn new<T: Clone>(
        node: &station::Id,
        netrom_id: Option<&station::Id>,
        destinations: &Destinations<T>,
    ) -> Self {
        let mut ax25: BTreeMap<station::Id, Ports> =
            destinations.ids().map(|(id, ports)| (*id, ports.clone())).collect();
        ax25.entry(*node).or_default();
        let mut netrom: BTreeMap<station::Id, Vec<_>> = BTreeMap::new();
        netrom.entry(*netrom_id.unwrap_or(node)).or_default();
        for (reaching, alias, quality) in destinations.advertised() {
            netrom.entry(*reaching).or_default().push((*alias, quality));
        }
        Self { node: *node, ax25, netrom }
    }

    pub(super) fn ax25(&self, offered: &Offered) -> Vec<ax25::Name> {
        self.ax25
            .iter()
            .filter_map(|(id, ports)| {
                let ports = answering_ports(id, ports, offered)?;
                Some(ax25::Name::new((*id).into(), ports))
            })
            .collect()
    }

    pub(super) fn netrom(&self) -> Vec<netrom::Name> {
        let advertisement = |&(alias, quality)| netrom::Advertisement { alias, quality };
        self.netrom
            .iter()
            .map(|(id, aliases)| netrom::Name::Station {
                id: *id,
                advertise: aliases.iter().map(advertisement).collect(),
            })
            .collect()
    }

    pub(super) fn rose(&self, node: &rose::Node) -> Vec<rose::Name> {
        let stations = BTreeSet::from([self.node, node.ax25]);
        std::iter::once(&node.address)
            .chain(&node.coverage)
            .flat_map(|&address| stations.iter().map(move |&ax25| rose::Station { address, ax25 }))
            .map(rose::Name::new)
            .collect()
    }
}

fn answering_ports(id: &station::Id, ports: &Ports, offered: &Offered) -> Option<Vec<port::Name>> {
    let Ports::Only(only) = ports else {
        return Some(Vec::new());
    };
    let named: Vec<port::Name> = only
        .iter()
        .filter(|name| {
            let known = transport::numbered(offered, name).is_some();
            if !known {
                log::warn!("address ax25 {id}: packetd offers no port named {name:?}");
            }
            known
        })
        .cloned()
        .collect();
    if named.is_empty() {
        log::warn!("address ax25 {id}: no port to answer on");
        return None;
    }
    Some(named)
}

type Station = Arc<dyn Router>;

pub(super) async fn answer(
    handle: &Handle,
    listeners: Listeners,
    identity: Option<&Identity>,
    offered: Offered,
    station: Station,
) {
    let mut endpoints = JoinSet::new();
    answer_at::<Ax25>(&mut endpoints, handle, listeners.ax25(&offered), &station);
    answer_at::<Netrom>(&mut endpoints, handle, listeners.netrom(), &station);
    if let Some(identity) = identity {
        let names = identity.station.rose.as_ref().map(|node| listeners.rose(node));
        answer_at::<Rose>(&mut endpoints, handle, names.unwrap_or_default(), &station);
    } else {
        endpoints.spawn(follow_rose(handle.clone(), listeners, station, LONGEST_RETRY));
    }
    endpoints.join_all().await;
}

fn answer_at<P: Carries>(
    endpoints: &mut JoinSet<()>,
    handle: &Handle,
    names: Vec<<P as Protocol>::Name>,
    station: &Station,
) {
    for name in names {
        let bind = Bind { name, backlog: None, answer_time: None };
        endpoints.spawn(listen::<P>(handle.clone(), bind, station.clone()));
    }
}

pub(super) async fn follow_rose(
    handle: Handle,
    listeners: Listeners,
    station: Station,
    every: Duration,
) {
    let mut answering: Option<(rose::Node, JoinSet<()>)> = None;
    loop {
        match handle.configuration().await {
            Ok(there) => {
                let node = there.identity.rose;
                if answering.as_ref().map(|(node, _)| node) != node.as_ref() {
                    answering = node.map(|node| {
                        let mut endpoints = JoinSet::new();
                        let names = listeners.rose(&node);
                        answer_at::<Rose>(&mut endpoints, &handle, names, &station);
                        (node, endpoints)
                    });
                }
            }
            Err(why) => log::debug!("packetd's identity: {why}"),
        }
        tokio::time::sleep(every).await;
    }
}

async fn listen<P: Carries>(handle: Handle, bind: Bind<P>, station: Station) {
    let mut backoff = retrying();
    let mut endpoint = loop {
        match handle.bind::<P>(bind.clone()).await {
            Ok(endpoint) => break endpoint,
            Err(why) => {
                log::warn!("packetd will not bind {:?}: {why}", bind.name);
                if why.reason() == Some(ErrorReason::ProtocolNotOffered) {
                    return;
                }
                tokio::time::sleep(backoff.wait()).await;
            }
        }
    };
    while let Some(arrival) = endpoint.next().await {
        if let Arrival::Ring(rung) = arrival {
            tokio::spawn(take(rung, station.clone()));
        }
    }
}

async fn take<P: Carries>(mut rung: Rung<P>, station: Station) {
    match rung.answer(Settings::default()).await {
        Ok(answered) => {
            let info = P::info(answered.established(), CircuitId(answered.number()));
            log::info!("{} called {}", info.remote, info.local);
            station.route(info, circuit::adapt(answered)).await;
        }
        Err(why) => {
            log::info!("a call ended before it came up: {}", super::calls::not_connected(why));
        }
    }
}
