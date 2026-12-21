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
use urf::wire::rose::Route;
use urf::wire::station::NeighborStatus;

use crate::config::User;
use crate::interfaces::Interfaces;
use crate::linux::proc::{self, File, NeighborNumbers, NetromNeighbors, RoseNeighbors};
use crate::linux::{self, errno_of};
use crate::socket::Table;

const QUEUE: usize = 8;
const PROC_NET_DEV: &str = "/proc/net/dev";

#[derive(Clone)]
pub(crate) struct Files {
    tables: mpsc::Sender<Tables>,
    interfaces: Arc<Interfaces>,
    users: Arc<[User]>,
    sockets: Table,
    packetd: watch::Receiver<Option<packet::Handle>>,
}

enum Tables {
    NetromNodes {
        destinations: Vec<Destination>,
        written: oneshot::Sender<String>,
    },
    NetromNeighbors {
        heard: Vec<NeighborStatus>,
        destinations: Vec<Destination>,
        written: oneshot::Sender<String>,
    },
    RoseNodes {
        routes: Vec<Route>,
        written: oneshot::Sender<String>,
    },
    RoseNeighbors {
        heard: Vec<NeighborStatus>,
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
        users: Arc<[User]>,
        sockets: Table,
        packetd: watch::Receiver<Option<packet::Handle>>,
    ) -> Self {
        let (tables, asked) = mpsc::channel(QUEUE);
        tokio::spawn(write(interfaces.clone(), asked));
        Self { tables, interfaces, users, sockets, packetd }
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
        memory(file.name(), &text).map_err(|why| errno(&why))
    }

    async fn ax25(&self, file: proc::Ax25) -> Result<Vec<u8>, Errno> {
        let text = match file {
            proc::Ax25::Sockets => self.sockets.lines(Family::Ax25, Arc::default()).await.concat(),
            proc::Ax25::Routes => self.ax25_routes().await?,
            proc::Ax25::Calls => proc::ax25_calls(&self.users),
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
            proc::Rose::Routes => proc::ROSE_ROUTES.to_owned(),
        };
        Ok(text.into_bytes())
    }

    async fn ax25_routes(&self) -> Result<String, Errno> {
        let heard = self.packetd()?.neighbors().await.map_err(|why| errno_of(&why))?;
        Ok(proc::ax25_routes(&heard, |port| device(&self.interfaces, port)))
    }

    fn net_dev(&self) -> Result<Vec<u8>, Errno> {
        let mut text = std::fs::read(PROC_NET_DEV).map_err(|why| errno(&why))?;
        for interface in self.interfaces.iter() {
            text.extend_from_slice(linux::net_dev_line(&interface.name).as_bytes());
        }
        Ok(text)
    }

    async fn netrom_nodes(&self) -> Result<String, Errno> {
        let destinations =
            self.packetd()?.routes().await.map_err(|why| errno_of(&why))?.destinations;
        let (written, text) = oneshot::channel();
        self.ask(Tables::NetromNodes { destinations, written }, text).await
    }

    async fn netrom_neighbors(&self) -> Result<String, Errno> {
        let packetd = self.packetd()?;
        let heard = packetd.neighbors().await.map_err(|why| errno_of(&why))?;
        let destinations = packetd.routes().await.map_err(|why| errno_of(&why))?.destinations;
        let (written, text) = oneshot::channel();
        self.ask(Tables::NetromNeighbors { heard, destinations, written }, text).await
    }

    async fn rose_sockets(&self) -> String {
        let routes = match self.packetd() {
            Ok(packetd) => packetd.routes().await.map(|routes| routes.rose).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let (numbered, answer) = oneshot::channel();
        let tables = Tables::RoseNumbers { routes, numbered };
        let numbers = self.ask(tables, answer).await.unwrap_or_default();
        let lines = self.sockets.lines(Family::Rose, Arc::new(numbers)).await;
        proc::rose_sockets(&lines)
    }

    async fn rose_nodes(&self) -> Result<String, Errno> {
        let routes = self.packetd()?.routes().await.map_err(|why| errno_of(&why))?.rose;
        let (written, text) = oneshot::channel();
        self.ask(Tables::RoseNodes { routes, written }, text).await
    }

    async fn rose_neighbors(&self) -> Result<String, Errno> {
        let packetd = self.packetd()?;
        let heard = packetd.neighbors().await.map_err(|why| errno_of(&why))?;
        let routes = packetd.routes().await.map_err(|why| errno_of(&why))?.rose;
        let (written, text) = oneshot::channel();
        self.ask(Tables::RoseNeighbors { heard, routes, written }, text).await
    }

    fn packetd(&self) -> Result<packet::Handle, Errno> {
        self.packetd.borrow().clone().ok_or(Errno::NETDOWN)
    }

    async fn ask<T>(&self, tables: Tables, answer: oneshot::Receiver<T>) -> Result<T, Errno> {
        self.tables.send(tables).await.map_err(|_| Errno::NETDOWN)?;
        answer.await.map_err(|_| Errno::NETDOWN)
    }
}

async fn write(interfaces: Arc<Interfaces>, mut asked: mpsc::Receiver<Tables>) {
    let mut netrom = NetromNeighbors::default();
    let mut rose = RoseNeighbors::default();
    let device = |port: &_| device(&interfaces, port);
    while let Some(tables) = asked.recv().await {
        match tables {
            Tables::NetromNodes { destinations, written } => {
                let _ = written.send(netrom.nodes(&destinations));
            }
            Tables::NetromNeighbors { heard, destinations, written } => {
                let _ = written.send(netrom.neighbors(&heard, &destinations, device));
            }
            Tables::RoseNodes { routes, written } => {
                let _ = written.send(rose.nodes(&routes));
            }
            Tables::RoseNeighbors { heard, routes, written } => {
                let _ = written.send(rose.neighbors(&heard, &routes, device));
            }
            Tables::RoseNumbers { routes, numbered } => {
                let _ = numbered.send(rose.numbers(&routes));
            }
        }
    }
}

fn device<'a>(interfaces: &'a Interfaces, port: &port::Name) -> Option<&'a str> {
    interfaces.by_port(port).map(|interface| interface.name.as_str())
}

fn memory(name: &str, text: &[u8]) -> io::Result<OwnedFd> {
    let mut file = std::fs::File::from(rustix::fs::memfd_create(name, MemfdFlags::CLOEXEC)?);
    file.write_all(text)?;
    file.rewind()?;
    Ok(file.into())
}

fn errno(why: &io::Error) -> Errno {
    Errno::from_io_error(why).unwrap_or(Errno::IO)
}
