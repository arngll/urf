// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::fmt::Display;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{Notify, mpsc};
use urf::ax25::wire::{NeighborLinked, Path};
use urf::circuit::{loss_shown, reset_shown};
use urf::packet::calls::{Ax25, Cause, Figures, Netrom, Never, Rose};
use urf::packet::link::Link;
use urf::packet::wire::{Local, Settings};
use urf::packet::{self, Calls, Circuit, Closed, Handle, Received, Writer};
use urf::rose::wire as x25;
use urf::transport::{Called, Protocol};
use urf::{ax25, dial, netrom, port, station};

const EVENTS: usize = 16;
const BETWEEN_COUNTS: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    Connected { port: port::Name, over: Protocol },
    NotConnected { why: String },
    Text { octets: Bytes },
    Notice { text: String },
    Through { port: port::Name },
    Counted { counts: Counts },
    Ended { normal: bool, why: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) sent: u64,
    pub(crate) received: u64,
    pub(crate) resent: u64,
}

#[derive(Debug, Default)]
struct Sent {
    ends: VecDeque<u64>,
    written: u64,
    packets: u64,
    octets: u64,
}

impl Sent {
    fn wrote(&mut self, length: usize) {
        self.written += length as u64;
        self.ends.push_back(self.written);
    }

    fn count(&mut self, figures: &Figures) -> Counts {
        let packets = figures.packets_sent.saturating_sub(figures.unsent.into());
        while self.packets < packets
            && let Some(end) = self.ends.pop_front()
        {
            self.octets = end;
            self.packets += 1;
        }
        Counts {
            sent: self.octets,
            received: figures.bytes_received,
            resent: figures.retransmissions,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Asked {
    pub(crate) server: dial::Address,
    pub(crate) from: station::Id,
    pub(crate) called: Called,
}

pub(crate) async fn client(server: &dial::Address) -> Result<Handle, String> {
    let unreachable = |why: &dyn Display| format!("packetd at {server}: {why}");
    let channel = dial::dial(server).await.map_err(|why| unreachable(&why))?;
    Handle::register_once(channel).await.map_err(|why| unreachable(&why))
}

enum Write {
    Octets(Bytes),
    Disconnect,
}

#[derive(Clone)]
pub(crate) struct Outgoing(mpsc::Sender<Write>);

impl Outgoing {
    pub(crate) async fn send(&self, octets: Bytes) -> bool {
        self.0.send(Write::Octets(octets)).await.is_ok()
    }

    pub(crate) async fn disconnect(&self) {
        let _ = self.0.send(Write::Disconnect).await;
    }
}

pub(crate) struct Call {
    events: mpsc::Receiver<Event>,
    outgoing: Outgoing,
    aborted: Arc<Notify>,
}

impl Call {
    pub(crate) fn place(asked: Asked) -> Self {
        let (events, received) = mpsc::channel(EVENTS);
        let (outgoing, writes) = mpsc::channel(1);
        let aborted = Arc::new(Notify::new());
        let pipe = Pipe { events, writes, aborted: aborted.clone() };
        tokio::spawn(pipe.run(asked));
        Self { events: received, outgoing: Outgoing(outgoing), aborted }
    }

    pub(crate) async fn event(&mut self) -> Option<Event> {
        self.events.recv().await
    }

    pub(crate) fn outgoing(&self) -> Outgoing {
        self.outgoing.clone()
    }

    pub(crate) fn abort(&self) {
        self.aborted.notify_one();
    }
}

trait Carried: Calls<NotConnected: Display, Ended: Display, Reset: Display, Lost: Display> {
    const PROTOCOL: Protocol;
    fn link(established: &Self::Established) -> &Link;
    fn moved(through: Self::Through) -> Link;
    fn is_normal(ended: &Self::Ended) -> bool;
}

impl Carried for Ax25 {
    const PROTOCOL: Protocol = Protocol::Ax25;

    fn link(established: &ax25::wire::Established) -> &Link {
        &established.link
    }

    fn moved(through: Never) -> Link {
        match through {}
    }

    fn is_normal(ended: &ax25::wire::Ended) -> bool {
        use ax25::wire::Ended;
        match ended {
            Ended::Disconnected
            | Ended::DmAllAcknowledged
            | Ended::Shutdown
            | Ended::ShutdownUnacknowledged => true,
            Ended::TimedOut | Ended::Reset | Ended::FrameReject | Ended::Unknown => false,
        }
    }
}

impl Carried for Netrom {
    const PROTOCOL: Protocol = Protocol::Netrom;

    fn link(established: &netrom::wire::Established) -> &Link {
        &established.through.link
    }

    fn moved(through: NeighborLinked) -> Link {
        through.link
    }

    fn is_normal(ended: &netrom::wire::Ended) -> bool {
        use netrom::wire::Ended;
        match ended {
            Ended::Disconnected | Ended::Shutdown | Ended::ShutdownUnacknowledged => true,
            Ended::TimedOut | Ended::Reset | Ended::Unknown => false,
        }
    }
}

impl Carried for Rose {
    const PROTOCOL: Protocol = Protocol::Rose;

    fn link(established: &x25::Established) -> &Link {
        &established.through.link
    }

    fn moved(through: Never) -> Link {
        match through {}
    }

    fn is_normal(ended: &x25::Cleared) -> bool {
        ended.cause.cause == 0
    }
}

fn ax25_call(
    from: station::Id,
    destination: station::Id,
    via: Path,
    port: Option<port::Name>,
) -> (ax25::wire::Name, ax25::wire::Dial) {
    let name = ax25::wire::Name::calls_only(from, port.iter().cloned().collect());
    let dial = ax25::wire::Dial {
        destination,
        ssid: None,
        via,
        port,
        mode: None,
        options: Settings::stream(),
        behalf: None,
    };
    (name, dial)
}

struct Pipe {
    events: mpsc::Sender<Event>,
    writes: mpsc::Receiver<Write>,
    aborted: Arc<Notify>,
}

impl Pipe {
    async fn run(self, Asked { server, from, called }: Asked) {
        let handle = match client(&server).await {
            Ok(handle) => handle,
            Err(why) => return self.say(Event::NotConnected { why }).await,
        };
        match called {
            Called::Ax25 { port, dst, via } => {
                let Ok(via) = Path::new(via) else {
                    let why = "8 digipeaters is the most".to_owned();
                    return self.say(Event::NotConnected { why }).await;
                };
                let (name, dial) = ax25_call(from, dst, via, port);
                self.carry(handle.call::<Ax25>(name, dial)).await;
            }
            Called::Netrom { dst } => {
                self.carry(handle.call_node_or_alias(dst, from, Settings::stream())).await;
            }
            Called::Rose { dst, called } => {
                let dial = x25::Dial {
                    destination: dst,
                    called,
                    via: x25::Digipeaters::DIRECT,
                    user_data: x25::UserData::default(),
                    options: Settings::stream(),
                };
                self.carry(handle.call_rose(from, dial)).await;
            }
        }
    }

    async fn say(&self, event: Event) {
        let _ = self.events.send(event).await;
    }

    async fn carry<P: Carried>(
        self,
        placing: impl Future<Output = Result<Circuit<P>, packet::NotConnected<P>>>,
    ) {
        let placed = tokio::select! {
            placed = placing => placed,
            () = self.events.closed() => return,
            () = self.aborted.notified() => return,
        };
        let circuit = match placed {
            Ok(circuit) => circuit,
            Err(why) => return self.say(Event::NotConnected { why: why.to_string() }).await,
        };
        let port = P::link(circuit.established()).port.clone();
        self.say(Event::Connected { port, over: P::PROTOCOL }).await;
        let Self { events, writes, aborted } = self;
        let (lengths, written) = mpsc::unbounded_channel();
        tokio::spawn(write(circuit.writer(), writes, lengths));
        let counting = tokio::spawn(count(circuit.writer(), written, events.clone()));
        receive(circuit, events, &aborted).await;
        counting.abort();
    }
}

async fn write<P: Calls>(
    writer: Writer<P>,
    mut writes: mpsc::Receiver<Write>,
    lengths: mpsc::UnboundedSender<usize>,
) {
    while let Some(write) = writes.recv().await {
        let Write::Octets(octets) = write else {
            return writer.disconnect(None).await;
        };
        let _ = lengths.send(octets.len());
        if writer.send(octets).await.is_err()
            || (writes.is_empty() && writer.flush().await.is_err())
        {
            return;
        }
    }
}

async fn count<P: Calls>(
    writer: Writer<P>,
    mut written: mpsc::UnboundedReceiver<usize>,
    events: mpsc::Sender<Event>,
) {
    let mut sent = Sent::default();
    let mut ticks = tokio::time::interval(BETWEEN_COUNTS);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let Ok(status) = writer.status().await else { return };
        while let Ok(length) = written.try_recv() {
            sent.wrote(length);
        }
        let counts = sent.count(&status.figures);
        if events.send(Event::Counted { counts }).await.is_err() {
            return;
        }
    }
}

async fn receive<P: Carried>(
    mut circuit: Circuit<P>,
    events: mpsc::Sender<Event>,
    aborted: &Notify,
) {
    let writer = circuit.writer();
    loop {
        let received = tokio::select! {
            received = circuit.recv() => received,
            () = aborted.notified() => {
                writer.abort(None).await;
                continue;
            }
        };
        let Some(event) = event::<P>(received) else { continue };
        let over = matches!(event, Event::Ended { .. });
        if events.send(event).await.is_err() || over {
            return;
        }
    }
}

fn event<P: Carried>(received: Received<P>) -> Option<Event> {
    Some(match received {
        Received::Packet(octets) => Event::Text { octets },
        Received::Reset(why) => Event::Notice { text: reset_shown(why) },
        Received::Lost(why) => Event::Notice { text: loss_shown(why) },
        Received::Through(through) => Event::Through { port: P::moved(through).port },
        Received::Closed(closed) => {
            Event::Ended { normal: ended_normally(&closed), why: closed.to_string() }
        }
        Received::Under(_)
        | Received::Qualified(_)
        | Received::Interrupt(_)
        | Received::Dropped(_) => return None,
    })
}

fn ended_normally<P: Carried>(closed: &Closed<P>) -> bool {
    match closed {
        Closed::Ended(Cause::Protocol(ended)) => P::is_normal(ended),
        Closed::Ended(Cause::Local(why)) => matches!(why, Local::Aborted | Local::Idle),
        Closed::Gone(_) => false,
    }
}

#[cfg(test)]
mod tests;
