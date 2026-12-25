// SPDX-License-Identifier: ISC

use std::io;

use rax25_wire::Reply;
use rustix::io::Errno;
use tokio::sync::mpsc;
use urf::ax25::wire::SendRaw;
use urf::monitor;
use urf::monitor::wire::Observed;
use urf::packet::Monitor;

use crate::linux;
use crate::pair::{Cookie, End, Offered};
use crate::socket::packet::{Decision, Delivery, Packet, Transmit, watch_request};
use crate::socket::{Asking, Command, Host};

pub(crate) struct Socket {
    cookie: Cookie,
    state: Packet,
    end: End,
    host: Host,
}

enum Event {
    Asked(Option<Command>),
    Watched(Option<monitor::wire::Event>),
    Closed(io::Result<()>),
}

impl Socket {
    pub(crate) fn new(cookie: Cookie, state: Packet, end: End, host: Host) -> Self {
        Self { cookie, state, end, host }
    }

    pub(crate) async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let mut watching = self.watch().await;
        loop {
            let event = tokio::select! {
                command = commands.recv() => Event::Asked(command),
                seen = next(&mut watching) => Event::Watched(seen),
                closed = self.end.incoming.closed() => Event::Closed(closed),
            };
            match event {
                Event::Asked(Some(command)) => self.command(command).await,
                Event::Asked(None) => return,
                Event::Watched(Some(monitor::wire::Event::Observed(observed))) => {
                    self.deliver(&observed)
                }
                Event::Watched(Some(monitor::wire::Event::Dropped(count))) => {
                    tracing::info!(
                        "socket {}: packetd dropped {count} monitored frames",
                        self.cookie
                    );
                }
                Event::Watched(Some(monitor::wire::Event::Heard(_))) => {}
                Event::Watched(None) => {
                    tracing::warn!("socket {}: packetd's monitor ended", self.cookie);
                    watching = None;
                }
                Event::Closed(closed) => {
                    if let Err(why) = closed {
                        tracing::debug!(
                            "socket {}: watching the program's end: {why}",
                            self.cookie
                        );
                    }
                    return;
                }
            }
        }
    }

    async fn watch(&self) -> Option<Monitor> {
        let watch = watch_request(&self.host.interfaces())?;
        let packetd = self.host.packetd.borrow().clone()?;
        match packetd.monitor(watch).await {
            Ok(monitor) => {
                tracing::debug!("socket {}: monitoring packetd", self.cookie);
                Some(monitor)
            }
            Err(why) => {
                tracing::warn!("socket {}: watching packetd's monitor: {why}", self.cookie);
                None
            }
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Call(asking) => self.answer(asking).await,
            Command::EmptyRead { reply, .. } => {
                let _ = reply.send(Reply::done(Vec::new()));
            }
            Command::GiveBack { reply, .. } => {
                let _ = reply.send(Reply::failed(Errno::INVAL));
            }
            Command::Line { .. } | Command::Control { .. } => {}
        }
    }

    async fn answer(&mut self, asking: Asking) {
        let Asking { call, reply, .. } = asking;
        let replied = match self.state.decide(call, &self.host.interfaces()) {
            Decision::Reply(replied) => replied,
            Decision::Transmit(transmit) => self.transmit(transmit).await,
        };
        let _ = reply.send(replied);
    }

    async fn transmit(&self, transmit: Transmit) -> Reply {
        let Transmit { port, frame, written } = transmit;
        let Some(packetd) = self.host.packetd.borrow().clone() else {
            return Reply::failed(Errno::NETDOWN);
        };
        match packetd.send_raw(SendRaw { port, frame, mode: None }).await {
            Ok(()) => Reply::Done { result: written, data: Vec::new() },
            Err(why) => Reply::failed(linux::errno_of(&why)),
        }
    }

    fn deliver(&self, observed: &Observed) {
        let Some(Delivery { frame, address }) =
            self.state.delivery(observed, &self.host.interfaces())
        else {
            return;
        };
        match self.end.outgoing.offer(&frame, &address) {
            Ok(Offered::Taken) => {}
            Ok(Offered::Full) => {
                tracing::trace!(
                    "socket {}: dropped a frame: the program's socket is full",
                    self.cookie
                );
            }
            Err(why) => tracing::debug!("socket {}: dropped a frame: {why}", self.cookie),
        }
    }
}

async fn next(watching: &mut Option<Monitor>) -> Option<monitor::wire::Event> {
    match watching {
        Some(monitor) => monitor.next().await,
        None => std::future::pending().await,
    }
}
