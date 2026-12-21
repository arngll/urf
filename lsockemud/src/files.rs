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
use urf::wire::station::NeighborStatus;

use crate::config::User;
use crate::interfaces::Interfaces;
use crate::linux::proc::{self, File, Neighbors};
use crate::linux::{self, error};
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
    Nodes {
        destinations: Vec<Destination>,
        written: oneshot::Sender<String>,
    },
    Neighbors {
        heard: Vec<NeighborStatus>,
        destinations: Vec<Destination>,
        written: oneshot::Sender<String>,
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
        }?;
        memory(file.name(), &text).map_err(|why| errno(&why))
    }

    async fn ax25(&self, file: proc::Ax25) -> Result<Vec<u8>, Errno> {
        let text = match file {
            proc::Ax25::Sockets => self.sockets.lines(Family::Ax25).await.concat(),
            proc::Ax25::Routes => self.ax25_routes().await?,
            proc::Ax25::Calls => proc::ax25_calls(&self.users),
        };
        Ok(text.into_bytes())
    }

    async fn netrom(&self, file: proc::Netrom) -> Result<Vec<u8>, Errno> {
        let text = match file {
            proc::Netrom::Sockets => {
                proc::netrom_sockets(&self.sockets.lines(Family::Netrom).await)
            }
            proc::Netrom::Nodes => self.netrom_nodes().await?,
            proc::Netrom::Neighbors => self.netrom_neighbors().await?,
        };
        Ok(text.into_bytes())
    }

    async fn rose(&self, file: proc::Rose) -> Result<Vec<u8>, Errno> {
        let text = match file {
            proc::Rose::Sockets => proc::rose_sockets(&self.sockets.lines(Family::Rose).await),
        };
        Ok(text.into_bytes())
    }

    async fn ax25_routes(&self) -> Result<String, Errno> {
        let heard = self.packetd()?.neighbors().await.map_err(|why| error(&why))?;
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
        let destinations = self.packetd()?.routes().await.map_err(|why| error(&why))?.destinations;
        let (written, text) = oneshot::channel();
        self.ask(Tables::Nodes { destinations, written }, text).await
    }

    async fn netrom_neighbors(&self) -> Result<String, Errno> {
        let packetd = self.packetd()?;
        let heard = packetd.neighbors().await.map_err(|why| error(&why))?;
        let destinations = packetd.routes().await.map_err(|why| error(&why))?.destinations;
        let (written, text) = oneshot::channel();
        self.ask(Tables::Neighbors { heard, destinations, written }, text).await
    }

    fn packetd(&self) -> Result<packet::Handle, Errno> {
        self.packetd.borrow().clone().ok_or(Errno::NETDOWN)
    }

    async fn ask(&self, tables: Tables, text: oneshot::Receiver<String>) -> Result<String, Errno> {
        self.tables.send(tables).await.map_err(|_| Errno::NETDOWN)?;
        text.await.map_err(|_| Errno::NETDOWN)
    }
}

async fn write(interfaces: Arc<Interfaces>, mut asked: mpsc::Receiver<Tables>) {
    let mut neighbors = Neighbors::default();
    let device = |port: &_| device(&interfaces, port);
    while let Some(tables) = asked.recv().await {
        match tables {
            Tables::Nodes { destinations, written } => {
                let _ = written.send(neighbors.nodes(&destinations));
            }
            Tables::Neighbors { heard, destinations, written } => {
                let _ = written.send(neighbors.neighbors(&heard, &destinations, device));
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
