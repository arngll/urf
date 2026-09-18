// SPDX-License-Identifier: MIT

//! Chat engine — owns all chat state and implements the chat protocol.
//!
//! The `Engine` is owned by a chat async task. It handles:
//! - Local user login/logout/input (slash commands + message broadcast)
//! - Link protocol (RTL handshake, state sync, keepalives)
//! - Gossip relay (flood messages to all links except origin)
//! - Duplicate suppression (5-second window, 99-char prefix match)
//! - Message history (last 1440 records)
//!
//! Link IO uses structured [`LinkMessage`] values: the engine sends
//! and receives `Frame` or `Handshake` variants.  The bridge task at
//! the IO boundary handles wire encoding (`\r`-delimited) and reassembly.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use tokio::sync::mpsc;

use crate::apps::command::definitions::{Definitions, Diagnostic, Invocation, ValueType};
use crate::apps::command::eval::{Bound, Reads, Signature};
use crate::chat::message::{Message, MessageBody, Topic};
use crate::chat::protocol::{self, Frame, FrameType, LinkMessage};
use crate::chat::types::*;
use crate::types::station;

/// Version string sent in keepalives and link handshakes.
const VERSION: &str = "noded";

/// Base retry delay for link reconnection.
const RETRY_BASE: std::time::Duration = std::time::Duration::from_secs(5);

/// Maximum retry delay (cap for exponential backoff).
const RETRY_CAP: std::time::Duration = std::time::Duration::from_secs(300);

/// Compute exponential backoff delay: `min(base * 2^(attempt-1), cap)`.
pub fn backoff_delay(retry_count: u8) -> std::time::Duration {
    if retry_count == 0 {
        return std::time::Duration::ZERO;
    }
    let shift = (retry_count - 1).min(31) as u32;
    let secs = RETRY_BASE.as_secs().saturating_mul(1u64 << shift);
    std::time::Duration::from_secs(secs.min(RETRY_CAP.as_secs()))
}

/// Maximum number of history records to keep.
const MAX_HISTORY: usize = 1440;

/// Maximum number of duplicate cache entries.
const MAX_DUP_CACHE: usize = 10;

/// Duplicate cache TTL in seconds.
const DUP_TTL_SECS: u64 = 5;

/// Configuration for the chat system.
#[derive(Debug, Clone)]
pub struct Config {
    pub enabled: bool,
    pub node_id: station::Id,
    pub node_alias: String,
    pub welcome_msg: String,
    pub links: Vec<LinkCfg>,
}

impl Config {
    /// Build from station config and node identity.
    pub fn from_station_config(
        config: &crate::types::station::Config,
        my_id: &station::Id,
    ) -> Self {
        let chat_cfg = config.services.as_ref().and_then(|s| s.chat.as_ref());
        Self {
            enabled: chat_cfg.is_some(),
            node_id: my_id.clone(),
            node_alias: config.node_alias().map_or_else(String::new, ToString::to_string),
            welcome_msg: chat_cfg.map_or_else(String::new, |c| c.welcome.clone()),
            links: chat_cfg
                .map(|c| &c.links)
                .into_iter()
                .flatten()
                .map(|l| LinkCfg { id: l.remote.clone(), alias: l.alias.clone() })
                .collect(),
        }
    }
}

/// Configuration for a single chat link.
#[derive(Debug, Clone)]
pub struct LinkCfg {
    pub id: station::Id,
    pub alias: String,
}

/// Entry in the duplicate suppression cache.
struct DupEntry {
    id: station::Id,
    text_prefix: String,
    time: Instant,
}

/// The chat engine. Owns all chat state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatCommands {
    Topic(String),
    Users,
    Join(String),
    Send(String, String),
    Name(String),
    Qth(String),
    Echo,
    Alert,
    ShowNames,
    Time,
    Known,
    Ports,
    History(String),
    Force,
    Help,
    Bye,
    Quit,
}

const SIGNATURES: &[Signature] = &[
    Signature {
        operation: "topic",
        params: &[Reads::optional("topic", ValueType::Word)],
        quals: &[],
    },
    Signature { operation: "users", params: &[], quals: &[] },
    Signature {
        operation: "join",
        params: &[Reads::optional("room", ValueType::Word)],
        quals: &[],
    },
    Signature {
        operation: "send",
        params: &[
            Reads::required("call", ValueType::Word),
            Reads::required("text", ValueType::Text),
        ],
        quals: &[],
    },
    Signature {
        operation: "name",
        params: &[Reads::optional("name", ValueType::Text)],
        quals: &[],
    },
    Signature { operation: "qth", params: &[Reads::optional("qth", ValueType::Text)], quals: &[] },
    Signature { operation: "echo", params: &[], quals: &[] },
    Signature { operation: "alert", params: &[], quals: &[] },
    Signature { operation: "shownames", params: &[], quals: &[] },
    Signature { operation: "time", params: &[], quals: &[] },
    Signature { operation: "known", params: &[], quals: &[] },
    Signature { operation: "ports", params: &[], quals: &[] },
    Signature {
        operation: "history",
        params: &[Reads::optional("minutes", ValueType::Word)],
        quals: &[],
    },
    Signature { operation: "force", params: &[], quals: &[] },
    Signature { operation: "help", params: &[], quals: &[] },
    Signature { operation: "bye", params: &[], quals: &[] },
    Signature { operation: "quit", params: &[], quals: &[] },
];

const CHAT: &str = include_str!("definitions/chat.kdl");

fn definitions() -> &'static Definitions {
    static PARSED: std::sync::OnceLock<Definitions> = std::sync::OnceLock::new();
    PARSED.get_or_init(|| {
        Definitions::parse(CHAT).expect("the chat definitions are checked by their test")
    })
}

impl Bound for ChatCommands {
    const NAME: &'static str = "ChatCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        let word = |name| bound.word_opt(name).map(Option::unwrap_or_default);
        let text = |name| bound.text_opt(name).map(Option::unwrap_or_default);
        Ok(match operation {
            "topic" => Self::Topic(word("topic")?),
            "users" => Self::Users,
            "join" => Self::Join(word("room")?),
            "send" => Self::Send(bound.word("call")?, bound.text("text")?),
            "name" => Self::Name(text("name")?),
            "qth" => Self::Qth(text("qth")?),
            "echo" => Self::Echo,
            "alert" => Self::Alert,
            "shownames" => Self::ShowNames,
            "time" => Self::Time,
            "known" => Self::Known,
            "ports" => Self::Ports,
            "history" => Self::History(word("minutes")?),
            "force" => Self::Force,
            "help" => Self::Help,
            "bye" => Self::Bye,
            "quit" => Self::Quit,
            other => return Err(Diagnostic::Unknown(other.to_owned())),
        })
    }
}

pub struct Engine {
    config: Config,

    /// All known users, keyed by "CALL@NODE".
    users: HashMap<String, User>,
    /// All known remote nodes, keyed by node callsign.
    nodes: HashMap<String, Node>,
    /// Chat links (parallel to config.links).
    links: Vec<Link>,
    /// Pending connect requests for the task to consume.
    pending: VecDeque<RetryRequest>,

    /// Local user output channels, keyed by UserId.
    local_users: HashMap<UserId, mpsc::Sender<String>>,
    /// Next local user ID.
    next_user_id: u32,

    /// Duplicate suppression cache.
    dup_cache: VecDeque<DupEntry>,
    /// Message history.
    history: VecDeque<HistoryRecord>,

    /// Per-link data TX channels for structured IO.
    link_txs: HashMap<LinkId, mpsc::Sender<LinkMessage>>,

    /// Monitor log ring buffer.
    monitor_log: VecDeque<String>,
}

impl Engine {
    /// Create a new chat engine from configuration.
    pub fn new(config: Config) -> Self {
        let links: Vec<Link> = config
            .links
            .iter()
            .enumerate()
            .map(|(i, _)| Link {
                id: LinkId(i as u32),
                config_index: i,
                life: Life::idle().connecting(),
                last_sent: Instant::now(),
                last_heard: Instant::now(),
                rtt: None,
            })
            .collect();

        // At startup, all configured links should connect immediately.
        let pending: VecDeque<RetryRequest> = config
            .links
            .iter()
            .enumerate()
            .map(|(i, cfg)| RetryRequest {
                link_id: LinkId(i as u32),
                dst: cfg.id.clone(),
                delay: std::time::Duration::ZERO,
            })
            .collect();

        Self {
            config,
            users: HashMap::new(),
            nodes: HashMap::new(),
            links,
            pending,
            local_users: HashMap::new(),
            next_user_id: 1,
            dup_cache: VecDeque::new(),
            history: VecDeque::new(),
            link_txs: HashMap::new(),
            monitor_log: VecDeque::new(),
        }
    }

    /// Whether the chat system is enabled.
    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    /// Our node station ID.
    pub fn node_id(&self) -> station::Id {
        self.config.node_id.clone()
    }

    /// Get the configuration for a specific link by index.
    pub fn link_config(&self, index: usize) -> &LinkCfg {
        &self.config.links[index]
    }

    /// Get a reference to the chat configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Register a link data TX channel for structured IO.
    pub fn set_link_tx(&mut self, link_id: LinkId, tx: mpsc::Sender<LinkMessage>) {
        self.link_txs.insert(link_id, tx);
    }

    /// Remove a link data TX channel.
    pub fn remove_link_tx(&mut self, link_id: LinkId) {
        self.link_txs.remove(&link_id);
    }

    // ========================================================================
    // Local User API
    // ========================================================================

    /// Local user joins chat. Returns (id, welcome_text).
    /// Broadcasts Join to all links.
    pub fn user_login(
        &mut self,
        id: station::Id,
        name: &str,
        tx: mpsc::Sender<String>,
    ) -> Result<(UserId, String), String> {
        let user_id = UserId(self.next_user_id);
        self.next_user_id += 1;

        let node_id = self.config.node_id.clone();
        let user_key = format!("{id}@{node_id}");

        let user = User {
            id: id.clone(),
            name: name.to_string(),
            qth: String::new(),
            node: node_id.clone(),
            topic: Topic::default(),
            room: "Main".to_string(),
            prefs: Preferences::default(),
            time_connected: Instant::now(),
            local: Some(user_id),
        };

        self.users.insert(user_key, user);
        self.local_users.insert(user_id, tx);

        // Broadcast join
        let msg = Message {
            origin: id.clone(),
            node: node_id.clone(),
            topic: Topic::default(),
            body: MessageBody::Join { name: name.to_string(), qth: String::new() },
        };
        self.publish_message(&msg, None);

        // Build welcome text
        let mut welcome = String::new();
        if !self.config.welcome_msg.is_empty() {
            welcome.push_str(&self.config.welcome_msg);
            welcome.push('\n');
        }
        welcome.push_str(&format!("Hello {id}, welcome to {node_id} chat\n"));
        welcome.push_str("Type /H for help\n");

        // Show users in current topic
        let user_list = self.list_users_in_topic(&Topic::default());
        if !user_list.is_empty() {
            welcome.push_str("Users:\n");
            welcome.push_str(&user_list);
        }

        Ok((user_id, welcome))
    }

    /// Local user leaves chat. Broadcasts Leave to all links.
    pub fn user_logout(&mut self, user_id: UserId) {
        // Find the user
        let user_info: Option<(String, station::Id, String, Topic)> = self
            .users
            .iter()
            .find(|(_, u)| u.local == Some(user_id))
            .map(|(k, u)| (k.clone(), u.id.clone(), u.name.clone(), u.topic.clone()));

        if let Some((key, id, name, topic)) = user_info {
            let node_id = self.config.node_id.clone();
            let msg = Message {
                origin: id,
                node: node_id,
                topic,
                body: MessageBody::Leave { name, qth: String::new() },
            };
            self.publish_message(&msg, None);
            self.users.remove(&key);
        }

        self.local_users.remove(&user_id);
    }

    /// Local user sends a line. Returns Some(text) for commands with direct response.
    pub fn user_input(&mut self, user_id: UserId, line: &str) -> Option<String> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }

        // Slash commands
        if line.starts_with('/') {
            return self.process_slash_command(user_id, line);
        }

        // Regular chat message — broadcast to topic
        let (id, node_id, topic) = match self.find_local_user(user_id) {
            Some((_, u)) => (u.id.clone(), u.node.clone(), u.topic.clone()),
            None => return None,
        };

        // Duplicate suppression
        if self.is_duplicate(&id, line) {
            return None;
        }

        let msg = Message {
            origin: id.clone(),
            node: node_id,
            topic,
            body: MessageBody::Text(line.to_string()),
        };

        self.publish_message(&msg, None);

        // Echo to sender if echo enabled
        if let Some((_, user)) = self.find_local_user(user_id)
            && user.prefs.echo
        {
            let _ = self.send_to_local_user(user_id, &msg.format_display());
        }

        None
    }

    // ========================================================================
    // Slash Commands
    // ========================================================================

    fn process_slash_command(&mut self, user_id: UserId, line: &str) -> Option<String> {
        let bound = match definitions().resolve(&line[1..]) {
            Ok(bound) => bound,
            Err(shown) => return Some(format!("{shown}\n")),
        };
        let command = match ChatCommands::bind(&bound.verb.bind, &bound) {
            Ok(command) => command,
            Err(shown) => return Some(format!("{shown}\n")),
        };
        match command {
            ChatCommands::Topic(topic) => Some(self.cmd_topic(user_id, &topic)),
            ChatCommands::Users => Some(self.cmd_users(user_id)),
            ChatCommands::Send(to, text) => Some(self.cmd_send(user_id, &format!("{to} {text}"))),
            ChatCommands::Name(name) => Some(self.cmd_name(user_id, &name)),
            ChatCommands::Qth(qth) => Some(self.cmd_qth(user_id, &qth)),
            ChatCommands::Echo => Some(self.cmd_echo(user_id)),
            ChatCommands::Alert => Some(self.cmd_alert(user_id)),
            ChatCommands::ShowNames => Some(self.cmd_show_names(user_id)),
            ChatCommands::Time => Some(self.cmd_show_time(user_id)),
            ChatCommands::Known => Some(self.cmd_known_nodes()),
            ChatCommands::Ports => Some(self.cmd_ports()),
            ChatCommands::History(minutes) => Some(self.cmd_history(&minutes)),
            ChatCommands::Force => Some(self.cmd_force_links()),
            ChatCommands::Join(room) => Some(self.cmd_join_room(user_id, &room)),
            ChatCommands::Help => Some(self.cmd_help()),
            ChatCommands::Bye | ChatCommands::Quit => None,
        }
    }

    fn cmd_topic(&mut self, user_id: UserId, args: &str) -> String {
        if args.is_empty() {
            // List all active topics
            let mut topics: HashMap<&Topic, usize> = HashMap::new();
            for user in self.users.values() {
                *topics.entry(&user.topic).or_insert(0) += 1;
            }
            let mut out = String::from("Topics:\n");
            for (topic, count) in &topics {
                out.push_str(&format!("  {topic} ({count} users)\n"));
            }
            return out;
        }

        // Change topic
        let old_topic;
        let id;
        let new_topic = Topic::new(args);
        if let Some((_key, user)) = self.find_local_user_mut(user_id) {
            old_topic = user.topic.clone();
            id = user.id.clone();
            user.topic = new_topic.clone();
        } else {
            return "Not connected to chat\n".to_string();
        }

        let node_id = self.config.node_id.clone();
        let msg = Message {
            origin: id.clone(),
            node: node_id,
            topic: old_topic.clone(),
            body: MessageBody::TopicChange { new_topic: new_topic.clone() },
        };
        let display = msg.format_display();

        // Notify old topic users
        if !old_topic.is_default() {
            self.text_tell_topic(&old_topic, &id, &display);
        }

        // Notify new topic users
        self.text_tell_topic(&new_topic, &id, &display);

        // Relay to links
        self.send_to_all_links(None, &Frame::from(&msg));

        // Show users in new topic
        let user_list = self.list_users_in_topic(&new_topic);
        format!("Topic changed to: {args}\n{user_list}")
    }

    fn cmd_users(&self, user_id: UserId) -> String {
        let topic = self.find_local_user(user_id).map(|(_, u)| u.topic.clone()).unwrap_or_default();

        let mut out = format!("Users in topic {topic}:\n");
        out.push_str(&self.list_users_in_topic(&topic));
        out
    }

    fn cmd_send(&mut self, user_id: UserId, args: &str) -> String {
        let parts: Vec<&str> = args.splitn(2, ' ').collect();
        if parts.len() < 2 {
            return "Usage: /S <callsign> <message>\n".to_string();
        }
        let target_id = match station::Id::parse(parts[0]) {
            Ok(id) => id,
            Err(_) => return format!("Invalid callsign: {}\n", parts[0]),
        };
        let text = parts[1];

        let from_id = match self.find_local_user(user_id) {
            Some((_, u)) => u.id.clone(),
            None => return "Not connected to chat\n".to_string(),
        };

        let target_key = self.users.iter().find(|(_, u)| u.id == target_id).map(|(k, _)| k.clone());

        match target_key {
            Some(key) => {
                let node_id = self.config.node_id.clone();
                let msg = Message {
                    origin: from_id,
                    node: node_id.clone(),
                    topic: Topic::default(),
                    body: MessageBody::Private { dst: target_id.clone(), text: text.to_string() },
                };

                let target_user = &self.users[&key];
                if target_user.node == node_id {
                    // Local user — deliver directly
                    if let Some(local) = target_user.local {
                        let _ = self.send_to_local_user(local, &msg.format_display());
                    }
                } else {
                    // Remote user — send via link
                    self.send_to_all_links(None, &Frame::from(&msg));
                }
                format!("Private to {target_id}: {text}\n")
            }
            None => format!("User {target_id} not found\n"),
        }
    }

    fn cmd_name(&mut self, user_id: UserId, args: &str) -> String {
        if args.is_empty() {
            return match self.find_local_user(user_id) {
                Some((_, u)) => format!("Name: {}\n", u.name),
                None => "Not connected to chat\n".to_string(),
            };
        }
        if let Some((_, user)) = self.find_local_user_mut(user_id) {
            user.name = args.to_string();
        }
        format!("Name set to: {args}\n")
    }

    fn cmd_qth(&mut self, user_id: UserId, args: &str) -> String {
        if args.is_empty() {
            return match self.find_local_user(user_id) {
                Some((_, u)) => format!("QTH: {}\n", u.qth),
                None => "Not connected to chat\n".to_string(),
            };
        }
        if let Some((_, user)) = self.find_local_user_mut(user_id) {
            user.qth = args.to_string();
        }
        format!("QTH set to: {args}\n")
    }

    fn cmd_echo(&mut self, user_id: UserId) -> String {
        if let Some((_, user)) = self.find_local_user_mut(user_id) {
            user.prefs.echo = !user.prefs.echo;
            let state = if user.prefs.echo { "ON" } else { "OFF" };
            return format!("Echo: {state}\n");
        }
        "Not connected to chat\n".to_string()
    }

    fn cmd_alert(&mut self, user_id: UserId) -> String {
        if let Some((_, user)) = self.find_local_user_mut(user_id) {
            user.prefs.bells = !user.prefs.bells;
            let state = if user.prefs.bells { "ON" } else { "OFF" };
            return format!("Bells: {state}\n");
        }
        "Not connected to chat\n".to_string()
    }

    fn cmd_show_names(&mut self, user_id: UserId) -> String {
        if let Some((_, user)) = self.find_local_user_mut(user_id) {
            user.prefs.names = !user.prefs.names;
            let state = if user.prefs.names { "ON" } else { "OFF" };
            return format!("Show Names: {state}\n");
        }
        "Not connected to chat\n".to_string()
    }

    fn cmd_show_time(&mut self, user_id: UserId) -> String {
        if let Some((_, user)) = self.find_local_user_mut(user_id) {
            user.prefs.times = !user.prefs.times;
            let state = if user.prefs.times { "ON" } else { "OFF" };
            return format!("Show Time: {state}\n");
        }
        "Not connected to chat\n".to_string()
    }

    fn cmd_known_nodes(&self) -> String {
        let mut out = String::from("Known nodes:\n");
        // Our node
        out.push_str(&format!("  {} ({}) *local*\n", self.config.node_id, self.config.node_alias));
        for node in self.nodes.values() {
            let ver = node.version.as_deref().unwrap_or("?");
            out.push_str(&format!("  {} ({}) v{}\n", node.id, node.alias, ver));
        }
        out
    }

    fn cmd_ports(&self) -> String {
        let mut out = String::from("Chat links:\n");
        if self.links.is_empty() {
            out.push_str("  (none configured)\n");
            return out;
        }
        for link in &self.links {
            let cfg = &self.config.links[link.config_index];
            let state_str = link.life.name();
            out.push_str(&format!("  {} ({}) — {}\n", cfg.id, cfg.alias, state_str));
        }
        out
    }

    fn cmd_history(&self, args: &str) -> String {
        let minutes: usize = args.parse().unwrap_or(5);
        let cutoff = Instant::now() - std::time::Duration::from_secs(minutes as u64 * 60);

        let mut out = format!("History (last {minutes} min):\n");
        let mut count = 0;
        for record in &self.history {
            if record.time >= cutoff {
                out.push_str(&record.formatted);
                count += 1;
            }
        }
        if count == 0 {
            out.push_str("  (no messages)\n");
        }
        out
    }

    pub fn cmd_force_links(&mut self) -> String {
        for link in &mut self.links {
            if link.life.is_idle() {
                let dst = self.config.links[link.config_index].id.clone();
                link.life = Life::idle().connecting();
                self.pending.push_back(RetryRequest {
                    link_id: link.id,
                    dst,
                    delay: std::time::Duration::ZERO,
                });
            }
        }
        "Link reconnect forced\n".to_string()
    }

    fn cmd_join_room(&mut self, user_id: UserId, args: &str) -> String {
        if args.is_empty() {
            // List rooms
            let mut rooms: HashMap<&str, usize> = HashMap::new();
            for user in self.users.values() {
                let room = if user.room.is_empty() { "Main" } else { &user.room };
                *rooms.entry(room).or_insert(0) += 1;
            }
            let mut out = String::from("Rooms:\n");
            for (room, count) in &rooms {
                out.push_str(&format!("  {room} ({count} users)\n"));
            }
            return out;
        }

        let room_name = args.to_string();
        let id;
        let old_room;
        if let Some((_key, user)) = self.find_local_user_mut(user_id) {
            old_room = user.room.clone();
            id = user.id.clone();
            user.room = room_name.clone();
        } else {
            return "Not connected to chat\n".to_string();
        }

        // Notify old room
        if old_room != room_name {
            let msg = format!("*** {id} has left room {old_room}\n");
            self.text_tell_room(&old_room, &id, &msg);
        }

        // Notify new room
        let msg = format!("*** {id} has joined room {room_name}\n");
        self.text_tell_room(&room_name, &id, &msg);

        format!("Joined room: {room_name}\n")
    }

    fn cmd_help(&self) -> String {
        let mut out = String::from("Chat commands:\n");
        for entry in definitions().help() {
            out.push_str(&format!("  /{:<12} {}\n", entry.command, entry.description));
        }
        out
    }

    // ========================================================================
    // Link Protocol API
    // ========================================================================

    /// Process a structured message received from a link.
    ///
    /// The bridge task handles `\r`-delimited reassembly and parsing;
    /// the engine receives pre-parsed [`LinkMessage`] values.
    pub fn link_message_received(&mut self, link_id: LinkId, msg: LinkMessage) {
        match msg {
            LinkMessage::Handshake(ref text) if text == "*RTL" => {
                self.handle_rtl(link_id);
            }
            LinkMessage::Handshake(ref text) if text == "OK" => {
                self.handle_ok(link_id);
            }
            LinkMessage::Handshake(_) => {
                // Unknown handshake text — ignore.
            }
            LinkMessage::Frame(frame) => {
                self.process_control_frame(link_id, frame);
            }
        }
    }

    /// Link's L4 session connected (outgoing). Send *RTL handshake.
    pub fn link_connected(&mut self, link_id: LinkId) {
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = link.life.session_up();
            link.last_heard = Instant::now();

            // Send *RTL handshake
            self.send_handshake_to_link(link_id, "*RTL");

            if let Some(link) = self.find_link_mut(link_id) {
                link.life = link.life.session_up();
            }
        }
    }

    /// Link's L4 session disconnected. Clean up remote users/nodes from this link.
    ///
    /// Returns a [`RetryRequest`] with exponential backoff delay so the
    /// caller can schedule a reconnection without polling.
    pub fn link_disconnected(&mut self, link_id: LinkId) -> Option<RetryRequest> {
        let link_cfg_id =
            self.find_link(link_id).map(|l| self.config.links[l.config_index].id.clone());

        if let Some(cfg_id) = link_cfg_id {
            let cfg_id_str = cfg_id.to_string();

            // Remove remote users that came through this node
            let to_remove: Vec<String> = self
                .users
                .iter()
                .filter(|(_, u)| u.node == cfg_id)
                .map(|(k, _)| k.clone())
                .collect();

            for key in &to_remove {
                let id = self.users[key].id.clone();
                let msg = format!("*** {id} has left (link lost)\n");
                let topic = self.users[key].topic.clone();
                self.text_tell_topic(&topic, &id, &msg);
                self.users.remove(key);
            }

            // Remove remote node
            self.nodes.remove(&cfg_id_str);

            // Broadcast unlink to other links
            let node_str = self.config.node_id.to_string();
            let frame = protocol::frame_node_unlink(&node_str, &cfg_id_str);
            self.send_to_all_links(Some(link_id), &frame);
        }

        // Reset link state and compute backoff.
        let retry = if let Some(idx) = self.links.iter().position(|l| l.id == link_id) {
            let link = &mut self.links[idx];
            link.life = link.life.lost();
            let delay = backoff_delay(link.life.tries());
            let dst = self.config.links[link.config_index].id.clone();
            Some(RetryRequest { link_id, dst, delay })
        } else {
            None
        };

        self.link_txs.remove(&link_id);
        retry
    }

    /// Process incoming *RTL handshake from a link.
    fn handle_rtl(&mut self, link_id: LinkId) {
        self.send_handshake_to_link(link_id, "OK");
        let greeted = self.find_link(link_id).is_some_and(|link| link.life.has_greeted());
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = link.life.answered();
            link.last_heard = Instant::now();
        }

        if !greeted {
            self.send_handshake_to_link(link_id, "*RTL");
        }

        // Exchange state
        self.state_tell(link_id);

        let (cfg_id, cfg_alias) = self
            .find_link(link_id)
            .map(|l| {
                let cfg = &self.config.links[l.config_index];
                (cfg.id.clone(), cfg.alias.clone())
            })
            .unwrap_or_else(|| (self.config.node_id.clone(), String::new()));
        let cfg_id_str = cfg_id.to_string();

        // Add remote node
        self.nodes.insert(
            cfg_id_str.clone(),
            Node {
                id: cfg_id.clone(),
                alias: cfg_alias.clone(),
                version: None,
                links_reporting: 1,
            },
        );

        // Broadcast link notification to other links
        let node_str = self.config.node_id.to_string();
        let frame = protocol::frame_node_link(&node_str, &cfg_id_str, &cfg_alias, VERSION);
        self.send_to_all_links(Some(link_id), &frame);

        log::info!("Chat: linked to {cfg_id}");
    }

    /// Process OK response to our *RTL. Transition to Linked.
    fn handle_ok(&mut self, link_id: LinkId) {
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = link.life.answered();
            link.last_heard = Instant::now();
        }

        // Exchange state
        self.state_tell(link_id);

        let (cfg_id, cfg_alias) = self
            .find_link(link_id)
            .map(|l| {
                let cfg = &self.config.links[l.config_index];
                (cfg.id.clone(), cfg.alias.clone())
            })
            .unwrap_or_else(|| (self.config.node_id.clone(), String::new()));
        let cfg_id_str = cfg_id.to_string();

        // Add remote node
        self.nodes.insert(
            cfg_id_str.clone(),
            Node {
                id: cfg_id.clone(),
                alias: cfg_alias.clone(),
                version: None,
                links_reporting: 1,
            },
        );

        // Broadcast link notification
        let node_str = self.config.node_id.to_string();
        let frame = protocol::frame_node_link(&node_str, &cfg_id_str, &cfg_alias, VERSION);
        self.send_to_all_links(Some(link_id), &frame);

        log::info!("Chat: linked to {cfg_id} (OK received)");
    }

    // ========================================================================
    // Gossip Relay — process_control_frame
    // ========================================================================

    fn process_control_frame(&mut self, origin_link: LinkId, frame: Frame) {
        // Loop prevention: ignore frames where node == our_node
        let node_str = self.config.node_id.to_string();
        if frame.node.eq_ignore_ascii_case(&node_str) {
            return;
        }

        match frame.frame_type {
            FrameType::Data => self.handle_data_frame(origin_link, &frame),
            FrameType::Join => self.handle_join_frame(origin_link, &frame),
            FrameType::Leave => self.handle_leave_frame(origin_link, &frame),
            FrameType::Topic => self.handle_topic_frame(origin_link, &frame),
            FrameType::Send => self.handle_send_frame(origin_link, &frame),
            FrameType::NodeLink => self.handle_node_link_frame(origin_link, &frame),
            FrameType::NodeUnlink => self.handle_node_unlink_frame(origin_link, &frame),
            FrameType::Keepalive => self.handle_keepalive_frame(origin_link, &frame),
            FrameType::Poll => self.handle_poll_frame(origin_link, &frame),
            FrameType::PollResp => self.handle_poll_resp_frame(origin_link, &frame),
            FrameType::UserInfo => self.handle_user_info_frame(origin_link, &frame),
        }
    }

    fn handle_data_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if let Some(mut msg) = Message::parse(frame) {
            // Resolve the user's current topic from our local state.
            let user_key = format!("{}@{}", msg.origin, msg.node);
            msg.topic = self.users.get(&user_key).map(|u| u.topic.clone()).unwrap_or_default();

            self.publish_message(&msg, Some(origin_link));
        }
    }

    fn handle_join_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };
        let MessageBody::Join { ref name, ref qth } = msg.body else { return };

        let user_key = format!("{}@{}", msg.origin, msg.node);
        self.users.insert(
            user_key,
            User {
                id: msg.origin.clone(),
                name: name.to_string(),
                qth: qth.to_string(),
                node: msg.node.clone(),
                topic: Topic::default(),
                room: "Main".to_string(),
                prefs: Preferences::default(),
                time_connected: Instant::now(),
                local: None,
            },
        );

        self.publish_message(&msg, Some(origin_link));
    }

    fn handle_leave_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };

        let user_key = format!("{}@{}", msg.origin, msg.node);
        let topic = self.users.get(&user_key).map(|u| u.topic.clone()).unwrap_or_default();

        // Use the user's current topic for delivery.
        let msg = Message { topic, ..msg };
        self.publish_message(&msg, Some(origin_link));

        self.users.remove(&user_key);
    }

    fn handle_topic_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };
        let MessageBody::TopicChange { ref new_topic } = msg.body else { return };

        let user_key = format!("{}@{}", msg.origin, msg.node);
        if let Some(user) = self.users.get_mut(&user_key) {
            let old_topic = std::mem::replace(&mut user.topic, new_topic.clone());
            let display = msg.format_display();
            // Notify both old and new topics.
            self.text_tell_topic(&old_topic, &msg.origin, &display);
            self.text_tell_topic(new_topic, &msg.origin, &display);
        }

        // Relay frame to other links.
        self.send_to_all_links(Some(origin_link), frame);
    }

    fn handle_send_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if frame.fields.len() < 3 {
            return;
        }
        let from = &frame.fields[0];
        let to = &frame.fields[1];
        let text = frame.fields[2..].join(" ");

        // Check if target is a local user
        let target_id = station::Id::parse(to).ok();
        let local_target = target_id.and_then(|tid| {
            self.users
                .iter()
                .find(|(_, u)| u.id == tid && u.node == self.config.node_id)
                .and_then(|(_, u)| u.local)
        });

        if let Some(local) = local_target {
            let msg = format!("*** Private from {from}: {text}\n");
            let _ = self.send_to_local_user(local, &msg);
        } else {
            // Relay to other links
            self.send_to_all_links(Some(origin_link), frame);
        }
    }

    fn handle_node_link_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if frame.fields.is_empty() {
            return;
        }
        let remote_node_str = &frame.fields[0];
        let alias = frame.fields.get(1).map(|s| s.as_str()).unwrap_or("");
        let version = frame.fields.get(2).map(|s| s.to_string());

        let Ok(remote_id) = station::Id::parse(remote_node_str) else { return };

        self.nodes
            .entry(remote_node_str.to_string())
            .and_modify(|n| {
                n.links_reporting += 1;
                if let Some(ref v) = version {
                    n.version = Some(v.clone());
                }
            })
            .or_insert(Node {
                id: remote_id,
                alias: alias.to_string(),
                version,
                links_reporting: 1,
            });

        // Relay
        self.send_to_all_links(Some(origin_link), frame);
    }

    fn handle_node_unlink_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if frame.fields.is_empty() {
            return;
        }
        let remote_node = &frame.fields[0];

        if let Some(node) = self.nodes.get_mut(remote_node) {
            node.links_reporting = node.links_reporting.saturating_sub(1);
            if node.links_reporting == 0 {
                self.nodes.remove(remote_node);
            }
        }

        // Remove users from that node
        let remote_id = station::Id::parse(remote_node).ok();
        let to_remove: Vec<String> = self
            .users
            .iter()
            .filter(|(_, u)| remote_id.as_ref().is_some_and(|rid| u.node == *rid))
            .map(|(k, _)| k.clone())
            .collect();
        for key in &to_remove {
            let id = self.users[key].id.clone();
            let topic = self.users[key].topic.clone();
            let msg = format!("*** {id} has left (node unlinked)\n");
            self.text_tell_topic(&topic, &id, &msg);
            self.users.remove(key);
        }

        // Relay
        self.send_to_all_links(Some(origin_link), frame);
    }

    fn handle_keepalive_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if let Some(link) = self.find_link_mut(origin_link) {
            link.last_heard = Instant::now();
        }

        // Update version if provided
        if frame.fields.len() >= 2 {
            let remote_node = &frame.fields[0];
            let version = &frame.fields[1];
            if let Some(node) = self.nodes.get_mut(remote_node) {
                node.version = Some(version.to_string());
            }
        }

        // Send poll response
        let node_str = self.config.node_id.to_string();
        let resp = protocol::frame_poll_resp(&node_str, &frame.node);
        self.send_to_link(origin_link, &resp);
    }

    fn handle_poll_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if let Some(link) = self.find_link_mut(origin_link) {
            link.last_heard = Instant::now();
        }

        let node_str = self.config.node_id.to_string();
        let resp = protocol::frame_poll_resp(&node_str, &frame.node);
        self.send_to_link(origin_link, &resp);
    }

    fn handle_poll_resp_frame(&mut self, origin_link: LinkId, _frame: &Frame) {
        if let Some(link) = self.find_link_mut(origin_link) {
            link.last_heard = Instant::now();
        }
    }

    fn handle_user_info_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if frame.fields.len() < 3 {
            return;
        }
        let call = &frame.fields[0];
        let name = &frame.fields[1];
        let qth = &frame.fields[2];

        let user_key = format!("{}@{}", call, frame.node);
        if let Some(user) = self.users.get_mut(&user_key) {
            user.name = name.to_string();
            user.qth = qth.to_string();
        }

        // Relay
        self.send_to_all_links(Some(origin_link), frame);
    }

    // ========================================================================
    // State Sync
    // ========================================================================

    /// On new link establishment, send full state to the new link.
    fn state_tell(&mut self, link_id: LinkId) {
        let node_str = self.config.node_id.to_string();

        // Send id_link for each known node
        for (_, node) in self.nodes.clone() {
            let node_id_str = node.id.to_string();
            let frame = protocol::frame_node_link(
                &node_str,
                &node_id_str,
                &node.alias,
                node.version.as_deref().unwrap_or(""),
            );
            self.send_to_link(link_id, &frame);
        }

        // Send id_join + id_topic for each known user
        for (_, user) in self.users.clone() {
            let user_node_str = user.node.to_string();
            let user_id_str = user.id.to_string();
            let frame = protocol::frame_join(&user_node_str, &user_id_str, &user.name, &user.qth);
            self.send_to_link(link_id, &frame);

            if !user.topic.is_default() {
                let frame =
                    protocol::frame_topic(&user_node_str, &user_id_str, user.topic.as_str());
                self.send_to_link(link_id, &frame);
            }
        }
    }

    // ========================================================================
    // Timer
    // ========================================================================

    /// Called every ~10 seconds by the chat task.
    ///
    /// Sends keepalives to all linked nodes.  Link reconnection is
    /// event-driven via [`RetryRequest`] — not polled here.
    pub fn timer_tick(&mut self) {
        self.send_keepalives();
    }

    /// Send keepalives to all linked nodes.
    fn send_keepalives(&mut self) {
        let our_node = self.config.node_id.to_string();
        let linked: Vec<(LinkId, usize)> = self
            .links
            .iter()
            .filter(|l| l.life.is_linked())
            .map(|l| (l.id, l.config_index))
            .collect();
        for (link_id, config_index) in linked {
            let cfg = &self.config.links[config_index];
            let cfg_id_str = cfg.id.to_string();
            let frame = protocol::frame_keepalive(&our_node, &cfg_id_str, VERSION);
            self.send_to_link(link_id, &frame);
        }
    }

    // ========================================================================
    // Duplicate Suppression
    // ========================================================================

    fn is_duplicate(&mut self, id: &station::Id, text: &str) -> bool {
        let now = Instant::now();

        // Evict old entries
        while let Some(front) = self.dup_cache.front() {
            if now.duration_since(front.time).as_secs() > DUP_TTL_SECS {
                self.dup_cache.pop_front();
            } else {
                break;
            }
        }

        let prefix: String = text.chars().take(99).collect();

        // Check for match
        for entry in &self.dup_cache {
            if entry.id == *id && entry.text_prefix == prefix {
                return true;
            }
        }

        // Insert
        if self.dup_cache.len() >= MAX_DUP_CACHE {
            self.dup_cache.pop_front();
        }
        self.dup_cache.push_back(DupEntry { id: id.clone(), text_prefix: prefix, time: now });

        false
    }

    // ========================================================================
    // Internal Helpers
    // ========================================================================

    /// Broadcast a semantic [`Message`] to the chat system.
    ///
    /// This is the central delivery point: the message is formatted and
    /// sent to local users in the message's topic, recorded in history,
    /// and relayed as a wire frame to all links (except `exclude_link`).
    fn publish_message(&mut self, msg: &Message, exclude_link: Option<LinkId>) {
        let display = msg.format_display();
        self.text_tell_topic(&msg.topic, &msg.origin, &display);
        self.add_history(&msg.topic, &display);
        self.send_to_all_links(exclude_link, &Frame::from(msg));
    }

    fn find_local_user(&self, user_id: UserId) -> Option<(&String, &User)> {
        self.users.iter().find(|(_, u)| u.local == Some(user_id))
    }

    fn find_local_user_mut(&mut self, user_id: UserId) -> Option<(String, &mut User)> {
        self.users.iter_mut().find(|(_, u)| u.local == Some(user_id)).map(|(k, u)| (k.clone(), u))
    }

    fn find_link(&self, link_id: LinkId) -> Option<&Link> {
        self.links.iter().find(|l| l.id == link_id)
    }

    fn find_link_mut(&mut self, link_id: LinkId) -> Option<&mut Link> {
        self.links.iter_mut().find(|l| l.id == link_id)
    }

    /// Send a structured frame to a specific link.
    fn send_to_link(&mut self, link_id: LinkId, frame: &Frame) {
        self.send_link_message(link_id, LinkMessage::Frame(frame.clone()));
    }

    /// Send a handshake string to a specific link.
    fn send_handshake_to_link(&mut self, link_id: LinkId, text: &str) {
        self.send_link_message(link_id, LinkMessage::Handshake(text.to_string()));
    }

    /// Send a `LinkMessage` to a specific link.
    fn send_link_message(&mut self, link_id: LinkId, msg: LinkMessage) {
        if let Some(tx) = self.link_txs.get(&link_id)
            && tx.try_send(msg).is_err()
        {
            log::warn!("Chat link {link_id:?}: send buffer full or closed");
        }
    }

    /// Broadcast a frame to all linked links, excluding the origin.
    fn send_to_all_links(&mut self, exclude: Option<LinkId>, frame: &Frame) {
        let msg = LinkMessage::Frame(frame.clone());
        let link_ids: Vec<LinkId> = self
            .links
            .iter()
            .filter(|l| l.life.is_linked() && Some(l.id) != exclude)
            .map(|l| l.id)
            .collect();
        for link_id in link_ids {
            self.send_link_message(link_id, msg.clone());
        }
    }

    /// Send text to all local users in the given topic, excluding `exclude`.
    fn text_tell_topic(&self, topic: &Topic, exclude: &station::Id, text: &str) {
        for user in self.users.values() {
            if user.topic == *topic
                && user.node == self.config.node_id
                && user.id != *exclude
                && let Some(local) = user.local
            {
                let _ = self.send_to_local_user(local, text);
            }
        }
    }

    /// Send text to all local users in the given room, excluding `exclude`.
    fn text_tell_room(&self, room: &str, exclude: &station::Id, text: &str) {
        for user in self.users.values() {
            if user.room == room
                && user.node == self.config.node_id
                && user.id != *exclude
                && let Some(local) = user.local
            {
                let _ = self.send_to_local_user(local, text);
            }
        }
    }

    /// Send text to a local user by UserId.
    fn send_to_local_user(&self, user_id: UserId, text: &str) -> Result<(), ()> {
        if let Some(tx) = self.local_users.get(&user_id) {
            tx.try_send(text.to_string()).map_err(|_| ())
        } else {
            Err(())
        }
    }

    /// List users in a given topic.
    fn list_users_in_topic(&self, topic: &Topic) -> String {
        let mut out = String::new();
        for user in self.users.values() {
            if user.topic == *topic {
                let node_info = if user.node == self.config.node_id {
                    String::new()
                } else {
                    format!(" @ {}", user.node)
                };
                out.push_str(&format!("  {}{}\n", user.id, node_info));
            }
        }
        out
    }

    /// Add a record to the message history.
    fn add_history(&mut self, topic: &Topic, formatted: &str) {
        if self.history.len() >= MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(HistoryRecord {
            time: Instant::now(),
            topic: topic.clone(),
            formatted: formatted.to_string(),
        });
    }

    /// Get a reference to a local user's output channel.
    pub fn engine_local_tx(&self, user_id: UserId) -> Option<&mpsc::Sender<String>> {
        self.local_users.get(&user_id)
    }

    /// Mark a link connection as failed.
    ///
    /// Returns a [`RetryRequest`] with exponential backoff delay so the
    /// caller can schedule a retry without polling.
    pub fn link_connect_failed(&mut self, link_id: LinkId) -> Option<RetryRequest> {
        let retry = if let Some(idx) = self.links.iter().position(|l| l.id == link_id) {
            let link = &mut self.links[idx];
            link.life = link.life.lost();
            let delay = backoff_delay(link.life.tries());

            let dst = self.config.links[link.config_index].id.clone();
            Some(RetryRequest { link_id, dst, delay })
        } else {
            None
        };
        self.link_txs.remove(&link_id);
        retry
    }

    /// Drain pending connect requests for the task to schedule.
    pub fn take_pending_connects(&mut self) -> VecDeque<RetryRequest> {
        std::mem::take(&mut self.pending)
    }

    /// View pending connect requests without consuming them.
    pub fn pending_connects(&self) -> &VecDeque<RetryRequest> {
        &self.pending
    }

    // -- Status accessors for web UI --

    /// Iterate all known users (local and remote).
    pub fn all_users(&self) -> impl Iterator<Item = &User> {
        self.users.values()
    }

    /// Number of local users currently connected.
    pub fn local_user_count(&self) -> usize {
        self.local_users.len()
    }

    /// Iterate all chat links with their state.
    pub fn all_links(&self) -> &[Link] {
        &self.links
    }

    /// Iterate all known remote nodes.
    pub fn all_nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// Get all rooms currently in use. Returns a list of (room_name, user_count) pairs.
    pub fn all_rooms(&self) -> Vec<(String, usize)> {
        let mut rooms: HashMap<String, usize> = HashMap::new();
        for user in self.users.values() {
            let room = if user.room.is_empty() { "Main" } else { &user.room };
            *rooms.entry(room.to_string()).or_insert(0) += 1;
        }
        let mut result: Vec<(String, usize)> = rooms.into_iter().collect();
        result.sort_by(|a, b| a.0.cmp(&b.0));
        result
    }

    /// Get recent history records, optionally filtered by topic.
    pub fn recent_history(&self, topic_filter: Option<&str>, limit: usize) -> Vec<&HistoryRecord> {
        self.history
            .iter()
            .rev()
            .filter(|h| match topic_filter {
                Some(topic) => h.topic == topic,
                None => true,
            })
            .take(limit)
            .collect()
    }

    // ========================================================================
    // Monitor Log
    // ========================================================================

    /// Add a line to the monitor log.
    pub fn add_monitor_line(&mut self, line: String) {
        self.monitor_log.push_back(line);
        if self.monitor_log.len() > 200 {
            self.monitor_log.pop_front();
        }
    }

    /// Get recent monitor log lines.
    pub fn get_monitor_lines(&self) -> Vec<&str> {
        self.monitor_log.iter().map(|s| s.as_str()).collect()
    }

    // ========================================================================
    // History Persistence
    // ========================================================================

    /// Serialize chat history to JSON for persistence.
    pub fn save_history_json(&self) -> String {
        let records: Vec<(String, String)> = self
            .history
            .iter()
            .map(|h| (h.topic.as_str().to_string(), h.formatted.clone()))
            .collect();
        serde_json::to_string(&records).unwrap_or_default()
    }

    /// Load chat history from JSON (called at startup).
    pub fn load_history_json(&mut self, json: &str) {
        if let Ok(records) = serde_json::from_str::<Vec<(String, String)>>(json) {
            self.history.clear();
            for (topic, formatted) in records {
                self.history.push_back(HistoryRecord {
                    time: Instant::now(),
                    topic: Topic::new(topic),
                    formatted,
                });
            }
        }
    }

    // ========================================================================
    // Connect Scripts
    // ========================================================================

    /// Execute a connect script for a link after successful RTL handshake.
    pub fn execute_connect_script(&mut self, link_id: LinkId, script_lines: &[String]) {
        for line in script_lines {
            self.send_handshake_to_link(link_id, line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> Config {
        Config {
            enabled: true,
            node_id: station::Id::parse("N7LEM").unwrap(),
            node_alias: "TEST".to_string(),
            welcome_msg: "Welcome!".to_string(),
            links: vec![],
        }
    }

    fn test_config_with_link() -> Config {
        Config {
            enabled: true,
            node_id: station::Id::parse("N7LEM").unwrap(),
            node_alias: "TEST".to_string(),
            welcome_msg: "Welcome!".to_string(),
            links: vec![LinkCfg {
                id: station::Id::parse("VK2DOT").unwrap(),
                alias: "RAZOR".to_string(),
            }],
        }
    }

    #[test]
    fn engine_enabled() {
        let engine = Engine::new(test_config());
        assert!(engine.enabled());
    }

    #[test]
    fn engine_disabled() {
        let mut cfg = test_config();
        cfg.enabled = false;
        let engine = Engine::new(cfg);
        assert!(!engine.enabled());
    }

    #[test]
    fn user_login_success() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let result = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx);
        assert!(result.is_ok());
        let (id, welcome) = result.unwrap();
        assert_eq!(id, UserId(1));
        assert!(welcome.contains("Welcome!"));
        assert!(welcome.contains("W1AW"));
    }

    #[test]
    fn user_login_creates_user_entry() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let _ = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx);
        assert!(engine.users.contains_key("W1AW@N7LEM"));
    }

    #[test]
    fn user_logout_removes_entry() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();
        engine.user_logout(id);
        assert!(!engine.users.contains_key("W1AW@N7LEM"));
        assert!(!engine.local_users.contains_key(&id));
    }

    #[test]
    fn user_input_broadcast() {
        let mut engine = Engine::new(test_config());
        let (tx1, _rx1) = mpsc::channel(16);
        let (tx2, mut rx2) = mpsc::channel(16);
        let (id1, _) =
            engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx1).unwrap();
        let (_id2, _) =
            engine.user_login(station::Id::parse("N7LEM-2").unwrap(), "Test", tx2).unwrap();
        engine.user_input(id1, "Hello!");
        // User 2 should receive the message
        let msg = rx2.try_recv().unwrap();
        assert!(msg.contains("W1AW: Hello!"));
    }

    #[test]
    fn topic_change() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let resp = engine.user_input(id, "/T General").unwrap();
        assert!(resp.contains("Topic changed to: General"));

        let user = engine.users.get("W1AW@N7LEM").unwrap();
        assert_eq!(user.topic, "General");
    }

    #[test]
    fn list_topics() {
        let mut engine = Engine::new(test_config());
        let (tx1, _rx1) = mpsc::channel(16);
        let (tx2, _rx2) = mpsc::channel(16);
        let (id1, _) =
            engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx1).unwrap();
        let (_id2, _) =
            engine.user_login(station::Id::parse("N7LEM-2").unwrap(), "Test", tx2).unwrap();

        engine.user_input(id1, "/T General");
        let resp = engine.user_input(id1, "/T").unwrap();
        assert!(resp.contains("Topics:"));
    }

    #[test]
    fn private_message_local() {
        let mut engine = Engine::new(test_config());
        let (tx1, _rx1) = mpsc::channel(16);
        let (tx2, mut rx2) = mpsc::channel(16);
        let (id1, _) =
            engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx1).unwrap();
        let (_id2, _) =
            engine.user_login(station::Id::parse("N7LEM-2").unwrap(), "Test", tx2).unwrap();

        let resp = engine.user_input(id1, "/S N7LEM-2 Hello private").unwrap();
        assert!(resp.contains("Private to N7LEM-2"));

        let msg = rx2.try_recv().unwrap();
        assert!(msg.contains("Private from W1AW"));
    }

    #[test]
    fn set_name_and_qth() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let resp = engine.user_input(id, "/N John Smith").unwrap();
        assert!(resp.contains("Name set to: John Smith"));

        let resp = engine.user_input(id, "/Q Sydney").unwrap();
        assert!(resp.contains("QTH set to: Sydney"));
    }

    #[test]
    fn toggle_echo() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let resp = engine.user_input(id, "/E").unwrap();
        assert!(resp.contains("Echo: ON"));

        let resp = engine.user_input(id, "/E").unwrap();
        assert!(resp.contains("Echo: OFF"));
    }

    #[test]
    fn help_command() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let resp = engine.user_input(id, "/H").unwrap();
        assert!(resp.contains("Chat commands:"));
    }

    #[test]
    fn the_definitions_hold_together_and_bind_the_chat_set() {
        let chat = Definitions::parse(CHAT).expect("the chat definitions parse");
        assert_eq!(chat.aligned_with(ChatCommands::signatures()), Ok(()));
    }

    #[test]
    fn h_is_help_and_hi_is_history() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let helped = engine.user_input(id, "/H").unwrap();
        assert!(helped.starts_with("Chat commands:"), "{helped}");
        assert!(helped.contains("/H[ELP]"), "help lists itself: {helped}");
        assert!(helped.contains("/HI[STORY]"), "and says how to ask for history: {helped}");

        let heard = engine.user_input(id, "/HI 10").unwrap();
        assert!(!heard.starts_with("Chat commands:"), "/HI is not help: {heard}");
    }

    #[test]
    fn a_command_no_truncation_reaches_is_unknown() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let said = engine.user_input(id, "/NOSUCHTHING").unwrap();
        assert_eq!(said, "*** Unknown command: NOSUCHTHING\n");
    }

    #[test]
    fn known_nodes() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let resp = engine.user_input(id, "/K").unwrap();
        assert!(resp.contains("N7LEM"));
        assert!(resp.contains("*local*"));
    }

    #[test]
    fn duplicate_suppression() {
        let mut engine = Engine::new(test_config());
        assert!(!engine.is_duplicate(&station::Id::parse("W1AW").unwrap(), "Hello"));
        assert!(engine.is_duplicate(&station::Id::parse("W1AW").unwrap(), "Hello"));
        // Different text is not duplicate
        assert!(!engine.is_duplicate(&station::Id::parse("W1AW").unwrap(), "World"));
        // Different call is not duplicate
        assert!(!engine.is_duplicate(&station::Id::parse("N7LEM").unwrap(), "Hello"));
    }

    #[test]
    fn history() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        engine.user_input(id, "Test message");
        let resp = engine.user_input(id, "/History 5").unwrap();
        assert!(resp.contains("W1AW: Test message"));
    }

    #[test]
    fn link_state_machine() {
        let engine = Engine::new(test_config_with_link());
        assert_eq!(engine.links.len(), 1);
        // Links start Connecting with a pending connect request.
        assert_eq!(engine.links[0].life.name(), "Connecting");
        assert_eq!(engine.pending_connects().len(), 1);
    }

    #[test]
    fn link_connected_sends_rtl() {
        let mut engine = Engine::new(test_config_with_link());
        let (tx, mut rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);
        engine.links[0].life = Life::idle().connecting();

        engine.link_connected(LinkId(0));
        assert_eq!(engine.links[0].life.name(), "Greeting");
        assert!(engine.links[0].life.has_greeted());

        // Should have sent *RTL
        let msg = rx.try_recv().expect("expected RTL message");
        assert_eq!(msg, LinkMessage::Handshake("*RTL".to_string()));
    }

    #[test]
    fn link_ok_transitions_to_linked() {
        let mut engine = Engine::new(test_config_with_link());
        engine.links[0].life = Life::idle().connecting().session_up();

        engine.link_message_received(LinkId(0), LinkMessage::Handshake("OK".to_string()));
        assert!(engine.links[0].life.is_linked());
    }

    #[test]
    fn link_disconnected_cleanup() {
        let mut engine = Engine::new(test_config_with_link());
        engine.links[0].life = Life::idle().connecting().session_up().answered();

        // Add a remote user from this link
        let user_key = "W1AW@VK2DOT".to_string();
        engine.users.insert(
            user_key.clone(),
            User {
                id: station::Id::parse("W1AW").unwrap(),
                name: "Hiram".to_string(),
                qth: "".to_string(),
                node: station::Id::parse("VK2DOT").unwrap(),
                topic: Topic::default(),
                room: "Main".to_string(),
                prefs: Preferences::default(),
                time_connected: Instant::now(),
                local: None,
            },
        );

        let retry = engine.link_disconnected(LinkId(0));
        assert!(engine.links[0].life.is_idle());
        assert!(!engine.users.contains_key(&user_key));
        assert!(retry.is_some(), "should return retry request");
    }

    #[test]
    fn gossip_relay_ignores_own_node() {
        let mut engine = Engine::new(test_config());
        let (tx, mut rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);

        let frame = protocol::frame_data("N7LEM", "W1AW", "Hello");
        engine.link_message_received(LinkId(0), LinkMessage::Frame(frame));
        // Should not generate any relay actions (node == our_node)
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn gossip_relay_forwards_remote() {
        let mut engine = Engine::new(test_config_with_link());
        engine.links[0].life = Life::idle().connecting().session_up().answered();

        // Add a second link
        engine.config.links.push(LinkCfg {
            id: station::Id::parse("VK2RZA").unwrap(),
            alias: "RAZOR2".to_string(),
        });
        engine.links.push(Link {
            id: LinkId(1),
            config_index: 1,
            life: Life::idle().connecting().session_up().answered(),
            last_sent: Instant::now(),
            last_heard: Instant::now(),
            rtt: None,
        });

        // Register channels for both links
        let (tx0, mut rx0) = mpsc::channel(16);
        let (tx1, mut rx1) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx0);
        engine.set_link_tx(LinkId(1), tx1);

        let frame = protocol::frame_data("VK2DOT", "W1AW", "Hello");
        engine.link_message_received(LinkId(0), LinkMessage::Frame(frame));

        // Should relay to link 1 (not back to link 0)
        assert!(rx1.try_recv().is_ok(), "expected relay to link 1");
        assert!(rx0.try_recv().is_err(), "should not relay back to source link");
    }

    #[test]
    fn state_tell_sends_users() {
        let mut engine = Engine::new(test_config_with_link());
        let (user_tx, _user_rx) = mpsc::channel(16);
        let _ = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", user_tx);

        let (link_tx, mut link_rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), link_tx);

        engine.state_tell(LinkId(0));

        // Should have sent a Join frame for W1AW
        let mut found_join = false;
        while let Ok(msg) = link_rx.try_recv() {
            if let LinkMessage::Frame(ref f) = msg
                && f.frame_type == FrameType::Join
            {
                found_join = true;
                break;
            }
        }
        assert!(found_join, "expected Join frame for W1AW");
    }

    #[test]
    fn force_links_resets_retry_count() {
        let mut engine = Engine::new(test_config_with_link());
        // Drain initial pending connects, set link to Idle with accumulated retries.
        engine.take_pending_connects();
        engine.links[0].life = Life::idle();

        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();
        let resp = engine.user_input(id, "/F").unwrap();

        assert!(resp.contains("forced"));
        assert_eq!(engine.links[0].life.name(), "Connecting");
        assert_eq!(engine.links[0].life.tries(), 0);
        assert_eq!(engine.pending_connects().len(), 1);
    }

    #[test]
    fn ports_command() {
        let mut engine = Engine::new(test_config_with_link());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let resp = engine.user_input(id, "/P").unwrap();
        assert!(resp.contains("VK2DOT"));
        // Links start in Connecting state (immediate connect queued).
        assert!(resp.contains("Connecting"));
    }

    #[test]
    fn send_missing_args() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let resp = engine.user_input(id, "/S").unwrap();
        assert!(resp.contains("Usage:"));
    }

    #[test]
    fn send_user_not_found() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();

        let resp = engine.user_input(id, "/S NOBODY hello").unwrap();
        assert!(resp.contains("not found"));
    }

    // ====================================================================
    // Event-driven backoff tests (z07.5.1)
    // ====================================================================

    #[test]
    fn connect_failed_returns_retry_with_backoff() {
        let mut engine = Engine::new(test_config_with_link());
        engine.links[0].life = Life::idle().connecting();

        let retry = engine.link_connect_failed(LinkId(0));
        assert!(retry.is_some(), "should return retry request");
        let retry = retry.unwrap();
        assert_eq!(retry.link_id, LinkId(0));
        // First failure: base delay (5 seconds)
        assert_eq!(retry.delay, std::time::Duration::from_secs(5));
    }

    #[test]
    fn successive_failures_increase_backoff() {
        use std::time::Duration;
        let mut engine = Engine::new(test_config_with_link());

        // First failure
        engine.links[0].life = engine.links[0].life.connecting();
        let r1 = engine.link_connect_failed(LinkId(0)).unwrap();
        assert_eq!(r1.delay, Duration::from_secs(5));

        // Second failure
        engine.links[0].life = engine.links[0].life.connecting();
        let r2 = engine.link_connect_failed(LinkId(0)).unwrap();
        assert_eq!(r2.delay, Duration::from_secs(10));

        // Third failure
        engine.links[0].life = engine.links[0].life.connecting();
        let r3 = engine.link_connect_failed(LinkId(0)).unwrap();
        assert_eq!(r3.delay, Duration::from_secs(20));
    }

    #[test]
    fn backoff_caps_at_five_minutes() {
        use std::time::Duration;
        let mut engine = Engine::new(test_config_with_link());

        // Fail many times to hit the cap
        for _ in 0..20 {
            engine.links[0].life = engine.links[0].life.connecting();
            engine.link_connect_failed(LinkId(0));
        }

        engine.links[0].life = engine.links[0].life.connecting();
        let retry = engine.link_connect_failed(LinkId(0)).unwrap();
        assert_eq!(retry.delay, Duration::from_secs(300));
    }

    #[test]
    fn disconnect_returns_retry_with_backoff() {
        let mut engine = Engine::new(test_config_with_link());
        let (tx, _rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);
        engine.links[0].life = Life::idle().connecting().session_up().answered();

        let retry = engine.link_disconnected(LinkId(0));
        assert!(retry.is_some(), "should return retry request");
        let retry = retry.unwrap();
        assert_eq!(retry.link_id, LinkId(0));
        assert_eq!(retry.delay, std::time::Duration::from_secs(5));
    }

    #[test]
    fn successful_link_resets_backoff() {
        use std::time::Duration;
        let mut engine = Engine::new(test_config_with_link());

        // Fail a few times to build up backoff
        for _ in 0..3 {
            engine.links[0].life = Life::idle().connecting();
            engine.link_connect_failed(LinkId(0));
        }

        // Succeed — link fully connects
        engine.links[0].life = Life::idle().connecting();
        engine.link_connected(LinkId(0));
        engine.links[0].life = Life::idle().connecting().session_up().answered();

        // Now disconnect — backoff should be reset to base
        let (tx, _rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);
        let retry = engine.link_disconnected(LinkId(0)).unwrap();
        assert_eq!(retry.delay, Duration::from_secs(5));
    }

    #[test]
    fn force_links_returns_immediate_connects() {
        let mut engine = Engine::new(test_config_with_link());
        // Drain initial pending connects, set link to Idle.
        engine.take_pending_connects();
        engine.links[0].life = Life::idle();

        let (tx, _rx) = mpsc::channel(16);
        let (id, _) = engine.user_login(station::Id::parse("W1AW").unwrap(), "Hiram", tx).unwrap();
        let _ = engine.user_input(id, "/F").unwrap();

        let connects = engine.take_pending_connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].link_id, LinkId(0));
        assert_eq!(connects[0].delay, std::time::Duration::ZERO);
    }

    #[test]
    fn timer_tick_does_not_return_connect_requests() {
        let mut engine = Engine::new(test_config_with_link());
        // Drain initial connects and reset link to Idle.
        engine.take_pending_connects();
        engine.links[0].life = Life::idle();
        // timer_tick only sends keepalives — does not initiate connects.
        engine.timer_tick();
        assert!(engine.links[0].life.is_idle());
        assert!(engine.pending_connects().is_empty());
    }

    #[test]
    fn initial_connects_returned_at_startup() {
        let engine = Engine::new(test_config_with_link());
        // At startup, all configured links should have pending connects
        // with zero delay (connect immediately).
        let connects = engine.pending_connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].link_id, LinkId(0));
        assert_eq!(connects[0].delay, std::time::Duration::ZERO);
    }
}
