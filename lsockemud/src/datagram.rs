// SPDX-License-Identifier: ISC

use std::io;

use bytes::Bytes;
use rax25_wire::Reply;
use rustix::io::Errno;
use tokio::sync::mpsc;
use urf::wire::ax25::Received;
use urf::wire::calls::Ax25;

use crate::config::Workaround;
use crate::linux;
use crate::names::{self, Lease, Packets};
use crate::pair::{self, Cookie, End, Inode, Offered};
use crate::routes;
use crate::socket::ax25::datagram::{
    Datagram, Decision, Delivery, Filter, FirstOctet, Unconnected,
};
use crate::socket::ax25::{Hold, Role};
use crate::socket::{self, Asking, Command, Host, Privilege, Table};

pub(crate) struct Socket {
    cookie: Cookie,
    inode: Inode,
    state: Datagram,
    names: names::Handle<Ax25>,
    host: Host,
    end: End,
    held: Option<Held>,
    table: Table,
}

struct Held {
    lease: Lease<Ax25>,
    packets: Packets<Ax25>,
    filter: Filter,
}

enum Event {
    Asked(Option<Command>),
    Arrived(Received),
    Written(io::Result<pair::Received>),
}

impl Socket {
    pub(crate) fn new(
        cookie: Cookie,
        inode: Inode,
        state: Datagram,
        end: End,
        host: Host,
        table: Table,
    ) -> Self {
        let names = host.ax25.clone();
        Self { cookie, inode, state, names, host, end, held: None, table }
    }

    pub(crate) async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        loop {
            let event = tokio::select! {
                command = commands.recv() => Event::Asked(command),
                packet = arrival(&mut self.held) => Event::Arrived(packet),
                written = self.end.incoming.receive() => Event::Written(written),
            };
            match event {
                Event::Asked(Some(Command::Call(asking))) => self.answer(asking).await,
                Event::Asked(Some(Command::Line { reply, .. })) => {
                    let _ = reply.send(self.state.line(self.cookie, self.inode));
                }
                Event::Asked(Some(Command::EmptyRead { reply, .. })) => {
                    let _ = reply.send(Reply::done(Vec::new()));
                }
                Event::Asked(Some(Command::GiveBack { reply, .. })) => {
                    let _ = reply.send(Reply::failed(Errno::INVAL));
                }
                Event::Asked(Some(Command::Control { .. })) => {}
                Event::Arrived(packet) => self.deliver(&packet),
                Event::Written(Ok(pair::Received::Message(message))) => {
                    self.forward(message.data).await;
                }
                Event::Asked(None) | Event::Written(Ok(pair::Received::Closed)) => return,
                Event::Written(Err(why)) => {
                    tracing::debug!("socket {}: reading the program's end: {why}", self.cookie);
                    return;
                }
            }
        }
    }

    async fn answer(&mut self, asking: Asking) {
        let privilege = Privilege::new(asking.uid);
        let association = self.host.associations.of(asking.uid, privilege);
        let decided =
            self.state.decide(asking.call, association, privilege, &self.host.interfaces());
        let replied = match decided {
            Decision::Reply(replied) => replied,
            Decision::Hold(hold) => self.hold(hold).await,
            Decision::Send { datagram, written } => match self.send(datagram).await {
                Ok(()) => Reply::Done { result: written, data: Vec::new() },
                Err(errno) => Reply::failed(errno),
            },
            Decision::Uid(id) => socket::uid(self.host.associations.uid(id)),
            Decision::Route(change) => routes::change(&self.host.packetd, change).await,
            Decision::Associations(change) => {
                socket::changed(self.host.associations.change(change))
            }
            Decision::Control(control) => return self.table.control(control, asking.reply),
        };
        self.update_filter().await;
        let _ = asking.reply.send(replied);
    }

    async fn hold(&mut self, hold: Hold) -> Reply {
        let lease = match self.names.hold(hold.name(Role::Station)).await {
            Ok(lease) => lease,
            Err(errno) => return Reply::failed(errno),
        };
        let bound = self.state.bound(hold);
        let filter = self.state.filter();
        let packets = self.names.receive(&lease, filter).await;
        self.held = Some(Held { lease, packets, filter });
        bound
    }

    async fn update_filter(&mut self) {
        let Some(held) = &mut self.held else { return };
        let filter = self.state.filter();
        if filter != held.filter {
            self.names.set_filter(&held.lease, filter).await;
            held.filter = filter;
        }
    }

    async fn send(&self, datagram: Unconnected) -> Result<(), Errno> {
        let Some(packetd) = self.host.packetd.borrow().clone() else {
            return Err(Errno::NETDOWN);
        };
        let sent = match datagram {
            Unconnected::Packet(packet) => packetd.send(packet).await,
            Unconnected::Raw(frame) => packetd.send_raw(frame).await,
        };
        sent.map_err(|why| linux::errno_of(&why))
    }

    async fn forward(&self, data: Bytes) {
        let sent = match self.state.written(data, &self.host.interfaces()) {
            Ok(datagram) => self.send(datagram).await,
            Err(errno) => Err(errno),
        };
        if let Err(errno) = sent {
            tracing::debug!(
                "socket {}: dropped a datagram the program wrote: {errno}",
                self.cookie
            );
        }
    }

    fn deliver(&self, packet: &Received) {
        let first_octet =
            if self.host.neighbor_has(packet.source, Workaround::DropFirstDatagramOctet) {
                FirstOctet::Dropped
            } else {
                FirstOctet::Kept
            };
        let Some(Delivery { datagram, address }) =
            self.state.delivery(packet, &self.host.interfaces(), first_octet)
        else {
            return;
        };
        match self.end.outgoing.offer(&datagram, &address) {
            Ok(Offered::Taken) => {}
            Ok(Offered::Full) => {
                tracing::trace!(
                    "socket {}: dropped a datagram: the program's socket is full",
                    self.cookie
                );
            }
            Err(why) => tracing::debug!("socket {}: dropped a datagram: {why}", self.cookie),
        }
    }
}

async fn arrival(held: &mut Option<Held>) -> Received {
    if let Some(held) = held
        && let Some(packet) = held.packets.recv().await
    {
        return packet;
    }
    std::future::pending().await
}
