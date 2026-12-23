// SPDX-License-Identifier: ISC

use std::io::{self, Seek, Write};
use std::os::fd::OwnedFd;
use std::sync::Arc;

use rax25_wire::Family;
use rustix::fs::MemfdFlags;
use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot, watch};
use urf::packet;
use urf::types::netrom::routing::Destination;
use urf::types::port;
use urf::wire::ax25::NeighborLink;
use urf::wire::rose::{Route, SwitchedCall};
use urf::wire::station::NeighborStatus;

use crate::associations;
use crate::interfaces::Interfaces;
use crate::linux::proc::{self, File, NeighborNumbers, NetromRouting, RoseRouting};
use crate::linux::{self, errno_of};
use crate::socket::Table;

const QUEUE: usize = 8;
const PROC_NET_DEV: &str = "/proc/net/dev";

#[derive(Clone)]
pub(crate) struct Files {
    numbering: mpsc::Sender<NumberingRequest>,
    interfaces: Arc<Interfaces>,
    associations: associations::Handle,
    sockets: Table,
    packetd: watch::Receiver<Option<packet::Handle>>,
}

enum NumberingRequest {
    NetromNodes {
        destinations: Vec<Destination>,
        written: oneshot::Sender<String>,
    },
    NetromRouting {
        heard: Vec<NeighborStatus>,
        destinations: Vec<Destination>,
        written: oneshot::Sender<String>,
    },
    RoseNodes {
        routes: Vec<Route>,
        written: oneshot::Sender<String>,
    },
    RoseRouting {
        heard: Vec<NeighborStatus>,
        routes: Vec<Route>,
        written: oneshot::Sender<String>,
    },
    RoseSwitched {
        calls: Vec<SwitchedCall>,
        routes: Vec<Route>,
        written: oneshot::Sender<String>,
    },
    RoseNumbers {
        routes: Vec<Route>,
        numbered: oneshot::Sender<NeighborNumbers>,
    },
}

impl Files {
    pub(crate) fn start(
        interfaces: Arc<Interfaces>,
        associations: associations::Handle,
        sockets: Table,
        packetd: watch::Receiver<Option<packet::Handle>>,
    ) -> Self {
        let (numbering, asked) = mpsc::channel(QUEUE);
        tokio::spawn(number_neighbors(interfaces.clone(), asked));
        Self { numbering, interfaces, associations, sockets, packetd }
    }

    pub(crate) async fn open(&self, path: &[u8]) -> Result<OwnedFd, Errno> {
        let file = File::read(path).ok_or(Errno::NOENT)?;
        let text = match file {
            File::Dev => self.net_dev(),
            File::Ax25(file) => self.ax25(file).await,
            File::Netrom(file) => self.netrom(file).await,
            File::Rose(file) => self.rose(file).await,
            File::Sysctl(file) => Ok(file.text().into_bytes()),
        }?;
        memory_file(file.name(), &text).map_err(|why| linux::errno_of_io(&why))
    }

    async fn ax25(&self, file: proc::Ax25) -> Result<Vec<u8>, Errno> {
        let text = match file {
            proc::Ax25::Sockets => self.ax25_sockets().await,
            proc::Ax25::Routes => self.ax25_routes().await?,
            proc::Ax25::Calls => proc::ax25_calls(&self.associations.table()),
        };
        Ok(text.into_bytes())
    }

    async fn netrom(&self, file: proc::Netrom) -> Result<Vec<u8>, Errno> {
        let text = match file {
            proc::Netrom::Sockets => {
                proc::netrom_sockets(&self.sockets.lines(Family::Netrom, Arc::default()).await)
            }
            proc::Netrom::Nodes => self.netrom_nodes().await?,
            proc::Netrom::Neighbors => self.netrom_neighbors().await?,
        };
        Ok(text.into_bytes())
    }

    async fn rose(&self, file: proc::Rose) -> Result<Vec<u8>, Errno> {
        let text = match file {
            proc::Rose::Sockets => self.rose_sockets().await,
            proc::Rose::Nodes => self.rose_nodes().await?,
            proc::Rose::Neighbors => self.rose_neighbors().await?,
            proc::Rose::Routes => self.rose_switched().await?,
        };
        Ok(text.into_bytes())
    }

    async fn ax25_sockets(&self) -> String {
        let mut text = self.sockets.lines(Family::Ax25, Arc::default()).await.concat();
        if let Ok(links) = self.neighbor_links().await {
            text.push_str(&proc::ax25_neighbor_links(&links, |port| {
                device(&self.interfaces, port)
            }));
        }
        text
    }

    async fn neighbor_links(&self) -> Result<Vec<NeighborLink>, Errno> {
        let objects = self.packetd()?.objects().await.map_err(|why| errno_of(&why))?;
        Ok(objects.neighbor_links)
    }

    async fn ax25_routes(&self) -> Result<String, Errno> {
        let heard = self.packetd()?.neighbors().await.map_err(|why| errno_of(&why))?;
        Ok(proc::ax25_routes(&heard, |port| device(&self.interfaces, port)))
    }

    fn net_dev(&self) -> Result<Vec<u8>, Errno> {
        let mut text = std::fs::read(PROC_NET_DEV).map_err(|why| linux::errno_of_io(&why))?;
        for interface in self.interfaces.iter() {
            text.extend_from_slice(linux::net_dev_line(&interface.name).as_bytes());
        }
        Ok(text)
    }

    async fn netrom_nodes(&self) -> Result<String, Errno> {
        let destinations =
            self.packetd()?.routes().await.map_err(|why| errno_of(&why))?.destinations;
        let (written, text) = oneshot::channel();
        self.ask(NumberingRequest::NetromNodes { destinations, written }, text).await
    }

    async fn netrom_neighbors(&self) -> Result<String, Errno> {
        let packetd = self.packetd()?;
        let heard = packetd.neighbors().await.map_err(|why| errno_of(&why))?;
        let destinations = packetd.routes().await.map_err(|why| errno_of(&why))?.destinations;
        let (written, text) = oneshot::channel();
        self.ask(NumberingRequest::NetromRouting { heard, destinations, written }, text).await
    }

    async fn rose_sockets(&self) -> String {
        let routes = match self.packetd() {
            Ok(packetd) => rose_routes(&packetd).await.unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let (numbered, answer) = oneshot::channel();
        let request = NumberingRequest::RoseNumbers { routes, numbered };
        let numbers = self.ask(request, answer).await.unwrap_or_default();
        let lines = self.sockets.lines(Family::Rose, Arc::new(numbers)).await;
        proc::rose_sockets(&lines)
    }

    async fn rose_nodes(&self) -> Result<String, Errno> {
        let routes = rose_routes(&self.packetd()?).await?;
        let (written, text) = oneshot::channel();
        self.ask(NumberingRequest::RoseNodes { routes, written }, text).await
    }

    async fn rose_neighbors(&self) -> Result<String, Errno> {
        let packetd = self.packetd()?;
        let heard = packetd.neighbors().await.map_err(|why| errno_of(&why))?;
        let routes = rose_routes(&packetd).await?;
        let (written, text) = oneshot::channel();
        self.ask(NumberingRequest::RoseRouting { heard, routes, written }, text).await
    }

    async fn rose_switched(&self) -> Result<String, Errno> {
        let packetd = self.packetd()?;
        let calls = packetd.objects().await.map_err(|why| errno_of(&why))?.switched;
        let routes = rose_routes(&packetd).await?;
        let (written, text) = oneshot::channel();
        self.ask(NumberingRequest::RoseSwitched { calls, routes, written }, text).await
    }

    fn packetd(&self) -> Result<packet::Handle, Errno> {
        self.packetd.borrow().clone().ok_or(Errno::NETDOWN)
    }

    async fn ask<T>(
        &self,
        request: NumberingRequest,
        answer: oneshot::Receiver<T>,
    ) -> Result<T, Errno> {
        self.numbering.send(request).await.map_err(|_| Errno::NETDOWN)?;
        answer.await.map_err(|_| Errno::NETDOWN)
    }
}

async fn rose_routes(packetd: &packet::Handle) -> Result<Vec<Route>, Errno> {
    Ok(packetd.routes().await.map_err(|why| errno_of(&why))?.rose)
}

async fn number_neighbors(
    interfaces: Arc<Interfaces>,
    mut asked: mpsc::Receiver<NumberingRequest>,
) {
    let mut netrom = NetromRouting::default();
    let mut rose = RoseRouting::default();
    let device = |port: &_| device(&interfaces, port);
    while let Some(request) = asked.recv().await {
        match request {
            NumberingRequest::NetromNodes { destinations, written } => {
                let _ = written.send(netrom.nodes(&destinations));
            }
            NumberingRequest::NetromRouting { heard, destinations, written } => {
                let _ = written.send(netrom.neighbors(&heard, &destinations, device));
            }
            NumberingRequest::RoseNodes { routes, written } => {
                let _ = written.send(rose.nodes(&routes));
            }
            NumberingRequest::RoseRouting { heard, routes, written } => {
                let _ = written.send(rose.neighbors(&heard, &routes, device));
            }
            NumberingRequest::RoseSwitched { calls, routes, written } => {
                let _ = written.send(rose.switched(&routes, &calls));
            }
            NumberingRequest::RoseNumbers { routes, numbered } => {
                let _ = numbered.send(rose.numbers(&routes));
            }
        }
    }
}

fn device<'a>(interfaces: &'a Interfaces, port: &port::Name) -> Option<&'a str> {
    interfaces.by_port(port).map(|interface| interface.name.as_str())
}

fn memory_file(name: &str, text: &[u8]) -> io::Result<OwnedFd> {
    let mut file = std::fs::File::from(rustix::fs::memfd_create(name, MemfdFlags::CLOEXEC)?);
    file.write_all(text)?;
    file.rewind()?;
    Ok(file.into())
}
