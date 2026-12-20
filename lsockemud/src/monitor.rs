// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;

use rax25_wire::Reply;
use rustix::fs::MemfdFlags;
use rustix::io::Errno;
use tokio::sync::mpsc;
use urf::packet::Monitor;
use urf::wire::ax25::SendRaw;
use urf::wire::monitor::{self, Observed, Watch, Watched};

use crate::linux;
use crate::pair::{Cookie, End};
use crate::socket::packet::{Decision, Delivery, Packet, Transmit, watched};
use crate::socket::{Asking, Host, failed};

pub(crate) struct Socket {
    cookie: Cookie,
    state: Packet,
    end: End,
    host: Host,
}

enum Event {
    Asked(Option<Asking>),
    Watched(Option<monitor::Event>),
    Closed(io::Result<()>),
}

impl Socket {
    pub(crate) fn new(cookie: Cookie, state: Packet, end: End, host: Host) -> Self {
        Self { cookie, state, end, host }
    }

    pub(crate) async fn run(mut self, mut asking: mpsc::Receiver<Asking>) {
        let mut watching = self.watch().await;
        loop {
            let event = tokio::select! {
                asking = asking.recv() => Event::Asked(asking),
                seen = next(&mut watching) => Event::Watched(seen),
                closed = self.end.incoming.closed() => Event::Closed(closed),
            };
            match event {
                Event::Asked(Some(asking)) => self.answer(asking).await,
                Event::Asked(None) => return,
                Event::Watched(Some(monitor::Event::Observed(observed))) => self.deliver(&observed),
                Event::Watched(Some(monitor::Event::Dropped(count))) => {
                    tracing::info!(
                        "socket {}: packetd dropped {count} monitored frames",
                        self.cookie
                    );
                }
                Event::Watched(Some(monitor::Event::Heard(_))) => {}
                Event::Watched(None) => {
                    tracing::warn!("socket {}: packetd's monitor ended", self.cookie);
                    watching = None;
                }
                Event::Closed(closed) => {
                    if let Err(why) = closed {
                        tracing::debug!("socket {}: {why}", self.cookie);
                    }
                    return;
                }
            }
        }
    }

    async fn watch(&self) -> Option<Monitor> {
        let ports = watched(&self.host.interfaces);
        if ports.is_empty() {
            return None;
        }
        let packetd = self.host.packetd.borrow().clone()?;
        let watch = Watch {
            watched: Watched::Frames,
            ports,
            directions: Vec::new(),
            ax25: None,
            arngll: None,
        };
        match packetd.monitor(watch).await {
            Ok(monitor) => Some(monitor),
            Err(why) => {
                tracing::warn!("socket {}: watching packetd's monitor: {why}", self.cookie);
                None
            }
        }
    }

    async fn answer(&mut self, asking: Asking) {
        let Asking { call, reply, .. } = asking;
        let replied = match self.state.decide(call, &self.host.interfaces) {
            Decision::Reply(replied) => replied,
            Decision::Transmit(transmit) => self.transmit(transmit).await,
        };
        let _ = reply.send(replied);
    }

    async fn transmit(&self, transmit: Transmit) -> Reply {
        let Transmit { port, frame, written } = transmit;
        let Some(packetd) = self.host.packetd.borrow().clone() else {
            return failed(Errno::NETDOWN);
        };
        match packetd.send_raw(SendRaw { port, frame, mode: None }).await {
            Ok(()) => Reply::Done { result: written, data: Vec::new() },
            Err(why) => failed(linux::ax25::error(&why)),
        }
    }

    fn deliver(&self, observed: &Observed) {
        let Some(Delivery { frame, address }) =
            self.state.delivery(observed, &self.host.interfaces)
        else {
            return;
        };
        let attached = attachment(&address);
        let sent = attached
            .and_then(|attached| self.end.outgoing.try_send(&frame, Some(attached.as_fd())));
        match sent {
            Ok(()) => {}
            Err(why) if why.kind() == io::ErrorKind::WouldBlock => {
                tracing::trace!("socket {}: a frame dropped, the socket being full", self.cookie);
            }
            Err(why) => tracing::debug!("socket {}: a frame dropped: {why}", self.cookie),
        }
    }
}

async fn next(watching: &mut Option<Monitor>) -> Option<monitor::Event> {
    match watching {
        Some(monitor) => monitor.next().await,
        None => std::future::pending().await,
    }
}

fn attachment(address: &[u8]) -> io::Result<OwnedFd> {
    let file = std::fs::File::from(rustix::fs::memfd_create("address", MemfdFlags::CLOEXEC)?);
    file.write_all_at(address, 0)?;
    Ok(file.into())
}
