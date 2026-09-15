// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Chat system async task.
//!
//! Design: [chat-link-tasks](/docs/design/chat-link-tasks.md)
//!
//! The chat engine runs as an independent async task with a mailbox
//! (`Command`) for incoming commands.  Each configured link gets its
//! own **link task** (`run_link_task`) that owns the full lifecycle:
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

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use tokio::sync::{Notify, mpsc, oneshot};

use crate::chat::{
    Config, Engine, HistoryRecord, LinkId, LinkMessage, LinkState, Node, User, UserId,
};
use crate::types::station;

use crate::core::transport::{ConnectError, Connector};
use crate::protocol::transport::{Adapter, Received};

/// Capacity for the chat command channel.
const CMD_CHANNEL_CAPACITY: usize = 64;

/// Capacity for per-link outbound message channels.
const LINK_MSG_CHANNEL_CAPACITY: usize = 64;

/// Chat timer interval — matches the original 10-second tick.
const TIMER_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// Commands sent to the chat task.
#[derive(Debug)]
pub enum Command {
    /// A local user joins chat.
    UserLogin {
        call: station::Id,
        name: String,
        tx: mpsc::Sender<String>,
        reply: oneshot::Sender<Result<(UserId, String), String>>,
    },
    /// A local user leaves chat.
    UserLogout { user_id: UserId },
    /// A local user sends input (chat message or slash command).
    UserInput { user_id: UserId, line: String, reply: oneshot::Sender<Option<String>> },
    /// Per-link task: connection established.
    LinkTaskUp { link_id: LinkId },
    /// Per-link task: connection dropped.
    LinkDisconnected { link_id: LinkId },
    /// Per-link task: connection attempt failed.
    LinkConnectFailed { link_id: LinkId },
    /// Incoming data from a link task bridge loop.
    LinkData { link_id: LinkId, msg: LinkMessage },
    /// Force all links to reconnect immediately.
    ForceLinks,

    // -- Queries (web UI / status commands) --
    /// Query all chat users.
    QueryUsers { reply: oneshot::Sender<Vec<User>> },
    /// Query chat link states.
    QueryLinks { reply: oneshot::Sender<Vec<LinkInfo>> },
    /// Query known remote nodes.
    QueryNodes { reply: oneshot::Sender<Vec<Node>> },
    /// Query active rooms.
    QueryRooms { reply: oneshot::Sender<Vec<(String, usize)>> },
    /// Query recent history, optionally filtered by topic.
    QueryHistory { topic: Option<String>, limit: usize, reply: oneshot::Sender<Vec<HistoryRecord>> },
    /// Query whether chat is enabled.
    QueryEnabled { reply: oneshot::Sender<bool> },
    /// Query local user count.
    QueryLocalUserCount { reply: oneshot::Sender<usize> },
}

/// Snapshot of a chat link for query responses.
///
/// This is a simplified, owned copy of `Link` state suitable for
/// sending across task boundaries.
#[derive(Debug, Clone)]
pub struct LinkInfo {
    /// Link ID.
    pub id: LinkId,
    /// Config index.
    pub config_index: usize,
    /// Current state.
    pub state: LinkState,
    /// Configured node callsign.
    pub node_id: station::Id,
    /// Configured alias.
    pub alias: String,
    /// Measured RTT in timer ticks (if available).
    pub rtt: Option<u32>,
}

/// Clone-friendly handle for communicating with the chat task.
#[derive(Debug, Clone)]
pub struct Handle {
    cmd_tx: mpsc::Sender<Command>,
}

impl Handle {
    /// Log a user into chat.
    pub async fn user_login(
        &self,
        call: station::Id,
        name: String,
        tx: mpsc::Sender<String>,
    ) -> Result<(UserId, String), ChatError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::UserLogin { call, name, tx, reply: reply_tx })
            .await
            .map_err(|_| ChatError::Gone)?;
        reply_rx.await.map_err(|_| ChatError::Gone)?.map_err(ChatError::Rejected)
    }

    /// Log a user out of chat.
    pub async fn user_logout(&self, user_id: UserId) {
        let _ = self.cmd_tx.send(Command::UserLogout { user_id }).await;
    }

    /// Send user input to chat. Returns optional response text.
    pub async fn user_input(
        &self,
        user_id: UserId,
        line: String,
    ) -> Result<Option<String>, ChatError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::UserInput { user_id, line, reply: reply_tx })
            .await
            .map_err(|_| ChatError::Gone)?;
        reply_rx.await.map_err(|_| ChatError::Gone)
    }

    /// Force all links to reconnect.
    pub async fn force_links(&self) {
        let _ = self.cmd_tx.send(Command::ForceLinks).await;
    }

    /// Query whether chat is enabled.
    pub async fn enabled(&self) -> bool {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryEnabled { reply: reply_tx }).await.is_err() {
            return false;
        }
        reply_rx.await.unwrap_or(false)
    }

    /// Query all chat users.
    pub async fn query_users(&self) -> Vec<User> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryUsers { reply: reply_tx }).await.is_err() {
            return Vec::new();
        }
        reply_rx.await.unwrap_or_default()
    }

    /// Query chat link states.
    pub async fn query_links(&self) -> Vec<LinkInfo> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryLinks { reply: reply_tx }).await.is_err() {
            return Vec::new();
        }
        reply_rx.await.unwrap_or_default()
    }

    /// Query known remote nodes.
    pub async fn query_nodes(&self) -> Vec<Node> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryNodes { reply: reply_tx }).await.is_err() {
            return Vec::new();
        }
        reply_rx.await.unwrap_or_default()
    }

    /// Query active rooms with user counts.
    pub async fn query_rooms(&self) -> Vec<(String, usize)> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryRooms { reply: reply_tx }).await.is_err() {
            return Vec::new();
        }
        reply_rx.await.unwrap_or_default()
    }

    /// Query local user count.
    pub async fn query_local_user_count(&self) -> usize {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.cmd_tx.send(Command::QueryLocalUserCount { reply: reply_tx }).await.is_err() {
            return 0;
        }
        reply_rx.await.unwrap_or(0)
    }

    /// Query recent history, optionally filtered by topic.
    pub async fn query_history(&self, topic: Option<String>, limit: usize) -> Vec<HistoryRecord> {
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
/// [`Handle::user_login`] may also return [`ChatError::Rejected`]
/// when the engine refuses the login (e.g. chat disabled, duplicate).
#[derive(Debug, Clone)]
pub enum ChatError {
    /// The chat task has shut down and is unreachable.
    Gone,
    /// The engine rejected the operation.
    Rejected(String),
}

impl std::fmt::Display for ChatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gone => f.write_str("chat task gone"),
            Self::Rejected(reason) => write!(f, "chat: {reason}"),
        }
    }
}

impl std::error::Error for ChatError {}

/// Spawn the chat task.
///
/// The task owns all link connection logic — it calls the circuit mux
/// handle directly when the engine requests a link connection.
/// No external event loop is needed.
pub fn spawn_chat_task(
    config: Config,
    connector: Arc<dyn Connector>,
    cancel: tokio_util::sync::CancellationToken,
) -> Handle {
    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);

    tokio::spawn(run_chat_task(config, cmd_rx, connector, cmd_tx.clone(), cancel));

    Handle { cmd_tx }
}

/// Main chat task loop.
///
/// Spawns one `run_link_task` per configured link at startup and then
/// acts as a thin command dispatcher.  Link lifecycle (connect, bridge,
/// backoff, retry) is entirely owned by the per-link tasks.
async fn run_chat_task(
    config: Config,
    mut cmd_rx: mpsc::Receiver<Command>,
    connector: Arc<dyn Connector>,
    cmd_tx: mpsc::Sender<Command>,
    cancel: tokio_util::sync::CancellationToken,
) {
    let mut engine = Engine::new(config);
    let mut timer = tokio::time::interval(TIMER_INTERVAL);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // Spawn per-link tasks and collect force-reconnect notifiers.
    let local: station::Id = engine.node_id();
    let mut force_notifiers: Vec<Arc<Notify>> = Vec::new();

    // Drain the engine's initial pending connects (one per configured link).
    for req in engine.take_pending_connects() {
        let (msg_tx, msg_rx) = mpsc::channel::<LinkMessage>(LINK_MSG_CHANNEL_CAPACITY);
        engine.set_link_tx(req.link_id, msg_tx);

        let force = Arc::new(Notify::new());
        force_notifiers.push(Arc::clone(&force));

        let ctx = LinkTaskCtx {
            connector: connector.clone(),
            cmd_tx: cmd_tx.clone(),
            cancel: cancel.clone(),
        };

        tokio::spawn(run_link_task(req.link_id, req.dst, local.clone(), ctx, msg_rx, force));
    }

    loop {
        tokio::select! {
            biased;

            _ = cancel.cancelled() => {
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

/// Default outbox capacity per link task.
const LINK_OUTBOX_CAPACITY: usize = 64;

/// Default message TTL for outbox drain on reconnect.
const LINK_MESSAGE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// Context shared across all link tasks, cloned per link.
struct LinkTaskCtx {
    connector: Arc<dyn Connector>,
    cmd_tx: mpsc::Sender<Command>,
    cancel: tokio_util::sync::CancellationToken,
}

/// Per-link task: owns the full lifecycle of a single chat link.
///
/// Runs a connect/bridge/retry loop.  During disconnection, buffers
/// outbound messages in a local `VecDeque` with bounded capacity and
/// TTL filtering on reconnect.  See `docs/design/chat-link-tasks.md`.
async fn run_link_task(
    link_id: LinkId,
    dst: station::Id,
    local: station::Id,
    ctx: LinkTaskCtx,
    mut msg_rx: mpsc::Receiver<LinkMessage>,
    force_reconnect: Arc<Notify>,
) {
    let mut retry_count: u8 = 0;
    let mut outbox: VecDeque<(Instant, LinkMessage)> = VecDeque::new();

    loop {
        // -- Connect phase --
        let adapter = match connect_link(ctx.connector.as_ref(), link_id, &dst, &local).await {
            Some(adapter) => adapter,
            None => {
                let _ = ctx.cmd_tx.send(Command::LinkConnectFailed { link_id }).await;
                retry_count = retry_count.saturating_add(1);
                backoff_sleep(retry_count, &mut msg_rx, &mut outbox, &ctx.cancel, &force_reconnect)
                    .await;
                if ctx.cancel.is_cancelled() {
                    break;
                }
                continue;
            }
        };

        // -- Connected --
        retry_count = 0;
        let _ = ctx.cmd_tx.send(Command::LinkTaskUp { link_id }).await;

        // Drain outbox: send non-expired messages.
        let now = Instant::now();
        while let Some((ts, msg)) = outbox.pop_front() {
            if now.duration_since(ts) < LINK_MESSAGE_TTL {
                let encoded = Bytes::from(msg.encode());
                if adapter.send(encoded).await.is_err() {
                    break;
                }
            }
        }

        // -- Bridge loop --
        let disconnected =
            bridge_loop(link_id, adapter.as_ref(), &mut msg_rx, &ctx.cmd_tx, &ctx.cancel).await;
        adapter.disconnect();

        let _ = ctx.cmd_tx.send(Command::LinkDisconnected { link_id }).await;

        if !disconnected || ctx.cancel.is_cancelled() {
            break;
        }

        retry_count = retry_count.saturating_add(1);
        backoff_sleep(retry_count, &mut msg_rx, &mut outbox, &ctx.cancel, &force_reconnect).await;
        if ctx.cancel.is_cancelled() {
            break;
        }
    }
}

/// Attempt to connect to the remote chat node.
///
/// Returns the connected adapter on success, `None` on failure.
async fn connect_link(
    connector: &dyn Connector,
    link_id: LinkId,
    dst: &station::Id,
    local: &station::Id,
) -> Option<Arc<dyn Adapter>> {
    match connector
        .connect(crate::core::transport::Endpoint::Netrom { dst: dst.clone(), user: local.clone() })
        .await
    {
        Ok(established) => {
            log::info!("Chat link {link_id:?}: connected to {dst}");
            Some(established.adapter)
        }
        Err(ConnectError::NoBackend) => {
            log::debug!("Chat link {link_id:?}: no protocol backend attached");
            None
        }
        Err(e) => {
            log::warn!("Chat link {link_id:?}: connect to {dst} failed: {e}");
            None
        }
    }
}

/// Bridge loop: forward data bidirectionally until disconnect or cancel.
///
/// Returns `true` if the link disconnected (should retry), `false` if
/// cancelled (should shut down).
async fn bridge_loop(
    link_id: LinkId,
    adapter: &dyn Adapter,
    msg_rx: &mut mpsc::Receiver<LinkMessage>,
    cmd_tx: &mpsc::Sender<Command>,
    cancel: &tokio_util::sync::CancellationToken,
) -> bool {
    let mut reassembly_buf = Vec::new();

    loop {
        tokio::select! {
            biased;

            _ = cancel.cancelled() => return false,

            outgoing = msg_rx.recv() => {
                match outgoing {
                    Some(msg) => {
                        let encoded = Bytes::from(msg.encode());
                        if adapter.send(encoded).await.is_err() {
                            return true; // wire closed
                        }
                    }
                    None => return false, // engine gone
                }
            }

            incoming = adapter.recv() => {
                match incoming {
                    Ok(Received::Data(data)) => {
                        // Reassemble \r-delimited frames.
                        reassembly_buf.extend_from_slice(&data);
                        while let Some(pos) = reassembly_buf.iter().position(|&b| b == b'\r') {
                            let line: Vec<u8> = reassembly_buf.drain(..=pos).collect();
                            let frame_bytes = &line[..line.len() - 1];
                            if let Some(parsed) = LinkMessage::parse(frame_bytes)
                                && cmd_tx.send(Command::LinkData { link_id, msg: parsed }).await.is_err()
                            {
                                return false;
                            }
                        }
                    }
                    Ok(Received::Reset(_) | Received::Closed(_)) | Err(_) => return true,
                }
            }
        }
    }
}

/// Sleep for backoff duration, buffering incoming messages.
///
/// Returns when the backoff expires, force-reconnect is signalled,
/// or the task is cancelled.
async fn backoff_sleep(
    retry_count: u8,
    msg_rx: &mut mpsc::Receiver<LinkMessage>,
    outbox: &mut VecDeque<(Instant, LinkMessage)>,
    cancel: &tokio_util::sync::CancellationToken,
    force_reconnect: &Notify,
) {
    let delay = crate::chat::backoff_delay(retry_count);
    let deadline = tokio::time::Instant::now() + delay;

    loop {
        tokio::select! {
            biased;

            _ = cancel.cancelled() => return,

            _ = force_reconnect.notified() => return,

            _ = tokio::time::sleep_until(deadline) => return,

            msg = msg_rx.recv() => {
                match msg {
                    Some(m) => {
                        if outbox.len() >= LINK_OUTBOX_CAPACITY {
                            outbox.pop_front();
                        }
                        outbox.push_back((Instant::now(), m));
                    }
                    None => return, // engine gone
                }
            }
        }
    }
}

/// Process a single `Command`.
fn handle_command(engine: &mut Engine, force_notifiers: &[Arc<Notify>], cmd: Command) {
    match cmd {
        Command::UserLogin { call, name, tx, reply } => {
            let result = engine.user_login(call, &name, tx).map_err(|e| e.to_string());
            let _ = reply.send(result);
        }

        Command::UserLogout { user_id } => {
            engine.user_logout(user_id);
        }

        Command::UserInput { user_id, line, reply } => {
            let result = engine.user_input(user_id, &line);
            // Also deliver slash-command responses via the user's TX channel,
            // since sessions listen on chat_rx, not the reply oneshot.
            if let Some(ref response) = result
                && let Some(tx) = engine.engine_local_tx(user_id)
            {
                let _ = tx.try_send(response.clone());
            }
            let _ = reply.send(result);
        }

        Command::LinkTaskUp { link_id } => {
            engine.link_connected(link_id);
        }

        Command::LinkDisconnected { link_id } => {
            let _ = engine.link_disconnected(link_id);
        }

        Command::LinkConnectFailed { link_id } => {
            let _ = engine.link_connect_failed(link_id);
        }

        Command::LinkData { link_id, msg } => {
            engine.link_message_received(link_id, msg);
        }

        Command::ForceLinks => {
            // Wake all link tasks from backoff sleep for immediate retry.
            for notify in force_notifiers {
                notify.notify_waiters();
            }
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
                    LinkInfo {
                        id: link.id,
                        config_index: link.config_index,
                        state: link.state,
                        node_id: cfg.id.clone(),
                        alias: cfg.alias.clone(),
                        rtt: link.rtt,
                    }
                })
                .collect();
            let _ = reply.send(links);
        }

        Command::QueryNodes { reply } => {
            let nodes: Vec<Node> = engine.all_nodes().cloned().collect();
            let _ = reply.send(nodes);
        }

        Command::QueryRooms { reply } => {
            let rooms = engine.all_rooms();
            let _ = reply.send(rooms);
        }

        Command::QueryHistory { topic, limit, reply } => {
            let records: Vec<HistoryRecord> =
                engine.recent_history(topic.as_deref(), limit).into_iter().cloned().collect();
            let _ = reply.send(records);
        }

        Command::QueryEnabled { reply } => {
            let _ = reply.send(engine.enabled());
        }

        Command::QueryLocalUserCount { reply } => {
            let _ = reply.send(engine.local_user_count());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::LinkCfg;
    use crate::protocol::transport::ChannelAdapter;

    /// Test connector: every connect() hands the far end of an
    /// in-memory adapter pair to the test.
    struct TestConnector {
        accept_tx: mpsc::Sender<(station::Id, ChannelAdapter)>,
    }

    #[async_trait::async_trait]
    impl Connector for TestConnector {
        async fn connect(
            &self,
            endpoint: crate::core::transport::Endpoint,
        ) -> Result<crate::core::transport::Established, ConnectError> {
            let remote = match endpoint {
                crate::core::transport::Endpoint::Netrom { dst, .. } => dst,
                other => panic!("chat dials NET/ROM circuits, got {other}"),
            };
            let (near, far) = crate::protocol::transport::pair(16);
            self.accept_tx
                .send((remote, far))
                .await
                .map_err(|_| ConnectError::Failed("test accept channel closed".into()))?;
            Ok(crate::core::transport::Established {
                circuit: crate::core::transport::CircuitId(1),
                protocol: crate::core::transport::Protocol::Netrom,
                port: None,
                adapter: Arc::new(near),
            })
        }

        async fn send_ui(
            &self,
            _port: crate::types::port::Num,
            _src: station::Id,
            _dst: station::Id,
            _path: &[station::Id],
            _payload: Bytes,
        ) -> Result<(), ConnectError> {
            Err(ConnectError::NoBackend)
        }

        async fn send_arngll(
            &self,
            _port: crate::types::port::Num,
            _src: crate::types::arngll::Address,
            _dst: crate::types::arngll::Address,
            _relay: Option<crate::types::arngll::Address>,
            _ack: Option<bool>,
            _payload: Bytes,
        ) -> Result<crate::core::transport::Sent, ConnectError> {
            Err(ConnectError::NoBackend)
        }

        fn ports(
            &self,
        ) -> std::collections::BTreeMap<crate::types::port::Num, crate::core::transport::Port>
        {
            std::collections::BTreeMap::new()
        }

        async fn routes(
            &self,
        ) -> Result<crate::types::netrom::routing::Tables, crate::core::transport::ReadError>
        {
            Err(crate::core::transport::ReadError::NoBackend)
        }

        async fn status(
            &self,
        ) -> Result<crate::core::transport::Status, crate::core::transport::ReadError> {
            Err(crate::core::transport::ReadError::NoBackend)
        }

        fn listen(&self, _router: Arc<dyn crate::core::session::Router>) {}
    }

    /// Test connector that refuses every connect, reporting attempts.
    struct RefusingConnector {
        attempt_tx: mpsc::Sender<station::Id>,
    }

    #[async_trait::async_trait]
    impl Connector for RefusingConnector {
        async fn connect(
            &self,
            endpoint: crate::core::transport::Endpoint,
        ) -> Result<crate::core::transport::Established, ConnectError> {
            let remote = match endpoint {
                crate::core::transport::Endpoint::Netrom { dst, .. } => dst,
                other => panic!("chat dials NET/ROM circuits, got {other}"),
            };
            let _ = self.attempt_tx.send(remote.clone()).await;
            Err(ConnectError::Failed(format!("destination not found: {remote}")))
        }

        async fn send_ui(
            &self,
            _port: crate::types::port::Num,
            _src: station::Id,
            _dst: station::Id,
            _path: &[station::Id],
            _payload: Bytes,
        ) -> Result<(), ConnectError> {
            Err(ConnectError::NoBackend)
        }

        async fn send_arngll(
            &self,
            _port: crate::types::port::Num,
            _src: crate::types::arngll::Address,
            _dst: crate::types::arngll::Address,
            _relay: Option<crate::types::arngll::Address>,
            _ack: Option<bool>,
            _payload: Bytes,
        ) -> Result<crate::core::transport::Sent, ConnectError> {
            Err(ConnectError::NoBackend)
        }

        fn ports(
            &self,
        ) -> std::collections::BTreeMap<crate::types::port::Num, crate::core::transport::Port>
        {
            std::collections::BTreeMap::new()
        }

        async fn routes(
            &self,
        ) -> Result<crate::types::netrom::routing::Tables, crate::core::transport::ReadError>
        {
            Err(crate::core::transport::ReadError::NoBackend)
        }

        async fn status(
            &self,
        ) -> Result<crate::core::transport::Status, crate::core::transport::ReadError> {
            Err(crate::core::transport::ReadError::NoBackend)
        }

        fn listen(&self, _router: Arc<dyn crate::core::session::Router>) {}
    }

    fn test_connector() -> (Arc<dyn Connector>, mpsc::Receiver<(station::Id, ChannelAdapter)>) {
        let (accept_tx, accept_rx) = mpsc::channel(16);
        (Arc::new(TestConnector { accept_tx }), accept_rx)
    }

    fn test_config() -> Config {
        Config {
            enabled: true,
            node_id: station::Id::parse("W1AW").unwrap(),
            node_alias: "TEST".to_string(),
            welcome_msg: "Welcome to chat".to_string(),
            links: vec![],
        }
    }

    fn test_config_with_link() -> Config {
        Config {
            enabled: true,
            node_id: station::Id::parse("W1AW").unwrap(),
            node_alias: "TEST".to_string(),
            welcome_msg: "Welcome to chat".to_string(),
            links: vec![LinkCfg {
                id: station::Id::parse("VK2DOT").unwrap(),
                alias: "DOT".to_string(),
            }],
        }
    }

    fn spawn_test_chat(
        config: Config,
        cancel: tokio_util::sync::CancellationToken,
    ) -> (Handle, mpsc::Receiver<(station::Id, ChannelAdapter)>) {
        let (connector, accept_rx) = test_connector();
        let handle = spawn_chat_task(config, connector, cancel);
        (handle, accept_rx)
    }

    #[tokio::test(start_paused = true)]
    async fn handle_returns_welcome() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, _rx) = mpsc::channel(16);
        let result =
            handle.user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), tx).await;
        assert!(result.is_ok());
        let (user_id, welcome) = result.unwrap();
        assert!(welcome.contains("Welcome"));

        cancel.cancel();
        // Ensure cleanup
        let _ = handle.user_logout(user_id).await;
    }

    #[tokio::test(start_paused = true)]
    async fn user_input_returns_response() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, _rx) = mpsc::channel(16);
        let (user_id, _) = handle
            .user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), tx)
            .await
            .unwrap();

        let resp = handle.user_input(user_id, "/N Test User".to_string()).await.unwrap();
        assert!(resp.is_some());

        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn query_users() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, _rx) = mpsc::channel(16);
        let _ = handle
            .user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), tx)
            .await
            .unwrap();

        let users = handle.query_users().await;
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].id, station::Id::parse("N7LEM").unwrap());

        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn query_enabled() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        assert!(handle.enabled().await);
        cancel.cancel();
    }

    /// Link task spawns at startup and immediately connects via mux.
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
        let enabled = handle.enabled().await;
        // May return false because the task is gone.
        let _ = enabled; // Just verify it doesn't panic.
    }

    #[tokio::test(start_paused = true)]
    async fn user_logout_removes_user() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, _rx) = mpsc::channel(16);
        let (user_id, _) = handle
            .user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), tx)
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
    async fn query_rooms() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (handle, _accept_rx) = spawn_test_chat(test_config(), cancel.clone());

        let (tx, _rx) = mpsc::channel(16);
        let _ = handle
            .user_login(station::Id::parse("N7LEM").unwrap(), "Test".to_string(), tx)
            .await
            .unwrap();

        let rooms = handle.query_rooms().await;
        assert!(!rooms.is_empty());

        cancel.cancel();
    }

    // ================================================================
    // Per-link task tests (z07.5.1.2)
    // ================================================================

    use crate::chat::LinkMessage;

    /// Helper: create a test LinkMessage.
    fn test_link_msg(text: &str) -> LinkMessage {
        LinkMessage::Frame(crate::chat::protocol::frame_data("W1AW", "VK2DOT", text))
    }

    #[tokio::test(start_paused = true)]
    async fn backoff_buffers_messages() {
        let (msg_tx, mut msg_rx) = mpsc::channel::<LinkMessage>(16);
        let mut outbox = std::collections::VecDeque::new();
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());

        // Send a message before starting backoff.
        msg_tx.send(test_link_msg("hello")).await.unwrap();

        // Start backoff with retry_count=1 (5s delay).
        let backoff = tokio::spawn({
            let cancel = cancel.clone();
            let force = Arc::clone(&force);
            async move {
                super::backoff_sleep(1, &mut msg_rx, &mut outbox, &cancel, &force).await;
                (msg_rx, outbox)
            }
        });

        // Yield to let backoff start and consume the pending message.
        tokio::task::yield_now().await;

        // Send another message during backoff.
        msg_tx.send(test_link_msg("world")).await.unwrap();
        tokio::task::yield_now().await;

        // Advance past backoff delay.
        tokio::time::advance(std::time::Duration::from_secs(6)).await;

        let (_msg_rx, outbox) = backoff.await.unwrap();
        assert_eq!(outbox.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn backoff_force_reconnect_wakes_sleep() {
        let (_msg_tx, mut msg_rx) = mpsc::channel::<LinkMessage>(16);
        let mut outbox = std::collections::VecDeque::new();
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());

        // Start backoff with retry_count=3 (20s delay).
        let backoff = tokio::spawn({
            let cancel = cancel.clone();
            let force = Arc::clone(&force);
            async move {
                super::backoff_sleep(3, &mut msg_rx, &mut outbox, &cancel, &force).await;
            }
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
    async fn backoff_evicts_oldest_at_capacity() {
        let (msg_tx, mut msg_rx) = mpsc::channel::<LinkMessage>(128);
        let mut outbox = std::collections::VecDeque::new();
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());

        // Fill outbox beyond capacity.
        for i in 0..super::LINK_OUTBOX_CAPACITY + 5 {
            msg_tx.send(test_link_msg(&format!("msg{i}"))).await.unwrap();
        }

        let backoff = tokio::spawn({
            let cancel = cancel.clone();
            let force = Arc::clone(&force);
            async move {
                super::backoff_sleep(1, &mut msg_rx, &mut outbox, &cancel, &force).await;
                outbox
            }
        });

        // Advance past backoff.
        tokio::time::advance(std::time::Duration::from_secs(6)).await;

        let outbox = backoff.await.unwrap();
        assert_eq!(outbox.len(), super::LINK_OUTBOX_CAPACITY);
        // Oldest messages were evicted; newest survive.
        let (_, last_msg) = outbox.back().unwrap();
        let encoded = last_msg.encode();
        let text = String::from_utf8_lossy(&encoded);
        assert!(text.contains(&format!("msg{}", super::LINK_OUTBOX_CAPACITY + 4)));
    }

    #[tokio::test(start_paused = true)]
    async fn bridge_forwards_outgoing() {
        let (msg_tx, mut msg_rx) = mpsc::channel::<LinkMessage>(16);
        let (near, far) = crate::protocol::transport::pair(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel::<Command>(16);
        let cancel = tokio_util::sync::CancellationToken::new();

        let bridge = tokio::spawn({
            let cancel = cancel.clone();
            let cmd_tx = cmd_tx.clone();
            async move { super::bridge_loop(LinkId(0), &near, &mut msg_rx, &cmd_tx, &cancel).await }
        });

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
        let text = String::from_utf8_lossy(&data);
        assert!(text.contains("hello bridge"));

        cancel.cancel();
        let disconnected = bridge.await.unwrap();
        assert!(!disconnected, "cancel should return false");
    }

    #[tokio::test(start_paused = true)]
    async fn bridge_forwards_incoming() {
        let (_msg_tx, mut msg_rx) = mpsc::channel::<LinkMessage>(16);
        let (near, far) = crate::protocol::transport::pair(16);
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Command>(16);
        let cancel = tokio_util::sync::CancellationToken::new();

        tokio::spawn({
            let cancel = cancel.clone();
            let cmd_tx = cmd_tx.clone();
            async move { super::bridge_loop(LinkId(0), &near, &mut msg_rx, &cmd_tx, &cancel).await }
        });

        // Send a \r-delimited frame from wire → bridge → cmd_tx.
        let frame = test_link_msg("incoming data");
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
        let (_msg_tx, mut msg_rx) = mpsc::channel::<LinkMessage>(16);
        let (near, far) = crate::protocol::transport::pair(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel::<Command>(16);
        let cancel = tokio_util::sync::CancellationToken::new();

        let bridge = tokio::spawn({
            let cmd_tx = cmd_tx.clone();
            let cancel = cancel.clone();
            async move { super::bridge_loop(LinkId(0), &near, &mut msg_rx, &cmd_tx, &cancel).await }
        });

        // Disconnect the far end to simulate the wire closing.
        far.disconnect();

        let disconnected =
            tokio::time::timeout(std::time::Duration::from_secs(1), bridge).await.unwrap().unwrap();
        assert!(disconnected, "wire close should return true");
    }

    /// Full lifecycle test: connect fail → backoff → retry → cancel.
    #[tokio::test(start_paused = true)]
    async fn link_task_connect_fail_retries() {
        let (attempt_tx, mut attempt_rx) = mpsc::channel(16);
        let connector: Arc<dyn Connector> = Arc::new(RefusingConnector { attempt_tx });
        let (_msg_tx, msg_rx) = mpsc::channel::<LinkMessage>(16);
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Command>(64);
        let cancel = tokio_util::sync::CancellationToken::new();
        let force = Arc::new(Notify::new());

        let ctx = LinkTaskCtx { connector, cmd_tx, cancel: cancel.clone() };

        tokio::spawn(run_link_task(
            LinkId(0),
            station::Id::parse("VK2DOT").unwrap(),
            station::Id::parse("W1AW").unwrap(),
            ctx,
            msg_rx,
            force,
        ));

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
        let handle = Handle { cmd_tx: tx };
        drop(rx);
        let err = handle.user_input(UserId(0), "test".to_string()).await.unwrap_err();
        assert!(matches!(err, ChatError::Gone), "expected ChatError::Gone, got: {err:?}");
    }

    #[tokio::test]
    async fn chat_error_display() {
        assert_eq!(ChatError::Gone.to_string(), "chat task gone");
        assert_eq!(ChatError::Rejected("chat disabled".into()).to_string(), "chat: chat disabled");
    }
}
