// SPDX-License-Identifier: ISC

//! Chat system async task.
//!
//! Design: [chat-link-tasks](/docs/ubbnode/design/chat-link-tasks.md)
//!
//! The chat engine runs as an independent async task with a mailbox
//! (`Command`) for incoming commands.  Each configured link gets its
//! own **link task** (`LinkTask::run`) that owns the full lifecycle:
//! connect, bridge, disconnect, backoff, retry.
//!
//! # Architecture
//!
//! ```text
//!                 ┌──────────────────────┐
//!   cmd_tx ──────▸│    run_chat_task()    │
//!                 │                      │
//!                 │  Engine (owned)       │
//!                 │                      │
//!                 │  select! {           │
//!                 │    cmd_rx.recv()      │
//!                 │    timer.tick()       │
//!                 │  }                   │
//!                 └──────────────────────┘
//!                         │
//!            ┌────────────┼────────────┐
//!            ▼            ▼            ▼
//!     link_task(0)  link_task(1)  link_task(N)
//!     connect/bridge/backoff per link
//! ```

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use tokio::time::Instant;

use bytes::Bytes;
use rand::RngExt;
use tokio::sync::{mpsc, oneshot};

use super::engine::{Config, Engine};
use super::types::{Life, LinkId, User};
use crate::backlog::{self, Limits, Overrun};
use crate::bus::{Bus, Component, Heard, Published};
use urf::chat::message::Topic as Room;
use urf::chat::protocol::{Ending, LinkMessage, Outbound};
use urf::retry::Backoff;
use urf::station::bus::{Conference, Down, Event, Member, Node as Where, Topic};
use urf::types::station;
use urf::types::time::Clock;

use urf::circuit::Circuit;
use urf::circuit::Received;
use urf::circuit::lines;
use urf::packet::ProtocolError;

const HISTORY: usize = 1440;

const LINK: Limits = Limits { limit: 64, cap: 1024, period: std::time::Duration::from_secs(60) };

/// Capacity for the chat command channel.
const CMD_CHANNEL_CAPACITY: usize = 64;

/// Base retry delay for link reconnection.
const RETRY_BASE: std::time::Duration = std::time::Duration::from_secs(5);

/// Maximum retry delay (cap for exponential backoff).
const RETRY_CAP: std::time::Duration = std::time::Duration::from_secs(300);

const LOOPED_FIRST: std::time::Duration = std::time::Duration::from_secs(60);

const LOOPED_AT_MOST: std::time::Duration = std::time::Duration::from_secs(600);

const STAYED_UP: std::time::Duration = std::time::Duration::from_secs(600);

/// Chat timer interval — matches the original 10-second tick.
const TIMER_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

enum Command {
    LinkTaskUp { link_id: LinkId, outbound: backlog::Writer<Outbound> },
    HeardOf { node: station::Id, reply: oneshot::Sender<bool> },
    MayReplace { link_id: LinkId, reply: oneshot::Sender<bool> },
    MayDial { link_id: LinkId, reply: oneshot::Sender<bool> },
    LinkAnswered { link_id: LinkId, outbound: backlog::Writer<Outbound> },
    LinkDisconnected { link_id: LinkId },
    LinkConnectFailed { link_id: LinkId },
    LinkData { link_id: LinkId, msg: LinkMessage },
    Users { reply: oneshot::Sender<Vec<User>> },
    Links { reply: oneshot::Sender<Vec<(station::Id, Life)>> },
    Topics { reply: oneshot::Sender<Vec<(Room, usize)>> },
    History { room: Room, limit: usize, reply: oneshot::Sender<Vec<Down>> },
}

#[derive(Debug, Clone)]
pub(crate) struct Handle {
    cmd_tx: mpsc::Sender<Command>,
    links: Arc<HashMap<station::Id, mpsc::Sender<Circuit>>>,
}

impl Handle {
    pub(crate) async fn answer(
        &self,
        caller: &station::Id,
        circuit: Circuit,
    ) -> Result<(), Circuit> {
        if let Some(link) = self.links.get(caller) {
            return link.send(circuit).await.map_err(|mpsc::error::SendError(circuit)| circuit);
        }
        if !self.heard_of(caller).await {
            return Err(circuit);
        }
        let refusal = format!("No chat link to {caller} is configured here; closing.\r");
        let _ = circuit.send(Bytes::from(refusal)).await;
        circuit.disconnect();
        Ok(())
    }

    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.cmd_tx.send(command(reply)).await.ok()?;
        answer.await.ok()
    }

    pub(crate) async fn users(&self) -> Vec<User> {
        self.ask(|reply| Command::Users { reply }).await.unwrap_or_default()
    }

    pub(crate) async fn links(&self) -> Vec<(station::Id, Life)> {
        self.ask(|reply| Command::Links { reply }).await.unwrap_or_default()
    }

    pub(crate) async fn topics(&self) -> Vec<(Room, usize)> {
        self.ask(|reply| Command::Topics { reply }).await.unwrap_or_default()
    }

    pub(crate) async fn history(&self, room: Room, limit: usize) -> Vec<Down> {
        self.ask(|reply| Command::History { room, limit, reply }).await.unwrap_or_default()
    }

    async fn heard_of(&self, node: &station::Id) -> bool {
        let (reply, heard) = oneshot::channel();
        let asked = Command::HeardOf { node: *node, reply };
        self.cmd_tx.send(asked).await.is_ok() && heard.await == Ok(true)
    }
}

pub(crate) fn spawn(
    config: Config,
    packet: Option<Arc<urf::packet::Protocol>>,
    bus: &Bus,
    clock: Clock,
    cancel: tokio_util::sync::CancellationToken,
) -> Handle {
    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);
    let engine = Engine::new(config);
    let (links, answered): (HashMap<_, _>, Vec<_>) = engine
        .links()
        .map(|(link_id, dst)| {
            let (answer_tx, answer_rx) = mpsc::channel(1);
            ((*dst, answer_tx), (link_id, *dst, answer_rx))
        })
        .unzip();
    let local = engine.node_id();
    for (link_id, dst, answered) in answered {
        let task = LinkTask {
            link_id,
            dst,
            local,
            packet: packet.clone(),
            cmd_tx: cmd_tx.clone(),
            cancel: cancel.clone(),
            answered,
            backoff: Backoff::doubling(RETRY_BASE, RETRY_CAP),
            looped: Backoff::doubling(LOOPED_FIRST, LOOPED_AT_MOST),
            linked_at: None,
            rng: rand::make_rng(),
        };
        tokio::spawn(task.run());
    }
    let component =
        Chat { engine, bus: bus.component(Conference::Chat), clock, history: BTreeMap::new() };
    tokio::spawn(component.run(cmd_rx, cancel));
    Handle { cmd_tx, links: Arc::new(links) }
}

struct Chat {
    engine: Engine,
    bus: Component,
    clock: Clock,
    history: BTreeMap<Room, VecDeque<Down>>,
}

impl Chat {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::Receiver<Command>,
        cancel: tokio_util::sync::CancellationToken,
    ) {
        let mut timer = tokio::time::interval(TIMER_INTERVAL);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                Some(cmd) = cmd_rx.recv() => self.command(cmd),
                Some(heard) = self.bus.recv() => self.heard(heard),
                _ = timer.tick() => self.engine.timer_tick(),
            }
            self.publish().await;
        }
        log::info!("Chat task shutting down");
    }

    async fn publish(&mut self) {
        for (node, event) in self.engine.take_published() {
            let published = Published { at: self.clock.now(), node: node.to_string(), event };
            if let Some(down) = self.bus.publish(published).await {
                self.remember(down);
            }
        }
    }

    fn remember(&mut self, down: Down) {
        let Event::Said { topic: Topic::Chat(room), .. } = &down.event else { return };
        let lines = self.history.entry(room.clone()).or_default();
        if lines.len() == HISTORY {
            lines.pop_front();
        }
        lines.push_back(down);
    }

    fn heard(&mut self, heard: Heard) {
        let down = match heard {
            Heard::HistoryAsked { client, topic: Topic::Chat(room) } => {
                let lines = self.history.get(&room).map(|lines| lines.iter().cloned().collect());
                self.bus.replay(client, lines.unwrap_or_default());
                return;
            }
            Heard::HistoryAsked { .. } => return,
            Heard::Down(down) => *down,
        };
        let here = |member: &Member| {
            (member.node == Where::Here)
                .then(|| station::Id::parse(&member.callsign).ok())
                .flatten()
        };
        match &down.event {
            Event::Arrived { topic: Topic::Chat(room), member } => {
                if let Some(who) = here(member) {
                    self.engine.arrived(&who, &member.attributes, room.clone());
                }
            }
            Event::Departed { topic: Topic::Chat(room), member } => {
                if let Some(who) = here(member) {
                    self.departed(&who, room);
                }
            }
            Event::Changed { member, .. } => {
                if let Some(who) = here(member) {
                    self.engine.changed(&who, &member.attributes);
                }
            }
            Event::Said { from, kind, text, to, .. } => {
                if let Some(who) = here(from) {
                    self.engine.said(&who, *kind, text, to.as_deref());
                }
                self.remember(down.clone());
            }
            _ => {}
        }
    }

    fn departed(&mut self, who: &station::Id, room: &Room) {
        match self.bus.try_recv() {
            Some(Heard::Down(next)) => match &next.event {
                Event::Arrived { topic: Topic::Chat(to), member }
                    if member.node == Where::Here && member.callsign == who.to_string() =>
                {
                    self.engine.moved(who, to.clone());
                }
                _ => {
                    self.engine.departed_here(who, room);
                    self.heard(Heard::Down(next));
                }
            },
            Some(other) => {
                self.engine.departed_here(who, room);
                self.heard(other);
            }
            None => self.engine.departed_here(who, room),
        }
    }

    fn command(&mut self, cmd: Command) {
        let engine = &mut self.engine;
        match cmd {
            Command::HeardOf { node, reply } => {
                let _ = reply.send(engine.has_heard_of(&node));
            }
            Command::MayReplace { link_id, reply } => {
                let _ = reply.send(engine.may_replace(link_id));
            }
            Command::MayDial { link_id, reply } => {
                let _ = reply.send(engine.may_dial(link_id));
            }
            Command::LinkAnswered { link_id, outbound } => engine.link_answered(link_id, outbound),
            Command::LinkTaskUp { link_id, outbound } => engine.link_connected(link_id, outbound),
            Command::LinkDisconnected { link_id } => engine.link_disconnected(link_id),
            Command::LinkConnectFailed { link_id } => engine.link_connect_failed(link_id),
            Command::LinkData { link_id, msg } => engine.link_message_received(link_id, msg),
            Command::Users { reply } => {
                let _ = reply.send(engine.users());
            }
            Command::Links { reply } => {
                let _ = reply.send(engine.link_states());
            }
            Command::Topics { reply } => {
                let _ = reply.send(engine.topics());
            }
            Command::History { room, limit, reply } => {
                let lines = self.history.get(&room).map_or_else(Vec::new, |lines| {
                    lines.iter().rev().take(limit).rev().cloned().collect()
                });
                let _ = reply.send(lines);
            }
        }
    }
}

struct LinkTask {
    link_id: LinkId,
    dst: station::Id,
    local: station::Id,
    packet: Option<Arc<urf::packet::Protocol>>,
    cmd_tx: mpsc::Sender<Command>,
    cancel: tokio_util::sync::CancellationToken,
    answered: mpsc::Receiver<Circuit>,
    backoff: Backoff,
    looped: Backoff,
    linked_at: Option<Instant>,
    rng: rand::rngs::StdRng,
}

enum Dialed {
    Up(Circuit),
    Answered(Circuit),
    Failed,
    Refrained,
    Stopped,
}

enum Ended {
    Dropped,
    Looped,
    Stopped,
    Replaced(Circuit),
}

impl LinkTask {
    /// Per-link task: owns the full lifecycle of a single chat link.
    ///
    /// Runs a connect/bridge/retry loop.  See `docs/ubbnode/design/chat-link-tasks.md`.
    async fn run(mut self) {
        let mut called: Option<Circuit> = None;

        loop {
            let ended = match called.take() {
                Some(circuit) => {
                    let link_id = self.link_id;
                    self.session(circuit, |outbound| Command::LinkAnswered { link_id, outbound })
                        .await
                }
                // -- Connect phase --
                None => self.connect().await,
            };
            if self.linked_at.take().is_some_and(|at| at.elapsed() >= STAYED_UP) {
                self.looped.reset();
            }
            let wait = match ended {
                Ended::Replaced(newer) => {
                    called = Some(newer);
                    continue;
                }
                Ended::Stopped => break,
                Ended::Dropped => self.backoff.wait(),
                Ended::Looped => self.looped.wait(),
            };
            called = self.back_off(wait).await;
            if self.cancel.is_cancelled() {
                break;
            }
        }
    }

    async fn connect(&mut self) -> Ended {
        match self.dial().await {
            Dialed::Up(circuit) => {
                let link_id = self.link_id;
                self.session(circuit, |outbound| Command::LinkTaskUp { link_id, outbound }).await
            }
            Dialed::Answered(circuit) => Ended::Replaced(circuit),
            Dialed::Failed => {
                let _ =
                    self.cmd_tx.send(Command::LinkConnectFailed { link_id: self.link_id }).await;
                Ended::Dropped
            }
            Dialed::Refrained => Ended::Dropped,
            Dialed::Stopped => Ended::Stopped,
        }
    }

    async fn dial(&mut self) -> Dialed {
        let (reply, allowed) = oneshot::channel();
        if self.cmd_tx.send(Command::MayDial { link_id: self.link_id, reply }).await.is_err() {
            return Dialed::Stopped;
        }
        tokio::select! {
            allowed = allowed => {
                if allowed != Ok(true) {
                    return Dialed::Refrained;
                }
            }
            Some(circuit) = self.answered.recv() => return Dialed::Answered(circuit),
        }
        tokio::select! {
            dialed = connect_link(self.packet.as_deref(), self.link_id, &self.dst, &self.local) => {
                dialed.map_or(Dialed::Failed, Dialed::Up)
            }
            Some(circuit) = self.answered.recv() => Dialed::Answered(circuit),
        }
    }

    async fn session(
        &mut self,
        mut circuit: Circuit,
        up: impl FnOnce(backlog::Writer<Outbound>) -> Command,
    ) -> Ended {
        // -- Connected --
        let (outbound, mut msg_rx) = backlog::backlog(LINK);
        let _ = self.cmd_tx.send(up(outbound)).await;

        // -- Bridge loop --
        let ended = self.bridge(&mut circuit, &mut msg_rx).await;
        circuit.disconnect();
        if !matches!(ended, Ended::Replaced(_)) {
            let _ = self.cmd_tx.send(Command::LinkDisconnected { link_id: self.link_id }).await;
        }
        ended
    }

    /// Bridge loop: forward data bidirectionally until disconnect or cancel.
    async fn bridge(
        &mut self,
        circuit: &mut Circuit,
        msg_rx: &mut backlog::Reader<Outbound>,
    ) -> Ended {
        let mut reassembly_buf = Vec::new();

        loop {
            tokio::select! {
                biased;

                () = self.cancel.cancelled() => return Ended::Stopped,

                Some(newer) = self.answered.recv() => {
                    if self.may_replace().await {
                        return Ended::Replaced(newer);
                    }
                    let refusal = format!("Link refused: {} is already calling {}.\r", self.local, self.dst);
                    let _ = newer.send(Bytes::from(refusal)).await;
                    newer.disconnect();
                }

                outgoing = msg_rx.recv() => {
                    match outgoing {
                        Some(Err(Overrun)) => {
                            log::warn!("Chat link {:?}: fell behind", self.link_id);
                            return Ended::Dropped;
                        }
                        Some(Ok(Outbound::Close(Ending::Refused))) => return Ended::Dropped,
                        Some(Ok(Outbound::Close(Ending::Looped))) => return Ended::Looped,
                        Some(Ok(Outbound::Linked)) => {
                            self.backoff.reset();
                            self.linked_at = Some(Instant::now());
                        }
                        Some(Ok(Outbound::Message(msg))) => {
                            let encoded = Bytes::from(msg.encode());
                            if circuit.send(encoded).await.is_err() {
                                return Ended::Dropped; // wire closed
                            }
                        }
                        None => return Ended::Stopped, // engine gone
                    }
                }

                incoming = circuit.recv() => {
                    match incoming {
                        Ok(Received::Data(data)) => {
                            // Reassemble \r-delimited frames.
                            reassembly_buf.extend_from_slice(&data);
                            for frame in lines(&mut reassembly_buf, b"\r") {
                                if let Some(parsed) = LinkMessage::parse(&frame)
                                    && self.cmd_tx.send(Command::LinkData { link_id: self.link_id, msg: parsed }).await.is_err()
                                {
                                    return Ended::Stopped;
                                }
                            }
                        }
                        Ok(Received::Terminal(_)) => {}
                        Ok(Received::Reset(_) | Received::Lost(_) | Received::Closed(_)) | Err(_) => return Ended::Dropped,
                    }
                }
            }
        }
    }

    async fn may_replace(&self) -> bool {
        let (reply, answer) = oneshot::channel();
        let asked = Command::MayReplace { link_id: self.link_id, reply };
        self.cmd_tx.send(asked).await.is_err() || answer.await != Ok(false)
    }

    /// Sleep for backoff duration.
    async fn back_off(&mut self, delay: std::time::Duration) -> Option<Circuit> {
        let delay = delay + self.rng.random_range(std::time::Duration::ZERO..=delay / 2);
        let deadline = Instant::now() + delay;

        tokio::select! {
            biased;

            () = self.cancel.cancelled() => None,

            Some(circuit) = self.answered.recv() => Some(circuit),

            () = tokio::time::sleep_until(deadline) => None,
        }
    }
}

/// Attempt to connect to the remote chat node.
///
/// Returns the connected circuit on success, `None` on failure.
async fn connect_link(
    packet: Option<&urf::packet::Protocol>,
    link_id: LinkId,
    dst: &station::Id,
    local: &station::Id,
) -> Option<Circuit> {
    let Some(packet) = packet else {
        log::debug!("Chat link {link_id:?}: no packetd attached");
        return None;
    };
    match packet.connect(urf::transport::Endpoint::Netrom { dst: *dst, user: *local }).await {
        Ok(established) => {
            log::info!("Chat link {link_id:?}: connected to {dst}");
            Some(established.circuit)
        }
        Err(ProtocolError::NotConfigured) => {
            log::debug!("Chat link {link_id:?}: no protocol backend attached");
            None
        }
        Err(e) => {
            log::warn!("Chat link {link_id:?}: connect to {dst} failed: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests;
