// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::AsFd;

use bytes::Bytes;
use rax25_wire::Reply;
use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot};
use urf::packet::{self, Circuit, Closed, Dialing, Rung, Step, Writer};
use urf::wire::ax25::Setting;
use urf::wire::calls::Ax25;

use crate::linux;
use crate::linux::ax25::InfoForm;
use crate::names::{Lease, Rings};
use crate::pair::{Cookie, End, Incoming, Received};
use crate::socket::ax25::{Answer, Decision, Hold, Owed, Place, Rang, Reading, Seqpacket, Written};
use crate::socket::{Asking, Host, Table, failed};

const ROOM: usize = 1;

pub(crate) struct Socket {
    cookie: Cookie,
    state: Seqpacket,
    host: Host,
    end: End,
    lease: Option<Lease>,
    link: Link,
    table: Table,
}

pub(crate) struct Accepted {
    pub(crate) state: Seqpacket,
    pub(crate) circuit: Circuit<Ax25>,
    pub(crate) lease: Lease,
}

enum Link {
    Idle,
    Placing(Placing),
    Connected(Carried),
    Listening(Rings),
}

struct Placing {
    dialing: Dialing<Ax25>,
    waiting: Option<oneshot::Sender<Reply>>,
}

struct Carried {
    circuit: Circuit<Ax25>,
    upward: Upward,
    undelivered: Option<Bytes>,
}

struct Upward {
    packets: mpsc::Sender<Bytes>,
    changes: mpsc::UnboundedSender<Setting>,
}

struct Room(Option<mpsc::OwnedPermit<Bytes>>);

struct FromProgram {
    room: Room,
    received: io::Result<Received>,
}

enum Event {
    Asked(Option<Asking>),
    Connected(Circuit<Ax25>),
    Failed(Errno),
    Closed(io::Result<()>),
    Ended(Closed<Ax25>),
    Rang(Rung<Ax25>),
}

impl Socket {
    pub(crate) fn new(
        cookie: Cookie,
        state: Seqpacket,
        end: End,
        host: Host,
        table: Table,
    ) -> Self {
        Self { cookie, state, host, end, lease: None, link: Link::Idle, table }
    }

    pub(crate) fn accepted(
        cookie: Cookie,
        accepted: Accepted,
        end: End,
        host: Host,
        table: Table,
    ) -> Self {
        let Accepted { state, circuit, lease } = accepted;
        let link = Link::Connected(Carried::new(circuit));
        Self { cookie, state, host, end, lease: Some(lease), link, table }
    }

    pub(crate) async fn run(mut self, mut asking: mpsc::Receiver<Asking>) {
        loop {
            let event = tokio::select! {
                asking = asking.recv() => Event::Asked(asking),
                event = self.link.next(&mut self.end, &self.state) => event,
            };
            match event {
                Event::Asked(Some(asking)) => self.answer(asking).await,
                Event::Asked(None) => return,
                Event::Connected(circuit) => self.connected(circuit).await,
                Event::Failed(errno) => self.failed(errno).await,
                Event::Closed(closed) => {
                    if let Err(why) = closed {
                        tracing::debug!("socket {}: {why}", self.cookie);
                    }
                    return self.link.close().await;
                }
                Event::Ended(closed) => {
                    tracing::debug!("socket {}: the circuit ended: {closed}", self.cookie);
                    return;
                }
                Event::Rang(rung) => self.rang(rung).await,
            }
        }
    }

    async fn answer(&mut self, asking: Asking) {
        let Asking { call, uid, reply } = asking;
        let association = self.host.association(uid);
        match self.state.decide(call, association, &self.host.interfaces) {
            Decision::Reply(replied) => {
                let _ = reply.send(replied);
            }
            Decision::Hold(hold) => {
                let _ = reply.send(self.hold(hold).await);
            }
            Decision::Place(place) => {
                self.discard_waiting();
                self.place(place, Some(reply)).await;
            }
            Decision::ReplyAndPlace { reply: replied, place } => {
                self.discard_waiting();
                let _ = reply.send(replied);
                self.place(place, None).await;
            }
            Decision::ReplyAndChange { reply: replied, setting } => {
                let _ = reply.send(replied);
                if let Link::Connected(carried) = &self.link {
                    carried.upward.change(setting);
                }
            }
            Decision::ReplyAndDiscard { reply: replied, count } => {
                self.discard(count).await;
                let _ = reply.send(replied);
            }
            Decision::ReplyAndListen { reply: replied } => {
                self.listen().await;
                let _ = reply.send(replied);
            }
            Decision::Status(form) => {
                let _ = reply.send(self.status(form).await);
            }
        }
    }

    async fn hold(&mut self, hold: Hold) -> Reply {
        match self.host.names.hold((&hold).into()).await {
            Ok(lease) => {
                self.lease = Some(lease);
                self.state.bound(hold)
            }
            Err(errno) => failed(errno),
        }
    }

    async fn place(&mut self, place: Place, waiting: Option<oneshot::Sender<Reply>>) {
        let Place { from, dial } = place;
        match self.host.names.dial(from, dial).await {
            Ok(dialing) => self.link = Link::Placing(Placing { dialing, waiting }),
            Err(why) => {
                let owed = self.state.failed(linux::ax25::error(&why));
                self.pay(owed, waiting).await;
            }
        }
    }

    async fn connected(&mut self, circuit: Circuit<Ax25>) {
        let waiting = self.link.waiting();
        self.link = Link::Connected(Carried::new(circuit));
        let owed = self.state.connected();
        self.pay(owed, waiting).await;
    }

    async fn failed(&mut self, errno: Errno) {
        let waiting = self.link.waiting();
        self.link = Link::Idle;
        let owed = self.state.failed(errno);
        self.pay(owed, waiting).await;
    }

    async fn status(&mut self, form: InfoForm) -> Reply {
        let Link::Connected(carried) = &self.link else { return failed(Errno::NOTCONN) };
        match carried.circuit.status().await {
            Ok(status) => self.state.circuit_info(form, &status),
            Err(why) => failed(linux::ax25::error(&why)),
        }
    }

    async fn listen(&mut self) {
        if let Some(lease) = &self.lease {
            self.link = Link::Listening(self.host.names.listen(lease).await);
        }
    }

    async fn rang(&mut self, rung: Rung<Ax25>) {
        let waiting = match self.end.outgoing.waiting(self.host.charge) {
            Ok(waiting) => waiting,
            Err(why) => {
                tracing::warn!("socket {}: counting the calls waiting: {why}", self.cookie);
                return rung.reject(None).await;
            }
        };
        match self.state.rang(rung.caller(), waiting, &self.host.interfaces) {
            Rang::Refuse => rung.reject(None).await,
            Rang::Answer(answer) => self.accept(rung, *answer).await,
        }
    }

    async fn accept(&mut self, mut rung: Rung<Ax25>, answer: Answer) {
        let Answer { settings, socket, caller } = answer;
        let Some(lease) = &self.lease else { return rung.reject(None).await };
        let lease = match self.host.names.share(lease).await {
            Ok(lease) => lease,
            Err(errno) => {
                tracing::warn!("socket {}: holding its name again: {errno}", self.cookie);
                return rung.reject(None).await;
            }
        };
        let circuit = match rung.answer(settings).await {
            Ok(circuit) => circuit,
            Err(why) => {
                tracing::debug!("socket {}: answering a call: {why}", self.cookie);
                return;
            }
        };
        let accepted = Accepted { state: socket, circuit, lease };
        let program = match self.table.accept(accepted).await {
            Ok(program) => program,
            Err(why) => {
                tracing::warn!("socket {}: making a socket for a call: {why}", self.cookie);
                return;
            }
        };
        if let Err(why) = self.end.outgoing.try_send(&caller, Some(program.as_fd())) {
            tracing::debug!("socket {}: queueing a call to be accepted: {why}", self.cookie);
        }
    }

    async fn pay(&mut self, owed: Owed, waiting: Option<oneshot::Sender<Reply>>) {
        match owed {
            Owed::Reply(reply) => {
                if let Some(waiting) = waiting {
                    let _ = waiting.send(reply);
                }
            }
            Owed::Discard { count } => self.discard(count).await,
            Owed::Nothing => {}
        }
    }

    fn discard_waiting(&mut self) {
        if let Err(why) = self.end.incoming.discard_waiting() {
            tracing::warn!("socket {}: {why}", self.cookie);
        }
    }

    async fn discard(&mut self, count: u32) {
        for _ in 0..count {
            match self.end.incoming.receive().await {
                Ok(Received::Message(_)) => {}
                Ok(Received::Closed) => return,
                Err(why) => {
                    tracing::warn!("socket {}: {why}", self.cookie);
                    return;
                }
            }
        }
    }
}

impl Link {
    async fn next(&mut self, end: &mut End, state: &Seqpacket) -> Event {
        match self {
            Self::Idle => Event::Closed(end.incoming.closed().await),
            Self::Placing(placing) => placing.next(&end.incoming).await,
            Self::Connected(carried) => carried.next(end, state).await,
            Self::Listening(rings) => tokio::select! {
                Some(rung) = rings.recv() => Event::Rang(rung),
                closed = end.incoming.closed() => Event::Closed(closed),
            },
        }
    }

    async fn close(self) {
        match self {
            Self::Connected(carried) => carried.close().await,
            Self::Idle | Self::Placing(_) | Self::Listening(_) => {}
        }
    }

    fn waiting(&mut self) -> Option<oneshot::Sender<Reply>> {
        match self {
            Self::Placing(placing) => placing.waiting.take(),
            Self::Idle | Self::Connected(_) | Self::Listening(_) => None,
        }
    }
}

impl Placing {
    async fn next(&mut self, incoming: &Incoming) -> Event {
        loop {
            tokio::select! {
                Some(step) = self.dialing.next() => match step {
                    Step::Dialing { .. } | Step::Progress(_) => {}
                    Step::Connected(circuit) => return Event::Connected(circuit),
                    Step::Failed(why) => return Event::Failed(linux::ax25::connect_failed(&why)),
                },
                closed = incoming.closed() => return Event::Closed(closed),
            }
        }
    }
}

impl Carried {
    fn new(circuit: Circuit<Ax25>) -> Self {
        let upward = Upward::start(circuit.writer());
        Self { circuit, upward, undelivered: None }
    }

    async fn next(&mut self, end: &mut End, state: &Seqpacket) -> Event {
        let End { incoming, outgoing } = end;
        let reading = state.reading();
        loop {
            let held = self.undelivered.as_deref();
            tokio::select! {
                received = self.circuit.recv(), if held.is_none() => {
                    if let Some(ended) = self.heard(received, state) {
                        return ended;
                    }
                }
                sent = outgoing.send(held.unwrap_or_default(), None), if held.is_some() => {
                    if let Err(why) = sent {
                        return Event::Closed(Err(why));
                    }
                    self.undelivered = None;
                }
                from = from_program(&self.upward, incoming, reading) => match from.received {
                    Ok(Received::Message(message)) => {
                        if let Written::Send(packet) = state.written(message.data) {
                            from.room.send(packet);
                        }
                    }
                    Ok(Received::Closed) => return Event::Closed(Ok(())),
                    Err(why) => return Event::Closed(Err(why)),
                },
            }
        }
    }

    async fn close(self) {
        let Self { mut circuit, upward, .. } = self;
        drop(upward);
        while !matches!(circuit.recv().await, packet::Received::Closed(_)) {}
    }

    fn heard(&mut self, received: packet::Received<Ax25>, state: &Seqpacket) -> Option<Event> {
        match received {
            packet::Received::Packet(data) => self.undelivered = Some(state.received(data)),
            packet::Received::Closed(closed) => return Some(Event::Ended(closed)),
            packet::Received::Reset(why) => tracing::debug!("the circuit was reset: {why:?}"),
            packet::Received::Lost(why) => tracing::debug!("the circuit lost data: {why:?}"),
            packet::Received::Dropped(count) => tracing::debug!("the circuit dropped {count}"),
            packet::Received::Qualified(never) => match never {},
        }
        None
    }
}

async fn from_program(upward: &Upward, incoming: &mut Incoming, reading: Reading) -> FromProgram {
    match reading {
        Reading::Packets => {
            let room = upward.room().await;
            FromProgram { room, received: incoming.receive().await }
        }
        Reading::Nothing => {
            let closed = incoming.closed().await;
            FromProgram { room: Room(None), received: closed.map(|()| Received::Closed) }
        }
    }
}

impl Upward {
    fn start(writer: Writer<Ax25>) -> Self {
        let (packets, waiting) = mpsc::channel(ROOM);
        let (changes, changed) = mpsc::unbounded_channel();
        tokio::spawn(write(writer, waiting, changed));
        Self { packets, changes }
    }

    async fn room(&self) -> Room {
        Room(self.packets.clone().reserve_owned().await.ok())
    }

    fn change(&self, setting: Setting) {
        let _ = self.changes.send(setting);
    }
}

impl Room {
    fn send(self, packet: Bytes) {
        if let Some(room) = self.0 {
            room.send(packet);
        }
    }
}

async fn write(
    writer: Writer<Ax25>,
    mut packets: mpsc::Receiver<Bytes>,
    mut changes: mpsc::UnboundedReceiver<Setting>,
) {
    let longest = writer.largest_packet();
    loop {
        tokio::select! {
            packet = packets.recv() => match packet {
                Some(packet) => {
                    if let Err(why) = writer.write(packet, longest).await {
                        tracing::debug!("writing to a circuit: {why}");
                    }
                }
                None => break,
            },
            Some(setting) = changes.recv() => match writer.set(setting).await {
                Ok(Ok(_)) => {}
                Ok(Err(refused)) => tracing::debug!("packetd refused an option: {refused:?}"),
                Err(why) => tracing::debug!("setting an option on a circuit: {why}"),
            },
        }
    }
    writer.disconnect(None).await;
}
