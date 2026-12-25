// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Duration;

use packet_api::v1::ErrorReason;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::calls::Carries;
use super::descriptors::Descriptors;
use super::{LONGEST_RETRY, NotConnected, circuit, retrying};
use crate::config::Config;
use crate::config::services::Ports;
use crate::netrom::Alias;
use crate::netrom::routing::Quality;
use crate::packet::identity::Identity;
use crate::packet::{Arrival, Error, Gone, Handle, Rung};
use crate::rose::Address;
use crate::session::{Destinations, Established, Info, Ringing, Router};
use crate::station;
use crate::transport::{self, CircuitId};
use crate::types::port;
use crate::wire::Settings;
use crate::wire::calls::{Ax25, Bind, Netrom, Protocol, Rose};
use crate::{ax25, netrom, rose};

type Offered = BTreeMap<port::Num, transport::Port>;

#[derive(Debug, Clone)]
pub struct Listeners {
    node: station::Id,
    ax25: BTreeMap<station::Id, Ports>,
    netrom: BTreeMap<station::Id, Vec<(Alias, Quality)>>,
    not_at: BTreeSet<Address>,
}

impl Listeners {
    pub fn new<T: Clone>(config: &Config, destinations: &Destinations<T>) -> Self {
        let node = config.station.id;
        let netrom_id = config.netrom.as_ref().map_or(node, |netrom| netrom.id);
        let mut ax25: BTreeMap<station::Id, Ports> =
            destinations.ids().map(|(id, ports)| (*id, ports.clone())).collect();
        ax25.entry(node).or_default();
        let mut netrom: BTreeMap<station::Id, Vec<_>> = BTreeMap::new();
        netrom.entry(netrom_id).or_default();
        for (reaching, alias, quality) in destinations.advertised() {
            netrom.entry(*reaching).or_default().push((*alias, quality));
        }
        Self { node, ax25, netrom, not_at: config.held().rose }
    }

    pub(super) fn give_their_addresses_to(&self, node: &mut netrom::wire::Node) {
        let further = self.netrom.keys().filter(|&&address| address != node.id);
        node.addresses.extend(further);
    }

    pub(super) fn ax25(&self, offered: &Offered) -> Vec<ax25::wire::Name> {
        self.ax25
            .iter()
            .filter_map(|(id, ports)| {
                let ports = answering_ports(id, ports, offered)?;
                Some(ax25::wire::Name::new((*id).into(), ports))
            })
            .collect()
    }

    pub(super) fn netrom(&self) -> Vec<netrom::wire::Name> {
        let advertisement = |&(alias, quality)| netrom::wire::Advertisement { alias, quality };
        self.netrom
            .iter()
            .map(|(id, aliases)| netrom::wire::Name::Station {
                id: *id,
                advertise: aliases.iter().map(advertisement).collect(),
            })
            .collect()
    }

    pub(super) fn rose(&self, node: &rose::wire::Node) -> Vec<rose::wire::Name> {
        let on_every_port =
            self.ax25.iter().filter(|(_, ports)| matches!(ports, Ports::Every)).map(|(id, _)| *id);
        let stations: BTreeSet<station::Id> = on_every_port.chain([self.node, node.ax25]).collect();
        std::iter::once(&node.address)
            .chain(&node.coverage)
            .filter(|address| !self.not_at.contains(address))
            .flat_map(|&address| {
                stations.iter().map(move |&ax25| rose::wire::Station { address, ax25 })
            })
            .map(rose::wire::Name::new)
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

#[derive(Clone)]
pub(super) struct At {
    pub(super) handle: Handle,
    pub(super) router: Arc<dyn Router>,
    pub(super) descriptors: Option<Arc<Descriptors>>,
}

pub(super) type Opening = mpsc::Sender<Infallible>;

pub(super) struct Opened(mpsc::Receiver<Infallible>);

pub(super) fn opening() -> (Opening, Opened) {
    let (opening, opened) = mpsc::channel(1);
    (opening, Opened(opened))
}

impl Opened {
    pub(super) async fn every_listener(mut self) {
        let None = self.0.recv().await;
    }
}

pub(super) async fn answer(
    at: At,
    listeners: Listeners,
    identity: Option<&Identity>,
    offered: Offered,
    opening: Opening,
) {
    let mut endpoints = JoinSet::new();
    answer_at::<Ax25>(&mut endpoints, &at, listeners.ax25(&offered), Some(&opening));
    if identity.is_none_or(|identity| identity.station.netrom.is_some()) {
        answer_at::<Netrom>(&mut endpoints, &at, listeners.netrom(), Some(&opening));
    }
    if let Some(identity) = identity {
        let names = identity.station.rose.as_ref().map(|node| listeners.rose(node));
        answer_at::<Rose>(&mut endpoints, &at, names.unwrap_or_default(), Some(&opening));
        drop(opening);
    } else {
        endpoints.spawn(follow_rose(at, listeners, LONGEST_RETRY, opening));
    }
    endpoints.join_all().await;
}

fn answer_at<P: Carries>(
    endpoints: &mut JoinSet<()>,
    at: &At,
    names: Vec<<P as Protocol>::Name>,
    opening: Option<&Opening>,
) {
    for name in names {
        let bind = Bind { name, backlog: None, answer_time: None };
        endpoints.spawn(listen::<P>(at.clone(), bind, opening.cloned()));
    }
}

pub(super) async fn follow_rose(at: At, listeners: Listeners, every: Duration, opening: Opening) {
    let mut opening = Some(opening);
    let mut answering = Vec::new();
    let mut endpoints = JoinSet::new();
    loop {
        match at.handle.configuration().await {
            Ok(there) => {
                let node = there.identity.rose;
                let names = node.map(|node| listeners.rose(&node)).unwrap_or_default();
                if names != answering {
                    endpoints.shutdown().await;
                    answer_at::<Rose>(&mut endpoints, &at, names.clone(), opening.as_ref());
                    answering = names;
                }
            }
            Err(why) => log::debug!("packetd's identity: {why}"),
        }
        opening = None;
        tokio::time::sleep(every).await;
    }
}

async fn listen<P: Carries>(at: At, bind: Bind<P>, mut opening: Option<Opening>) {
    let mut backoff = retrying();
    let mut endpoint = loop {
        match at.handle.bind::<P>(bind.clone()).await {
            Ok(endpoint) => break endpoint,
            Err(why) => {
                log::warn!("packetd will not bind {:?}: {why}", bind.name);
                if why.reason() == Some(ErrorReason::ProtocolNotOffered) {
                    return;
                }
                opening = None;
                tokio::time::sleep(backoff.wait()).await;
            }
        }
    };
    drop(opening);
    while let Some(arrival) = endpoint.next().await {
        if let Arrival::Ring(rung) = arrival {
            let call = Call { info: calling(&rung), rung, descriptors: at.descriptors.clone() };
            log::info!("{} called {}", call.info.remote, call.info.local);
            let router = at.router.clone();
            tokio::spawn(async move { router.route(Box::new(call)).await });
        }
    }
}

pub(super) fn calling<P: Carries>(rung: &Rung<P>) -> Info {
    P::calling(rung.caller())
}

pub(super) struct Answered {
    pub(super) id: CircuitId,
    pub(super) adapted: circuit::Adapted,
}

pub(super) async fn answered<P: Carries>(rung: &mut Rung<P>) -> Result<Answered, NotConnected> {
    match rung.answer(Settings::default()).await {
        Ok(answered) => {
            let id = CircuitId(answered.number());
            Ok(Answered { id, adapted: circuit::adapt(answered) })
        }
        Err(why) => {
            let why = super::calls::not_connected(why);
            log::info!("a call ended before it came up: {why}");
            Err(why)
        }
    }
}

struct Call<P: Carries> {
    rung: Rung<P>,
    info: Info,
    descriptors: Option<Arc<Descriptors>>,
}

#[async_trait::async_trait]
impl<P: Carries> Ringing for Call<P> {
    fn info(&self) -> &Info {
        &self.info
    }

    async fn answer(mut self: Box<Self>) -> Result<Established, NotConnected> {
        let Answered { id, adapted } = answered(&mut self.rung).await?;
        let circuit = adapted.circuit;
        Ok(Established { id, protocol: self.info.protocol, port: self.info.port, circuit })
    }

    async fn hand(mut self: Box<Self>) -> Result<OwnedFd, Error> {
        let Some(descriptors) = &self.descriptors else {
            return Err(Gone::OutOfReach("no descriptor socket is configured".to_owned()).into());
        };
        descriptors.hand(&mut self.rung).await
    }
}
