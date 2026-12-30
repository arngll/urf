// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use tokio::sync::mpsc;

use super::{Dial, Networks, Protocol, Scripted, SendUi, SentUi};
use crate::ax25::wire::{NeighborLink, Path};
use crate::circuit::{self, Circuit};
use crate::netrom::routing;
use crate::port;
use crate::session;
use crate::station;
use crate::station::wire::{Neighbor, NeighborOptions, NeighborStatus, Routes};
use crate::transport::{self, Endpoint};

/// A stand-in for packetd whose answers a test chooses: the ports it
/// lists, the routes it knows, and where it connects a call.
#[derive(Default)]
pub struct Double {
    pub ports: Vec<(u16, &'static str)>,
    pub networks: Option<Networks>,
    pub answering: Option<mpsc::Sender<(Endpoint, Circuit)>>,
    pub ui: Option<mpsc::UnboundedSender<SentUi>>,
    pub status: Option<transport::Status>,
}

impl Double {
    /// A double with three ports and nothing else.
    pub fn offering() -> Self {
        Self { ports: vec![(1, "vhf0"), (2, "vhf1"), (3, "udp0")], ..Self::default() }
    }

    /// A double that answers every call by sending its far end to `calls`.
    pub fn answering(calls: mpsc::Sender<(Endpoint, Circuit)>) -> Self {
        Self { ports: vec![(1, "vhf0"), (7, "hf0")], answering: Some(calls), ..Self::default() }
    }

    /// A double with the given route table and the ports of
    /// [`offering`](Self::offering).
    pub fn routing(tables: routing::Tables) -> Self {
        Self { networks: Some(tables.into()), ..Self::offering() }
    }
}

impl Double {
    pub fn protocol(self) -> Protocol {
        let dial = self.answering.map(|calls| -> Dial {
            Box::new(move |endpoint| {
                let calls = calls.clone();
                Box::pin(async move {
                    let (near, far) = circuit::pair(16);
                    let (protocol, port) = (endpoint.called.protocol(), endpoint.called.port());
                    calls.send((endpoint, far)).await.expect("the test holds the far end");
                    Ok(session::Established {
                        id: transport::CircuitId(9),
                        protocol,
                        port,
                        circuit: near,
                    })
                })
            })
        });
        let ui = self.ui.map(|sent| -> SendUi {
            Box::new(move |ui| {
                let _ = sent.send(ui);
                Ok(())
            })
        });
        Protocol::double(Scripted {
            ports: ports_named(&self.ports),
            paclens: BTreeMap::new(),
            dial,
            ui,
            networks: self.networks,
            status: self.status,
            quiesce: None,
        })
    }
}

impl From<routing::Tables> for Networks {
    fn from(tables: routing::Tables) -> Self {
        let neighbors = tables.neighbors.into_iter().map(|neighbor| NeighborStatus {
            configured: neighbor.locked,
            quality: Some(neighbor.quality.get()),
            ..neighbor_status(neighbor.port, neighbor.station)
        });
        Self {
            routes: Routes { destinations: tables.destinations, ..Routes::default() },
            neighbors: neighbors.collect(),
            neighbor_links: Vec::new(),
        }
    }
}

pub fn neighbor_status(port: port::Name, address: station::Id) -> NeighborStatus {
    NeighborStatus {
        neighbor: Neighbor {
            port,
            address,
            via: Path::DIRECT,
            mode: None,
            netrom: None,
            max_calls: None,
            options: NeighborOptions::default(),
        },
        configured: false,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality: None,
        rose: None,
        opening: None,
    }
}

pub fn neighbor_link(port: port::Name, local: station::Id, neighbor: station::Id) -> NeighborLink {
    NeighborLink {
        neighbor,
        port,
        local,
        via: Path::DIRECT,
        effective: None,
        round_trip: None,
        sequence: urf_protocol::seq::SequenceNumbers::default(),
        call: None,
    }
}

fn ports_named(ports: &[(u16, &str)]) -> BTreeMap<port::Num, transport::Port> {
    ports
        .iter()
        .map(|&(num, name)| {
            let num = port::Num::new(num).expect("a port number");
            (num, transport::Port { num, name: name.parse::<port::Name>().unwrap() })
        })
        .collect()
}
