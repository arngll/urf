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

use std::collections::HashMap;
use std::sync::Arc;
use tokio::time::Instant;

use bytes::Bytes;
use rand::RngExt;
use tokio::sync::{Notify, mpsc, oneshot};

use crate::chat::message::Topic;
use crate::chat::{
    Config, Ending, Engine, HistoryRecord, Life, LinkId, LinkMessage, Outbound, User, UserId,
};
use backoff::ExponentialBackoff;
use backoff::backoff::Backoff as _;
use urf::types::station;

use urf::transport::Connector;

use urf::circuit::Circuit;
use urf::circuit::Received;
use urf::circuit::lines;
use urf::transport::EngineError;

/// Capacity for the chat command channel.
const CMD_CHANNEL_CAPACITY: usize = 64;

/// Base retry delay for link reconnection.
const RETRY_BASE: std::time::Duration = std::time::Duration::from_secs(5);

/// Maximum retry delay (cap for exponential backoff).
const RETRY_CAP: std::time::Duration = std::time::Duration::from_secs(300);

const LOOPED_FIRST: std::time::Duration = std::time::Duration::from_secs(60);

const LOOPED_AT_MOST: std::time::Duration = std::time::Duration::from_secs(600);

const STAYED_UP: std::time::Duration = std::time::Duration::from_secs(600);

fn wait(backoff: &mut ExponentialBackoff) -> std::time::Duration {
    backoff.next_backoff().unwrap_or(backoff.max_interval)
}

/// Capacity for per-circuit outbound message channels.
const LINK_MSG_CHANNEL_CAPACITY: usize = 64;

/// Chat timer interval — matches the original 10-second tick.
const TIMER_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// Commands sent to the chat task.
#[derive(Debug)]
pub(crate) enum Command {
    /// A local user joins chat.
    UserLogin {
        id: station::Id,
        name: String,
        qth: String,
        tx: mpsc::Sender<String>,
        reply: oneshot::Sender<Result<(UserId, String), String>>,
    },
    /// A local user leaves chat.
    UserLogout {
        user_id: UserId,
    },
    /// A local user sends input (chat message or slash command).
    UserInput {
        user_id: UserId,
        line: String,
    },
    /// Per-link task: connection established.
    LinkTaskUp {
        link_id: LinkId,
        outbound: mpsc::Sender<Outbound>,
    },
    HeardOf {
        node: station::Id,
        reply: oneshot::Sender<bool>,
    },
    Post {
        id: station::Id,
        topic: String,
        text: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    MayReplace {
        link_id: LinkId,
        reply: oneshot::Sender<bool>,
    },
    MayDial {
        link_id: LinkId,
        reply: oneshot::Sender<bool>,
    },
    LinkAnswered {
        link_id: LinkId,
        outbound: mpsc::Sender<Outbound>,
    },
    /// Per-link task: connection dropped.
    LinkDisconnected {
        link_id: LinkId,
    },
    /// Per-link task: connection attempt failed.
    LinkConnectFailed {
        link_id: LinkId,
    },
    /// Incoming data from a link task bridge loop.
    LinkData {
        link_id: LinkId,
        msg: LinkMessage,
    },

    // -- Queries (web UI / status commands) --
    /// Query all chat users.
    QueryUsers {
        reply: oneshot::Sender<Vec<User>>,
    },
    /// Query chat link states.
    QueryLinks {
        reply: oneshot::Sender<Vec<LinkInfo>>,
    },
    /// Query active rooms.
    QueryTopics {
        reply: oneshot::Sender<Vec<(Topic, usize)>>,
    },
    /// Query recent history, optionally filtered by topic.
    QueryHistory {
        topic: Option<Topic>,
        limit: usize,
        reply: oneshot::Sender<Vec<HistoryRecord>>,
    },
    /// Query local user count.
    QueryLocalUserCount {
        reply: oneshot::Sender<usize>,
    },
}

/// Snapshot of a chat link for query responses.
///
/// This is a simplified, owned copy of `Link` state suitable for
/// sending across task boundaries.
#[derive(Debug, Clone)]
pub(crate) struct LinkInfo {
    /// Current state.
    pub state: Life,
    /// Configured node callsign.
    pub node_id: station::Id,
}

/// Clone-friendly handle for communicating with the chat task.
#[derive(Debug, Clone)]
pub struct Handle {
    cmd_tx: mpsc::Sender<Command>,
    links: Arc<HashMap<station::Id, mpsc::Sender<Circuit>>>,
}

impl Handle {
    /// Log a user into chat.
    pub(crate) async fn user_login(
        &self,
        id: station::Id,
        name: String,
        qth: String,
        tx: mpsc::Sender<String>,
    ) -> Result<(UserId, String), ChatError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::UserLogin { id, name, qth, tx, reply: reply_tx })
            .await
            .map_err(|_| ChatError::Gone)?;
        reply_rx.await.map_err(|_| ChatError::Gone)?.map_err(ChatError::Refused)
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

    async fn heard_of(&self, node: &station::Id) -> bool {
        let (reply, heard) = oneshot::channel();
        let asked = Command::HeardOf { node: *node, reply };
        self.cmd_tx.send(asked).await.is_ok() && heard.await == Ok(true)
    }

    pub(crate) async fn post(
        &self,
        id: station::Id,
        topic: &str,
        text: String,
    ) -> Result<(), ChatError> {
        let (reply, posted) = oneshot::channel();
        let command = Command::Post { id, topic: topic.to_string(), text, reply };
        self.cmd_tx.send(command).await.map_err(|_| ChatError::Gone)?;
        posted.await.map_err(|_| ChatError::Gone)?.map_err(ChatError::Refused)
    }

    /// Log a user out of chat.
    pub(crate) async fn user_logout(&self, user_id: UserId) {
        let _ = self.cmd_tx.send(Command::UserLogout { user_id }).await;
    }

    /// Send user input to chat.
    pub(crate) async fn user_input(&self, user_id: UserId, line: String) -> Result<(), ChatError> {
        self.cmd_tx.send(Command::UserInput { user_id, line }).await.map_err(|_| ChatError::Gone)
    }

    /// Query all chat users.
    pub(crate) async fn query_users(&self) -> Vec<User> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryUsers { reply: reply_tx }).await.is_err() {
            return Vec::new();
        }
        reply_rx.await.unwrap_or_default()
    }

    /// Query chat link states.
    pub(crate) async fn query_links(&self) -> Vec<LinkInfo> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryLinks { reply: reply_tx }).await.is_err() {
            return Vec::new();
        }
        reply_rx.await.unwrap_or_default()
    }

    /// Query active rooms with user counts.
    pub(crate) async fn query_topics(&self) -> Vec<(Topic, usize)> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryTopics { reply: reply_tx }).await.is_err() {
            return Vec::new();
        }
        reply_rx.await.unwrap_or_default()
    }

    /// Query local user count.
    pub(crate) async fn query_local_user_count(&self) -> usize {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryLocalUserCount { reply: reply_tx }).await.is_err() {
            return 0;
        }
        reply_rx.await.unwrap_or(0)
    }

    /// Query recent history, optionally filtered by topic.
    pub(crate) async fn query_history(
        &self,
        topic: Option<Topic>,
        limit: usize,
    ) -> Vec<HistoryRecord> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryHistory { topic, limit, reply: reply_tx }).await.is_err()
        {
            return Vec::new();
        }
        reply_rx.await.unwrap_or_default()
    }
}

/// The chat task is no longer running.
///
/// Returned when the command channel to the chat task is closed.
#[derive(Debug, Clone, thiserror::Error)]
pub(crate) enum ChatError {
    /// The chat task has shut down and is unreachable.
    #[error("chat task gone")]
    Gone,
    #[error("{0}")]
    Refused(String),
}

/// Spawn the chat task.
///
/// The task owns all link connection logic — it calls
/// [`Connector::connect`] directly when the engine requests a link
/// connection.
/// No external event loop is needed.
pub fn spawn_chat_task(
    config: Config,
    connector: Arc<dyn Connector>,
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

    tokio::spawn(run_chat_task(engine, answered, cmd_rx, connector, cmd_tx.clone(), cancel));

    Handle { cmd_tx, links: Arc::new(links) }
}

/// Main chat task loop.
///
/// Spawns one `LinkTask` per configured link at startup and then
/// acts as a thin command dispatcher.  Link lifecycle (connect, bridge,
/// backoff, retry) is entirely owned by the per-link tasks.
async fn run_chat_task(
    mut engine: Engine,
    links: Vec<(LinkId, station::Id, mpsc::Receiver<Circuit>)>,
    mut cmd_rx: mpsc::Receiver<Command>,
    connector: Arc<dyn Connector>,
    cmd_tx: mpsc::Sender<Command>,
    cancel: tokio_util::sync::CancellationToken,
) {
    let mut timer = tokio::time::interval(TIMER_INTERVAL);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // Spawn per-link tasks and collect force-reconnect notifiers.
    let local: station::Id = engine.node_id();
    let mut force_notifiers: Vec<Arc<Notify>> = Vec::new();

    for (link_id, dst, answered) in links {
        let force = Arc::new(Notify::new());
        force_notifiers.push(Arc::clone(&force));

        let task = LinkTask {
            link_id,
            dst,
            local,
            connector: connector.clone(),
            cmd_tx: cmd_tx.clone(),
            cancel: cancel.clone(),
            answered,
            force_reconnect: force,
            backoff: urf::retry::doubling(RETRY_BASE, RETRY_CAP),
            looped: urf::retry::doubling(LOOPED_FIRST, LOOPED_AT_MOST),
            linked_at: None,
            rng: rand::make_rng(),
        };
        tokio::spawn(task.run());
    }

    loop {
        tokio::select! {
            biased;

            () = cancel.cancelled() => {
                log::info!("Chat task shutting down");
                break;
            }

            Some(cmd) = cmd_rx.recv() => {
                handle_command(&mut engine, &force_notifiers, cmd);
            }

            _ = timer.tick() => {
                engine.timer_tick();
            }
        }
    }
}

struct LinkTask {
    link_id: LinkId,
    dst: station::Id,
    local: station::Id,
    connector: Arc<dyn Connector>,
    cmd_tx: mpsc::Sender<Command>,
    cancel: tokio_util::sync::CancellationToken,
    answered: mpsc::Receiver<Circuit>,
    force_reconnect: Arc<Notify>,
    backoff: ExponentialBackoff,
    looped: ExponentialBackoff,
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
                Ended::Dropped => wait(&mut self.backoff),
                Ended::Looped => wait(&mut self.looped),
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
            dialed = connect_link(self.connector.as_ref(), self.link_id, &self.dst, &self.local) => {
                dialed.map_or(Dialed::Failed, Dialed::Up)
            }
            Some(circuit) = self.answered.recv() => Dialed::Answered(circuit),
        }
    }

    async fn session(
        &mut self,
        mut circuit: Circuit,
        up: impl FnOnce(mpsc::Sender<Outbound>) -> Command,
    ) -> Ended {
        // -- Connected --
        let (outbound, mut msg_rx) = mpsc::channel(LINK_MSG_CHANNEL_CAPACITY);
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
        msg_rx: &mut mpsc::Receiver<Outbound>,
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
                        Some(Outbound::Close(Ending::Refused)) => return Ended::Dropped,
                        Some(Outbound::Close(Ending::Looped)) => return Ended::Looped,
                        Some(Outbound::Linked) => {
                            self.backoff.reset();
                            self.linked_at = Some(Instant::now());
                        }
                        Some(Outbound::Message(msg)) => {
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

            () = self.force_reconnect.notified() => None,

            () = tokio::time::sleep_until(deadline) => None,
        }
    }
}

/// Attempt to connect to the remote chat node.
///
/// Returns the connected circuit on success, `None` on failure.
async fn connect_link(
    connector: &dyn Connector,
    link_id: LinkId,
    dst: &station::Id,
    local: &station::Id,
) -> Option<Circuit> {
    match connector.connect(urf::transport::Endpoint::Netrom { dst: *dst, user: *local }).await {
        Ok(established) => {
            log::info!("Chat link {link_id:?}: connected to {dst}");
            Some(established.circuit)
        }
        Err(EngineError::NoBackend) => {
            log::debug!("Chat link {link_id:?}: no protocol backend attached");
            None
        }
        Err(e) => {
            log::warn!("Chat link {link_id:?}: connect to {dst} failed: {e}");
            None
        }
    }
}

/// Process a single `Command`.
fn handle_command(engine: &mut Engine, force_notifiers: &[Arc<Notify>], cmd: Command) {
    match cmd {
        Command::UserLogin { id, name, qth, tx, reply } => {
            let _ = reply.send(engine.user_login(&id, &name, &qth, tx));
        }

        Command::UserLogout { user_id } => {
            engine.user_logout(user_id);
        }

        Command::UserInput { user_id, line } => {
            let result = engine.user_input(user_id, &line);
            if engine.take_link_wake() {
                // /F: wake every link task from its backoff sleep.
                for notify in force_notifiers {
                    notify.notify_waiters();
                }
            }
            // Slash-command responses go down the user's TX channel,
            // which is what sessions listen on.
            if let Some(response) = result
                && let Some(tx) = engine.engine_local_tx(user_id)
            {
                let _ = tx.try_send(response);
            }
        }

        Command::HeardOf { node, reply } => {
            let _ = reply.send(engine.has_heard_of(&node));
        }

        Command::Post { id, topic, text, reply } => {
            let _ = reply.send(engine.post(&id, &topic, &text));
        }

        Command::MayReplace { link_id, reply } => {
            let _ = reply.send(engine.may_replace(link_id));
        }

        Command::MayDial { link_id, reply } => {
            let _ = reply.send(engine.may_dial(link_id));
        }

        Command::LinkAnswered { link_id, outbound } => {
            engine.link_answered(link_id, outbound);
        }

        Command::LinkTaskUp { link_id, outbound } => {
            engine.link_connected(link_id, outbound);
        }

        Command::LinkDisconnected { link_id } => {
            engine.link_disconnected(link_id);
        }

        Command::LinkConnectFailed { link_id } => {
            engine.link_connect_failed(link_id);
        }

        Command::LinkData { link_id, msg } => {
            engine.link_message_received(link_id, msg);
        }

        // -- Query commands --
        Command::QueryUsers { reply } => {
            let users: Vec<User> = engine.all_users().cloned().collect();
            let _ = reply.send(users);
        }

        Command::QueryLinks { reply } => {
            let links: Vec<LinkInfo> = engine
                .all_links()
                .iter()
                .map(|link| {
                    let cfg = &engine.link_config(link.config_index);
                    LinkInfo { state: link.life, node_id: cfg.id }
                })
                .collect();
            let _ = reply.send(links);
        }

        Command::QueryTopics { reply } => {
            let _ = reply.send(engine.all_topics());
        }

        Command::QueryHistory { topic, limit, reply } => {
            let records: Vec<HistoryRecord> =
                engine.recent_history(topic.as_ref(), limit).into_iter().cloned().collect();
            let _ = reply.send(records);
        }

        Command::QueryLocalUserCount { reply } => {
            let _ = reply.send(engine.local_user_count());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::engine::LinkCfg;
    use urf::circuit::Circuit;

    /// Test connector: every connect() hands the far end of an
    /// in-memory adapter pair to the test.
    struct TestConnector {
        accept_tx: mpsc::Sender<(station::Id, Circuit)>,
    }

    #[async_trait::async_trait]
    impl Connector for TestConnector {
        async fn connect(
            &self,
            endpoint: urf::transport::Endpoint,
        ) -> Result<urf::transport::Established, EngineError> {
            let remote = match endpoint {
                urf::transport::Endpoint::Netrom { dst, .. } => dst,
                other => panic!("chat dials NET/ROM circuits, got {other}"),
            };
            let (near, far) = urf::circuit::pair(16);
            self.accept_tx
                .send((remote, far))
                .await
                .map_err(|_| EngineError::Failed("test accept channel closed".into()))?;
            Ok(urf::transport::Established {
                id: urf::transport::CircuitId(1),
                protocol: urf::transport::Protocol::Netrom,
                port: None,
                circuit: near,
            })
        }

        async fn send_ui(
            &self,
            _port: &urf::types::port::Name,
            _src: station::Id,
            _dst: station::Id,
            _path: &[station::Id],
            _payload: Bytes,
        ) -> Result<(), EngineError> {
            Err(EngineError::NoBackend)
        }

        fn ports(&self) -> std::collections::BTreeMap<urf::types::port::Num, urf::transport::Port> {
            std::collections::BTreeMap::new()
        }

        async fn routes(
            &self,
        ) -> Result<urf::types::netrom::routing::Tables, urf::transport::EngineError> {
            Err(urf::transport::EngineError::NoBackend)
        }

        async fn status(&self) -> Result<urf::transport::Status, urf::transport::EngineError> {
            Err(urf::transport::EngineError::NoBackend)
        }

        fn listen(&self, _router: Arc<dyn urf::transport::Router>) {}
    }

    struct Peer {
        peer: std::sync::Mutex<Option<Handle>>,
        together: Option<Arc<tokio::sync::Barrier>>,
        dials: std::sync::atomic::AtomicUsize,
    }

    impl Peer {
        fn new(together: Option<&Arc<tokio::sync::Barrier>>) -> Arc<Self> {
            Arc::new(Self {
                peer: std::sync::Mutex::new(None),
                together: together.cloned(),
                dials: std::sync::atomic::AtomicUsize::new(0),
            })
        }
    }

    #[async_trait::async_trait]
    impl Connector for Peer {
        async fn connect(
            &self,
            endpoint: urf::transport::Endpoint,
        ) -> Result<urf::transport::Established, EngineError> {
            let urf::transport::Endpoint::Netrom { dst, user } = endpoint else {
                panic!("chat dials NET/ROM circuits, got {endpoint}");
            };
            self.dials.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let peer = self.peer.lock().unwrap().clone().expect("the peer is running");
            let (near, far) = urf::circuit::pair(64);
            match &self.together {
                None => peer
                    .answer(&user, far)
                    .await
                    .map_err(|_| EngineError::Failed(format!("{dst} took {user} for a person")))?,
                Some(together) => {
                    let together = Arc::clone(together);
                    tokio::spawn(async move {
                        together.wait().await;
                        assert!(peer.answer(&user, far).await.is_ok());
                    });
                }
            }
            Ok(urf::transport::Established {
                id: urf::transport::CircuitId(1),
                protocol: urf::transport::Protocol::Netrom,
                port: None,
                circuit: near,
            })
        }

        async fn send_ui(
            &self,
            _port: &urf::types::port::Name,
            _src: station::Id,
            _dst: station::Id,
            _path: &[station::Id],
            _payload: Bytes,
        ) -> Result<(), EngineError> {
            Err(EngineError::NoBackend)
        }

        fn ports(&self) -> std::collections::BTreeMap<urf::types::port::Num, urf::transport::Port> {
            std::collections::BTreeMap::new()
        }

        async fn routes(
            &self,
        ) -> Result<urf::types::netrom::routing::Tables, urf::transport::EngineError> {
            Err(urf::transport::EngineError::NoBackend)
        }

        async fn status(&self) -> Result<urf::transport::Status, urf::transport::EngineError> {
            Err(urf::transport::EngineError::NoBackend)
        }

        fn listen(&self, _router: Arc<dyn urf::transport::Router>) {}
    }

    fn chat_station(node: &str, chat: &str, alias: &str, remote: &str) -> Config {
        use urf::config::services::Address;
        use urf::config::services::Ports;
        let id = |text: &str| station::Id::parse(text).unwrap();
        let mut config = urf::config::Config::new(urf::config::StationConfig::new(id(node)));
        config.services.get_or_insert_with(Default::default).chat = Some(urf::config::ChatConfig {
            address: vec![
                Address::Ax25 { id: id(chat), ports: Ports::Every },
                Address::Netrom {
                    alias: urf::types::netrom::Alias::parse(alias).unwrap(),
                    quality: urf::types::netrom::routing::Quality::new(200).unwrap(),
                },
            ],
            welcome: String::new(),
            links: vec![urf::config::ChatLinkConfig { remote: id(remote), alias: None }],
        });
        Config::from_station_config(&config, &id(node))
    }

    async fn heard(rx: &mut mpsc::Receiver<String>, line: &str) {
        let wanted = line.to_string();
        let got = tokio::time::timeout(std::time::Duration::from_secs(120), async {
            loop {
                match rx.recv().await {
                    Some(said) if said == wanted => return said,
                    Some(_) => {}
                    None => panic!("the session ended before {line:?}"),
                }
            }
        })
        .await;
        assert_eq!(got.as_deref(), Ok(line));
    }

    #[tokio::test(start_paused = true)]
    async fn two_chat_nodes_that_link_to_each_other_carry_what_their_users_say() {
        crosses(None).await;
    }

    #[tokio::test(start_paused = true)]
    async fn two_chat_nodes_that_call_each_other_at_once_still_link() {
        let (to_b, to_a, a, b) = crosses(Some(&Arc::new(tokio::sync::Barrier::new(2)))).await;
        assert_eq!(to_b.dials.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(to_a.dials.load(std::sync::atomic::Ordering::SeqCst), 1);
        for chat in [a, b] {
            let links = chat.query_links().await;
            assert_eq!(
                links.iter().map(|l| l.state).collect::<Vec<_>>(),
                vec![Life::Linked(crate::chat::types::Linked)]
            );
        }
    }

    async fn crosses(
        together: Option<&Arc<tokio::sync::Barrier>>,
    ) -> (Arc<Peer>, Arc<Peer>, Handle, Handle) {
        let started = Instant::now();
        let cancel = tokio_util::sync::CancellationToken::new();
        let to_b = Peer::new(together);
        let to_a = Peer::new(together);
        let a = spawn_chat_task(
            chat_station("AB8PA", "AB8PA-2", "PGACHT", "AB8PB-2"),
            to_b.clone(),
            cancel.clone(),
        );
        let b = spawn_chat_task(
            chat_station("AB8PB", "AB8PB-2", "PGBCHT", "AB8PA-2"),
            to_a.clone(),
            cancel.clone(),
        );
        *to_b.peer.lock().unwrap() = Some(b.clone());
        *to_a.peer.lock().unwrap() = Some(a.clone());
        let id = |text: &str| station::Id::parse(text).unwrap();
        let (a_tx, mut a_rx) = mpsc::channel(64);
        let (a_user, _) =
            a.user_login(id("KD8AAA"), "Al".to_string(), String::new(), a_tx).await.unwrap();
        let (b_tx, mut b_rx) = mpsc::channel(64);
        let (b_user, _) =
            b.user_login(id("KD8BBB"), "Bo".to_string(), String::new(), b_tx).await.unwrap();

        heard(&mut a_rx, "*** KD8BBB (AB8PB-2) has joined the chat\n").await;
        a.user_input(a_user, "hello from A".to_string()).await.unwrap();
        heard(&mut b_rx, "KD8AAA: hello from A\n").await;
        b.user_input(b_user, "hi back from B".to_string()).await.unwrap();
        heard(&mut a_rx, "KD8BBB: hi back from B\n").await;
        assert!(started.elapsed() < RETRY_BASE, "linked within one backoff");
        (to_b, to_a, a, b)
    }

    /// Test connector that refuses every connect, reporting attempts.
    struct RefusingConnector {
        attempt_tx: mpsc::Sender<station::Id>,
    }

    #[async_trait::async_trait]
    impl Connector for RefusingConnector {
        async fn connect(
            &self,
            endpoint: urf::transport::Endpoint,
        ) -> Result<urf::transport::Established, EngineError> {
            let remote = match endpoint {
                urf::transport::Endpoint::Netrom { dst, .. } => dst,
                other => panic!("chat dials NET/ROM circuits, got {other}"),
            };
            let _ = self.attempt_tx.send(remote).await;
            Err(EngineError::Failed(format!("destination not found: {remote}")))
        }

        async fn send_ui(
            &self,
            _port: &urf::types::port::Name,
            _src: station::Id,
            _dst: station::Id,
            _path: &[station::Id],
            _payload: Bytes,
        ) -> Result<(), EngineError> {
            Err(EngineError::NoBackend)
        }

        fn ports(&self) -> std::collections::BTreeMap<urf::types::port::Num, urf::transport::Port> {
            std::collections::BTreeMap::new()
        }

        async fn routes(
            &self,
        ) -> Result<urf::types::netrom::routing::Tables, urf::transport::EngineError> {
            Err(urf::transport::EngineError::NoBackend)
        }

        async fn status(&self) -> Result<urf::transport::Status, urf::transport::EngineError> {
            Err(urf::transport::EngineError::NoBackend)
        }

        fn listen(&self, _router: Arc<dyn urf::transport::Router>) {}
    }

    fn test_connector() -> (Arc<dyn Connector>, mpsc::Receiver<(station::Id, Circuit)>) {
        let (accept_tx, accept_rx) = mpsc::channel(16);
        (Arc::new(TestConnector { accept_tx }), accept_rx)
    }

    fn test_config() -> Config {
        Config {
            enabled: true,
            node_id: station::Id::parse("W1AW").unwrap(),
            node_alias: Some(urf::types::netrom::Alias::parse("TEST").unwrap()),
            welcome_msg: "Welcome to chat".to_string(),
            links: vec![],
        }
    }

    fn test_config_with_link() -> Config {
        Config {
            enabled: true,
            node_id: station::Id::parse("W1AW").unwrap(),
            node_alias: Some(urf::types::netrom::Alias::parse("TEST").unwrap()),
            welcome_msg: "Welcome to chat".to_string(),
            links: vec![LinkCfg {
                id: station::Id::parse("VK2DOT").unwrap(),
                alias: Some(urf::types::netrom::Alias::parse("DOT").unwrap()),
            }],
        }
    }

    fn spawn_test_chat(
        config: Config,
        cancel: tokio_util::sync::CancellationToken,
    ) -> (Handle, mpsc::Receiver<(station::Id, Circuit)>) {
        let (connector, accept_rx) = test_connector();
        let handle = spawn_chat_task(config, connector, cancel);
        (handle, accept_rx)
    }

    #[tokio::test(start_paused = true)]
    async fn handle_returns_welcome() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, _rx) = mpsc::channel(16);
        let result = handle
            .user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), String::new(), tx)
            .await;
        let (user_id, welcome) = result.unwrap();
        assert_eq!(
            welcome,
            "Welcome to chat\nHello N7LEM, welcome to W1AW chat\nType /H for help\nUsers:\n  N7LEM\n"
        );

        cancel.cancel();
        // Ensure cleanup
        let () = handle.user_logout(user_id).await;
    }

    #[tokio::test(start_paused = true)]
    async fn user_input_returns_response() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, mut rx) = mpsc::channel(16);
        let (user_id, _) = handle
            .user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), String::new(), tx)
            .await
            .unwrap();

        handle.user_input(user_id, "/N Test User".to_string()).await.unwrap();
        assert_eq!(rx.recv().await.as_deref(), Some("Name set to: Test User\n"));

        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_web_post_from_a_callsign_in_chat_is_that_session_s_line() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());
        let id = |s: &str| station::Id::parse(s).unwrap();
        let (radio_tx, mut radio_rx) = mpsc::channel(16);
        let _ = handle
            .user_login(id("N7LEM"), "Test".to_string(), String::new(), radio_tx)
            .await
            .unwrap();
        let (other_tx, mut other_rx) = mpsc::channel(16);
        let _ = handle
            .user_login(id("K1LOC"), "Loc".to_string(), String::new(), other_tx)
            .await
            .unwrap();
        assert_eq!(
            radio_rx.recv().await.as_deref(),
            Some("*** K1LOC (W1AW) has joined the chat\n")
        );

        handle.post(id("N7LEM"), "", "hello".to_string()).await.unwrap();

        assert_eq!(handle.query_local_user_count().await, 2);
        assert_eq!(other_rx.try_recv().as_deref(), Ok("N7LEM: hello\n"));
        assert_eq!(other_rx.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        assert_eq!(radio_rx.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn query_users() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, _rx) = mpsc::channel(16);
        let _ = handle
            .user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), String::new(), tx)
            .await
            .unwrap();

        let users = handle.query_users().await;
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].id, station::Id::parse("N7LEM").unwrap());

        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_chat_link_s_node_that_calls_replaces_the_dialed_circuit_and_is_answered() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, mut accept_rx) = spawn_test_chat(test_config_with_link(), cancel.clone());
        let (_, mut dialed) = accept_rx.recv().await.unwrap();
        assert_eq!(dialed.recv().await, Ok(Received::Data(Bytes::from_static(b"*RTL\r"))));

        let (near, mut far) = urf::circuit::pair(16);
        assert!(handle.answer(&station::Id::parse("VK2DOT").unwrap(), near).await.is_ok());
        assert_eq!(dialed.recv().await, Ok(Received::Closed(urf::circuit::Close::normal())));

        assert_eq!(
            far.recv().await,
            Ok(Received::Data(Bytes::from(format!(
                "[BPQChatServer-unode-{}]\r",
                env!("CARGO_PKG_VERSION")
            ))))
        );
        far.send(Bytes::from_static(b"*RTL\r")).await.unwrap();
        assert_eq!(far.recv().await, Ok(Received::Data(Bytes::from_static(b"OK\r"))));
        assert_eq!(
            far.recv().await,
            Ok(Received::Data(Bytes::from(format!(
                "\x01KW1AW VK2DOT unode-{}\r",
                env!("CARGO_PKG_VERSION")
            ))))
        );
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_known_node_that_is_no_chat_link_is_told_so_and_closed() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, mut accept_rx) = spawn_test_chat(test_config_with_link(), cancel.clone());
        let (_, dialed) = accept_rx.recv().await.unwrap();
        dialed.send(Bytes::from_static(b"OK\r\x01NVK2DOT KB1XYZ \r")).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;

        let (near, mut far) = urf::circuit::pair(16);
        assert!(handle.answer(&station::Id::parse("KB1XYZ").unwrap(), near).await.is_ok());

        assert_eq!(
            far.recv().await,
            Ok(Received::Data(Bytes::from_static(
                b"No chat link to KB1XYZ is configured here; closing.\r"
            )))
        );
        assert_eq!(far.recv().await, Ok(Received::Closed(urf::circuit::Close::normal())));
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_is_no_chat_link_is_handed_back() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config_with_link(), cancel.clone());

        let (near, _far) = urf::circuit::pair(16);
        assert!(handle.answer(&station::Id::parse("G4ABC").unwrap(), near).await.is_err());
        cancel.cancel();
    }

    /// Link task spawns at startup and immediately connects via `Connector::connect`.
    #[tokio::test(start_paused = true)]
    async fn link_task_connects_at_startup() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (_handle, mut accept_rx) = spawn_test_chat(test_config_with_link(), cancel.clone());

        // Link task connects immediately — no timer needed.
        let accepted =
            tokio::time::timeout(std::time::Duration::from_secs(1), accept_rx.recv()).await;
        assert!(accepted.is_ok(), "should receive a connect attempt");
        let (remote, _far) = accepted.unwrap().unwrap();
        assert_eq!(remote, station::Id::parse("VK2DOT").unwrap());

        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_shuts_down() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        cancel.cancel();

        // After cancellation, commands should fail gracefully.
        tokio::task::yield_now().await;
        assert_eq!(handle.query_local_user_count().await, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn user_logout_removes_user() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, _rx) = mpsc::channel(16);
        let (user_id, _) = handle
            .user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), String::new(), tx)
            .await
            .unwrap();

        assert_eq!(handle.query_users().await.len(), 1);

        handle.user_logout(user_id).await;
        // Yield to let the task process the logout.
        tokio::task::yield_now().await;

        assert_eq!(handle.query_users().await.len(), 0);

        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn query_topics() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, _rx) = mpsc::channel(16);
        let _ = handle
            .user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), String::new(), tx)
            .await
            .unwrap();

        assert_eq!(handle.query_topics().await, vec![(Topic::default(), 1)]);

        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn query_history_is_the_latest_lines_newest_first() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());
        let id = |s: &str| station::Id::parse(s).unwrap();
        let mut sessions = Vec::new();
        for call in ["N7LEM", "K1LOC"] {
            let (tx, rx) = mpsc::channel(16);
            sessions.push(rx);
            let _ = handle.user_login(id(call), call.to_string(), String::new(), tx).await.unwrap();
        }
        handle.post(id("N7LEM"), "", "hello".to_string()).await.unwrap();

        let lines = |records: Vec<HistoryRecord>| -> Vec<String> {
            records.into_iter().map(|record| record.formatted).collect()
        };
        assert_eq!(
            lines(handle.query_history(Some(Topic::default()), 2).await),
            ["N7LEM: hello\n", "*** K1LOC (W1AW) has joined the chat\n"]
        );
        assert_eq!(
            lines(handle.query_history(None, 50).await),
            [
                "N7LEM: hello\n",
                "*** K1LOC (W1AW) has joined the chat\n",
                "*** N7LEM (W1AW) has joined the chat\n"
            ]
        );
        assert_eq!(
            lines(handle.query_history(Some(Topic::new("ham")), 50).await),
            Vec::<String>::new()
        );
        cancel.cancel();
    }

    // ================================================================
    // Per-link task tests (z07.5.1.2)
    // ================================================================

    use crate::chat::LinkMessage;

    use crate::chat::Outbound;

    /// Helper: create a test LinkMessage.
    fn test_frame(text: &str) -> LinkMessage {
        let id = |text: &str| station::Id::parse(text).unwrap();
        LinkMessage::Frame(crate::chat::protocol::frame_data(&id("W1AW"), &id("VK2DOT"), text))
    }

    fn test_link_msg(text: &str) -> Outbound {
        Outbound::Message(test_frame(text))
    }

    fn link_task(
        connector: Arc<dyn Connector>,
        cmd_tx: mpsc::Sender<Command>,
        cancel: &tokio_util::sync::CancellationToken,
        force: &Arc<Notify>,
    ) -> LinkTask {
        LinkTask {
            link_id: LinkId(0),
            dst: station::Id::parse("VK2DOT").unwrap(),
            local: station::Id::parse("W1AW").unwrap(),
            connector,
            cmd_tx,
            cancel: cancel.clone(),
            answered: mpsc::channel(1).1,
            force_reconnect: Arc::clone(force),
            backoff: urf::retry::Backoff::doubling(RETRY_BASE, RETRY_CAP),
            looped: urf::retry::Backoff::doubling(LOOPED_FIRST, LOOPED_AT_MOST),
            linked_at: None,
            rng: rand::SeedableRng::seed_from_u64(7),
        }
    }

    fn idle_task(cancel: &tokio_util::sync::CancellationToken, force: &Arc<Notify>) -> LinkTask {
        link_task(test_connector().0, mpsc::channel(1).0, cancel, force)
    }

    fn dials_allowed() -> (mpsc::Sender<Command>, mpsc::Receiver<Command>) {
        let (cmd_tx, mut asked) = mpsc::channel::<Command>(64);
        let (told_tx, told) = mpsc::channel::<Command>(64);
        tokio::spawn(async move {
            while let Some(cmd) = asked.recv().await {
                match cmd {
                    Command::MayDial { reply, .. } => {
                        let _ = reply.send(true);
                    }
                    other => {
                        let _ = told_tx.send(other).await;
                    }
                }
            }
        });
        (cmd_tx, told)
    }

    #[tokio::test(start_paused = true)]
    async fn a_frame_sent_for_a_circuit_that_ended_is_not_sent_on_the_next() {
        let (connector, mut accept_rx) = test_connector();
        let (cmd_tx, mut told) = dials_allowed();
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        tokio::spawn(link_task(connector, cmd_tx, &cancel, &force).run());
        let (_, first) = accept_rx.recv().await.unwrap();
        let Some(Command::LinkTaskUp { outbound: ended, .. }) = told.recv().await else {
            panic!("the task says the first circuit is up");
        };
        first.disconnect();
        let Some(Command::LinkDisconnected { .. }) = told.recv().await else {
            panic!("the task says the first circuit ended");
        };

        let _ = ended.try_send(test_link_msg("stale"));
        tokio::time::advance(std::time::Duration::from_secs(6)).await;
        let (_, mut next) = accept_rx.recv().await.unwrap();
        let Some(Command::LinkTaskUp { outbound, .. }) = told.recv().await else {
            panic!("the task says the next circuit is up");
        };
        outbound.send(test_link_msg("fresh")).await.unwrap();

        assert_eq!(
            next.recv().await,
            Ok(Received::Data(Bytes::from_static(b"\x01DW1AW VK2DOT fresh\r")))
        );
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_that_connects_and_dies_before_it_links_waits_longer_each_time_by_a_seeded_amount()
     {
        let (connector, mut accept_rx) = test_connector();
        let (cmd_tx, _cmd_rx) = dials_allowed();
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        tokio::spawn(link_task(connector, cmd_tx, &cancel, &force).run());

        let mut dialed_at = Vec::new();
        for _ in 0..3 {
            let (_, far) = accept_rx.recv().await.unwrap();
            dialed_at.push(Instant::now());
            far.disconnect();
        }

        let waits: Vec<_> = dialed_at.windows(2).map(|w| w[1] - w[0]).collect();
        assert_eq!(
            waits,
            vec![std::time::Duration::from_millis(5_076), std::time::Duration::from_millis(11_536)]
        );
        cancel.cancel();
    }

    async fn up(told: &mut mpsc::Receiver<Command>) -> mpsc::Sender<Outbound> {
        loop {
            if let Some(Command::LinkTaskUp { outbound, .. }) = told.recv().await {
                return outbound;
            }
        }
    }

    async fn dialed_after_each_loop(dials: usize, up_for: std::time::Duration) -> Vec<u128> {
        let (connector, mut accept_rx) = test_connector();
        let (cmd_tx, mut told) = dials_allowed();
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        tokio::spawn(link_task(connector, cmd_tx, &cancel, &force).run());

        let mut waits = Vec::new();
        let mut circuits = Vec::new();
        let mut closed_at = None;
        for _ in 0..dials {
            let (_, far) = accept_rx.recv().await.unwrap();
            waits.extend(closed_at.map(|at: Instant| at.elapsed().as_millis()));
            circuits.push(far);
            let msg_tx = up(&mut told).await;
            msg_tx.send(Outbound::Linked).await.unwrap();
            tokio::task::yield_now().await;
            tokio::time::advance(up_for).await;
            msg_tx.send(Outbound::Close(Ending::Looped)).await.unwrap();
            closed_at = Some(Instant::now());
        }
        cancel.cancel();
        waits
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_closed_as_a_loop_waits_a_minute_then_twice_as_long_each_time_up_to_ten() {
        let waits = dialed_after_each_loop(6, std::time::Duration::ZERO).await;

        assert_eq!(waits, vec![60_910, 138_426, 257_118, 610_205, 681_750]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_that_stays_up_ten_minutes_starts_its_loop_wait_over() {
        let waits = dialed_after_each_loop(3, std::time::Duration::from_secs(600)).await;

        assert_eq!(waits, vec![60_910, 69_213]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_close_ends_the_circuit_after_what_is_queued_ahead_of_it() {
        let (connector, mut accept_rx) = test_connector();
        let (cmd_tx, mut told) = dials_allowed();
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        tokio::spawn(link_task(connector, cmd_tx, &cancel, &force).run());
        let (_, mut far) = accept_rx.recv().await.unwrap();
        let msg_tx = up(&mut told).await;

        let refused = "Link refused: VK2DOT is already known to W1AW.";
        msg_tx.send(Outbound::Message(LinkMessage::from(refused))).await.unwrap();
        msg_tx.send(Outbound::Close(Ending::Refused)).await.unwrap();
        msg_tx.send(test_link_msg("after")).await.unwrap();

        assert_eq!(
            far.recv().await,
            Ok(Received::Data(Bytes::from_static(
                b"Link refused: VK2DOT is already known to W1AW.\r"
            )))
        );
        assert_eq!(far.recv().await, Ok(Received::Closed(urf::circuit::Close::normal())));
        tokio::time::advance(std::time::Duration::from_secs(6)).await;
        let (redialed, _) = accept_rx.recv().await.unwrap();
        assert_eq!(redialed, station::Id::parse("VK2DOT").unwrap());
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_task_dials_only_when_the_engine_says_it_may() {
        let (connector, mut accept_rx) = test_connector();
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Command>(64);
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        tokio::spawn(link_task(connector, cmd_tx, &cancel, &force).run());

        let Some(Command::MayDial { link_id, reply }) = cmd_rx.recv().await else {
            panic!("the task asks before it dials");
        };
        assert_eq!(link_id, LinkId(0));
        reply.send(false).unwrap();
        tokio::task::yield_now().await;
        assert!(accept_rx.try_recv().is_err());

        tokio::time::advance(std::time::Duration::from_secs(6)).await;
        let Some(Command::MayDial { reply, .. }) = cmd_rx.recv().await else {
            panic!("the task asks again after its backoff");
        };
        reply.send(true).unwrap();
        let (dialed, _far) = accept_rx.recv().await.unwrap();
        assert_eq!(dialed, station::Id::parse("VK2DOT").unwrap());
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn backoff_force_reconnect_wakes_sleep() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        let mut task = idle_task(&cancel, &force);

        // Start backoff on the third retry (20s delay).
        let backoff = tokio::spawn(async move {
            task.back_off(4 * RETRY_BASE).await;
        });

        // Yield to let backoff start and register the notified future.
        tokio::task::yield_now().await;

        // Force reconnect.
        force.notify_waiters();

        // Backoff should return immediately.
        tokio::time::timeout(std::time::Duration::from_secs(1), backoff)
            .await
            .expect("backoff should return on force")
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn bridge_forwards_outgoing() {
        let (msg_tx, mut msg_rx) = mpsc::channel::<Outbound>(16);
        let (mut near, mut far) = urf::circuit::pair(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel::<Command>(16);
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        let mut task = link_task(test_connector().0, cmd_tx, &cancel, &force);

        let bridge = tokio::spawn(async move { task.bridge(&mut near, &mut msg_rx).await });

        // Send a message from engine → bridge → wire.
        msg_tx.send(test_link_msg("hello bridge")).await.unwrap();

        let Received::Data(data) =
            tokio::time::timeout(std::time::Duration::from_secs(1), far.recv())
                .await
                .unwrap()
                .unwrap()
        else {
            panic!("data should arrive at the far end");
        };
        assert_eq!(&data[..], b"\x01DW1AW VK2DOT hello bridge\r");

        cancel.cancel();
        let disconnected = bridge.await.unwrap();
        assert!(matches!(disconnected, super::Ended::Stopped));
    }

    #[tokio::test(start_paused = true)]
    async fn bridge_forwards_incoming() {
        let (mut near, far) = urf::circuit::pair(16);
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Command>(16);
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        let mut task = link_task(test_connector().0, cmd_tx, &cancel, &force);

        let (_msg_tx, mut msg_rx) = mpsc::channel::<Outbound>(16);
        tokio::spawn(async move { task.bridge(&mut near, &mut msg_rx).await });

        // Send a \r-delimited frame from wire → bridge → cmd_tx.
        let frame = test_frame("incoming data");
        let mut encoded = frame.encode();
        encoded.push(b'\r');
        far.send(Bytes::from(encoded)).await.unwrap();

        let cmd = tokio::time::timeout(std::time::Duration::from_secs(1), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match cmd {
            Command::LinkData { link_id, .. } => assert_eq!(link_id, LinkId(0)),
            other => panic!("expected LinkData, got {other:?}"),
        }

        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn bridge_detects_wire_close() {
        let (mut near, far) = urf::circuit::pair(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel::<Command>(16);
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        let mut task = link_task(test_connector().0, cmd_tx, &cancel, &force);

        let (_msg_tx, mut msg_rx) = mpsc::channel::<Outbound>(16);
        let bridge = tokio::spawn(async move { task.bridge(&mut near, &mut msg_rx).await });

        // Disconnect the far end to simulate the wire closing.
        far.disconnect();

        let disconnected =
            tokio::time::timeout(std::time::Duration::from_secs(1), bridge).await.unwrap().unwrap();
        assert!(matches!(disconnected, super::Ended::Dropped));
    }

    /// Full lifecycle test: connect fail → backoff → retry → cancel.
    #[tokio::test(start_paused = true)]
    async fn link_task_connect_fail_retries() {
        let (attempt_tx, mut attempt_rx) = mpsc::channel(16);
        let connector: Arc<dyn Connector> = Arc::new(RefusingConnector { attempt_tx });
        let (cmd_tx, mut cmd_rx) = dials_allowed();
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());

        tokio::spawn(link_task(connector, cmd_tx, &cancel, &force).run());

        // The link task attempts a connect, which is refused.
        let remote = tokio::time::timeout(std::time::Duration::from_secs(1), attempt_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(remote, station::Id::parse("VK2DOT").unwrap());

        // Should receive LinkConnectFailed.
        let cmd = tokio::time::timeout(std::time::Duration::from_secs(1), cmd_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(cmd, Command::LinkConnectFailed { link_id } if link_id == LinkId(0)));

        // Advance past first backoff (5s).
        tokio::time::advance(std::time::Duration::from_secs(6)).await;

        // Should retry — another connect attempt.
        let remote = tokio::time::timeout(std::time::Duration::from_secs(1), attempt_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(remote, station::Id::parse("VK2DOT").unwrap());

        cancel.cancel();
    }

    #[tokio::test]
    async fn dropped_channel_produces_chat_gone() {
        let (tx, rx) = mpsc::channel(1);
        let handle = Handle { cmd_tx: tx, links: Arc::default() };
        drop(rx);
        let err = handle.user_input(UserId(0), "test".to_string()).await.unwrap_err();
        assert!(matches!(err, ChatError::Gone), "expected ChatError::Gone, got: {err:?}");
    }

    #[tokio::test]
    async fn a_handle_whose_chat_task_is_gone_finds_nothing() {
        let (tx, rx) = mpsc::channel(1);
        let handle = Handle { cmd_tx: tx, links: Arc::default() };
        drop(rx);
        assert_eq!(
            (
                handle.query_users().await.len(),
                handle.query_links().await.len(),
                handle.query_topics().await.len(),
                handle.query_history(None, 50).await.len(),
                handle.query_local_user_count().await,
            ),
            (0, 0, 0, 0, 0)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_task_whose_chat_task_is_gone_stops() {
        let (cmd_tx, cmd_rx) = mpsc::channel(1);
        drop(cmd_rx);
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());
        let task = tokio::spawn(link_task(test_connector().0, cmd_tx, &cancel, &force).run());
        tokio::time::timeout(STAYED_UP, task).await.expect("the link task stops").unwrap();
    }

    #[tokio::test]
    async fn chat_error_display() {
        assert_eq!(ChatError::Gone.to_string(), "chat task gone");
    }
}
