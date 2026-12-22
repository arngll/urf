// SPDX-License-Identifier: ISC

//! The task that runs the chat system.
//!
//! Design: [chat-link-tasks](/docs/ubbnode/design/chat-link-tasks.md)
//!
//! The chat server runs in a task of its own, which receives [`Command`]
//! values on a channel.  Each configured link also has a **link task**
//! (`LinkTask::run`), which connects the link, carries its messages, and
//! retries after a delay when it is lost.
//!
//! # Architecture
//!
//! ```text
//!                 ┌──────────────────────┐
//!   cmd_tx ──────▸│    run_chat_task()    │
//!                 │                      │
//!                 │  Server (owned)       │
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

use std::collections::HashMap;
use std::sync::Arc;
use tokio::time::Instant;

use bytes::Bytes;
use rand::RngExt;
use tokio::sync::{mpsc, oneshot};

use super::server::{Config, Server};
use super::types::{Life, LinkId, User};
use crate::backlog::{self, Limits, Overrun};
use crate::hub::{Here, Hub, Published, Publisher, Request, Service};
use urf::chat::message::Topic as Room;
use urf::chat::protocol::{Ending, LinkMessage, Outbound};
use urf::retry::Backoff;
use urf::station::conference::{
    ChatLink, Conference, Down, Event, KnownNode, Member, Node as Where, Topic,
};
use urf::types::station;
use urf::types::time::Clock;

use urf::circuit::Circuit;
use urf::circuit::lines;
use urf::packetd::ProtocolError;
use urf::types::circuit::Received;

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

/// Chat timer interval, the same 10 seconds that LinBPQ uses.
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
    KnownNodes { reply: oneshot::Sender<Vec<KnownNode>> },
    Circuits { reply: oneshot::Sender<Vec<ChatLink>> },
    History { room: Room, limit: usize, reply: oneshot::Sender<Vec<Down>> },
}

const REQUESTS: usize = 64;

#[derive(Debug, Clone)]
pub(crate) struct Handle {
    cmd_tx: mpsc::Sender<Command>,
    links: Arc<HashMap<station::Id, mpsc::Sender<Circuit>>>,
    service: Service,
    relink: Arc<tokio::sync::Notify>,
}

impl Handle {
    pub(crate) fn service(&self) -> &Service {
        &self.service
    }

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

    pub(crate) async fn known_nodes(&self) -> Vec<KnownNode> {
        self.ask(|reply| Command::KnownNodes { reply }).await.unwrap_or_default()
    }

    pub(crate) async fn circuits(&self) -> Vec<ChatLink> {
        self.ask(|reply| Command::Circuits { reply }).await.unwrap_or_default()
    }

    pub(crate) fn relink(&self) {
        self.relink.notify_waiters();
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
    packet: Option<&Arc<urf::packetd::Protocol>>,
    publisher: Publisher,
    clock: Clock,
    cancel: tokio_util::sync::CancellationToken,
) -> Handle {
    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);
    let (requests, asked) = mpsc::channel(REQUESTS);
    let server = Server::new(config);
    let (links, answered): (HashMap<_, _>, Vec<_>) = server
        .links()
        .map(|(link_id, dst)| {
            let (answer_tx, answer_rx) = mpsc::channel(1);
            ((*dst, answer_tx), (link_id, *dst, answer_rx))
        })
        .unzip();
    let local = server.node_id();
    let relink = Arc::new(tokio::sync::Notify::new());
    for (link_id, dst, answered) in answered {
        let task = LinkTask {
            link_id,
            dst,
            local,
            packet: packet.cloned(),
            cmd_tx: cmd_tx.clone(),
            cancel: cancel.clone(),
            relink: Arc::clone(&relink),
            answered,
            backoff: Backoff::doubling(RETRY_BASE, RETRY_CAP),
            looped: Backoff::doubling(LOOPED_FIRST, LOOPED_AT_MOST),
            linked_at: None,
            rng: rand::make_rng(),
        };
        tokio::spawn(task.run());
    }
    let hub = Hub::new(Conference::Chat, clock.clone(), HISTORY);
    let component = Chat { server, hub, publisher, clock };
    tokio::spawn(component.run(cmd_rx, asked, cancel));
    Handle { cmd_tx, links: Arc::new(links), service: Service::new(requests), relink }
}

struct Chat {
    server: Server,
    hub: Hub,
    publisher: Publisher,
    clock: Clock,
}

impl Chat {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::Receiver<Command>,
        mut asked: mpsc::Receiver<Request>,
        cancel: tokio_util::sync::CancellationToken,
    ) {
        let mut timer = tokio::time::interval(TIMER_INTERVAL);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                Some(cmd) = cmd_rx.recv() => self.command(cmd),
                Some(request) = asked.recv() => self.serve(request),
                _ = timer.tick() => self.server.timer_tick(),
            }
            self.publish();
        }
        log::info!("Chat task shutting down");
    }

    fn publish(&mut self) {
        for (node, event) in self.server.take_published() {
            let published = Published { at: self.clock.now(), node: node.to_string(), event };
            self.hub.heard(published);
        }
        for sent in self.hub.take_sent() {
            self.publisher.send(&sent);
        }
    }

    fn serve(&mut self, request: Request) {
        for here in self.hub.serve(request) {
            match here {
                Here::Down(down) => self.heard(&down),
                Here::Moved(arrived) => self.moved(&arrived),
            }
        }
    }

    fn moved(&mut self, arrived: &Down) {
        let Event::Arrived { topic: Topic::Chat(room), member } = &arrived.event else { return };
        if let Ok(who) = station::Id::parse(&member.callsign) {
            self.server.moved(&who, room.clone());
        }
    }

    fn heard(&mut self, down: &Down) {
        let here = |member: &Member| {
            (member.node == Where::Here)
                .then(|| station::Id::parse(&member.callsign).ok())
                .flatten()
        };
        match &down.event {
            Event::Arrived { topic: Topic::Chat(room), member } => {
                if let Some(who) = here(member) {
                    self.server.arrived(&who, &member.attributes, room.clone());
                }
            }
            Event::Departed { topic: Topic::Chat(room), member } => {
                if let Some(who) = here(member) {
                    self.departed(&who, room);
                }
            }
            Event::Changed { member, .. } => {
                if let Some(who) = here(member) {
                    self.server.changed(&who, &member.attributes);
                }
            }
            Event::Said { from, kind, text, to, .. } => {
                if let Some(who) = here(from) {
                    self.server.said(&who, *kind, text, to.as_deref());
                }
            }
            _ => {}
        }
    }

    fn departed(&mut self, who: &station::Id, room: &Room) {
        self.server.departed_here(who, room);
    }

    fn command(&mut self, cmd: Command) {
        let server = &mut self.server;
        match cmd {
            Command::HeardOf { node, reply } => {
                let _ = reply.send(server.has_heard_of(&node));
            }
            Command::MayReplace { link_id, reply } => {
                let _ = reply.send(server.may_replace(link_id));
            }
            Command::MayDial { link_id, reply } => {
                let _ = reply.send(server.may_dial(link_id));
            }
            Command::LinkAnswered { link_id, outbound } => server.link_answered(link_id, outbound),
            Command::LinkTaskUp { link_id, outbound } => server.link_connected(link_id, outbound),
            Command::LinkDisconnected { link_id } => server.link_disconnected(link_id),
            Command::LinkConnectFailed { link_id } => server.link_connect_failed(link_id),
            Command::LinkData { link_id, msg } => server.link_message_received(link_id, msg),
            Command::Users { reply } => {
                let _ = reply.send(server.users());
            }
            Command::Links { reply } => {
                let _ = reply.send(server.link_states());
            }
            Command::Topics { reply } => {
                let _ = reply.send(server.topics());
            }
            Command::KnownNodes { reply } => {
                let _ = reply.send(server.known_nodes());
            }
            Command::Circuits { reply } => {
                let _ = reply.send(server.circuits());
            }
            Command::History { room, limit, reply } => {
                let lines = self.hub.history(&Topic::Chat(room));
                let _ = reply.send(lines[lines.len().saturating_sub(limit)..].to_vec());
            }
        }
    }
}

struct LinkTask {
    link_id: LinkId,
    dst: station::Id,
    local: station::Id,
    packet: Option<Arc<urf::packetd::Protocol>>,
    cmd_tx: mpsc::Sender<Command>,
    cancel: tokio_util::sync::CancellationToken,
    relink: Arc<tokio::sync::Notify>,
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
    /// Run one chat link until the task is cancelled, reconnecting it
    /// whenever it is lost.  See
    /// `docs/ubbnode/design/chat-link-tasks.md`.
    async fn run(mut self) {
        let mut called: Option<Circuit> = None;

        loop {
            let ended = match called.take() {
                Some(circuit) => {
                    let link_id = self.link_id;
                    self.session(circuit, |outbound| Command::LinkAnswered { link_id, outbound })
                        .await
                }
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
        let (outbound, mut msg_rx) = backlog::backlog(LINK);
        let _ = self.cmd_tx.send(up(outbound)).await;

        let ended = self.bridge(&mut circuit, &mut msg_rx).await;
        circuit.disconnect();
        if !matches!(ended, Ended::Replaced(_)) {
            let _ = self.cmd_tx.send(Command::LinkDisconnected { link_id: self.link_id }).await;
        }
        ended
    }

    /// Carry data in both directions until the circuit closes or the task
    /// is cancelled.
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
                        None => return Ended::Stopped, // server gone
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

    /// Wait for `delay` plus a random extra of up to half of it.  The
    /// wait ends early if the remote node calls us, in which case its
    /// circuit is returned.
    async fn back_off(&mut self, delay: std::time::Duration) -> Option<Circuit> {
        let delay = delay + self.rng.random_range(std::time::Duration::ZERO..=delay / 2);
        let deadline = Instant::now() + delay;

        tokio::select! {
            biased;

            () = self.cancel.cancelled() => None,

            Some(circuit) = self.answered.recv() => Some(circuit),

            () = self.relink.notified() => None,

            () = tokio::time::sleep_until(deadline) => None,
        }
    }
}

/// Attempt to connect to the remote chat node.
///
/// Returns the connected circuit on success, `None` on failure.
async fn connect_link(
    packet: Option<&urf::packetd::Protocol>,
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
