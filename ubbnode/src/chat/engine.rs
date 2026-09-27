// SPDX-License-Identifier: ISC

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

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::num::NonZeroUsize;
use tokio::time::Instant;

use tokio::sync::mpsc;

use lru::LruCache;

use crate::command::definitions::{Definitions, Diagnostic, Invocation, ValueType};
use crate::command::eval::{Bound, Reads, Signature};
use crate::chat::message::{Message, MessageBody, Topic};
use crate::chat::protocol::{self, Ending, Frame, FrameType, LinkMessage, Outbound};
use crate::chat::types::*;
use urf::types::config::services::Address;
use urf::types::netrom;
use urf::types::station;

/// Version string sent in keepalives and link handshakes.
const VERSION: &str = concat!("noded-", env!("CARGO_PKG_VERSION"));

/// Maximum number of history records to keep.
const MAX_HISTORY: usize = 1440;

/// Maximum number of duplicate cache entries.
const MAX_DUP_CACHE: NonZeroUsize = NonZeroUsize::new(10).unwrap();

/// Duplicate cache TTL in seconds.
const DUP_TTL_SECS: u64 = 5;

/// Configuration for the chat system.
#[derive(Debug, Clone)]
pub struct Config {
    pub enabled: bool,
    pub node_id: station::Id,
    pub node_alias: Option<netrom::Alias>,
    pub welcome_msg: String,
    pub links: Vec<LinkCfg>,
}

impl Config {
    /// Build from station config and node identity.
    pub fn from_station_config(config: &urf::types::station::Config, my_id: &station::Id) -> Self {
        let chat_cfg = config.services.as_ref().and_then(|s| s.chat.as_ref());
        let addresses = chat_cfg.map(|c| c.address.as_slice()).unwrap_or_default();
        let call = addresses.iter().find_map(|a| match a {
            Address::Ax25 { id, .. } => Some(id.clone()),
            _ => None,
        });
        let alias = addresses.iter().find_map(|a| match a {
            Address::Netrom { alias, .. } => Some(alias.clone()),
            _ => None,
        });
        Self {
            enabled: chat_cfg.is_some(),
            node_id: call.unwrap_or_else(|| my_id.clone()),
            node_alias: alias.or_else(|| config.node_alias().cloned()),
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
    pub alias: Option<netrom::Alias>,
}

/// The chat engine. Owns all chat state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChatCommands {
    Topic(String),
    Users,
    Send(station::Id, String),
    Name(String),
    Qth(String),
    Echo,
    Alert,
    ShowNames,
    Time,
    Known,
    Ports,
    History(u32),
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
        operation: "send",
        params: &[
            Reads::required("call", ValueType::Station),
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
        params: &[Reads::optional("minutes", ValueType::Int)],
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
            "send" => Self::Send(bound.station("call")?, bound.text("text")?),
            "name" => Self::Name(text("name")?),
            "qth" => Self::Qth(text("qth")?),
            "echo" => Self::Echo,
            "alert" => Self::Alert,
            "shownames" => Self::ShowNames,
            "time" => Self::Time,
            "known" => Self::Known,
            "ports" => Self::Ports,
            "history" => Self::History(minutes(bound)?),
            "force" => Self::Force,
            "help" => Self::Help,
            "bye" => Self::Bye,
            "quit" => Self::Quit,
            other => return Err(Diagnostic::Unknown(other.to_owned())),
        })
    }
}

fn minutes(bound: &Invocation<'_>) -> Result<u32, Diagnostic> {
    let n = bound.int("minutes")?;
    u32::try_from(n).map_err(|_| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: "minutes".to_owned(),
        expected: "minutes".to_owned(),
        got: n.to_string(),
    })
}

pub(crate) struct Engine {
    config: Config,

    /// All known users, keyed by (id, node).
    users: BTreeMap<(station::Id, station::Id), User>,
    /// All known remote nodes, keyed by node id.
    nodes: BTreeMap<station::Id, Node>,
    heard_of: BTreeSet<station::Id>,
    /// Chat links (parallel to config.links).
    links: Vec<Link>,
    /// Whether /F asked for the link tasks to be woken.
    wake_links: bool,

    /// Local users' ids and output channels, keyed by UserId.
    local_users: HashMap<UserId, (station::Id, mpsc::Sender<String>)>,
    /// Next local user ID.
    next_user_id: u32,

    /// Duplicate suppression cache.
    dup_cache: LruCache<(station::Id, String), Instant>,
    /// Message history.
    history: VecDeque<HistoryRecord>,

    /// Per-link data TX channels for structured IO.
    link_txs: HashMap<LinkId, mpsc::Sender<Outbound>>,
}

impl Engine {
    /// Create a new chat engine from configuration.
    pub(crate) fn new(config: Config) -> Self {
        let links: Vec<Link> = config
            .links
            .iter()
            .enumerate()
            .map(|(i, _)| Link {
                id: LinkId(u32::try_from(i).expect("a configured link index fits a u32")),
                config_index: i,
                life: Life::idle().connecting(),
                last_heard: Instant::now(),
            })
            .collect();

        Self {
            config,
            users: BTreeMap::new(),
            nodes: BTreeMap::new(),
            heard_of: BTreeSet::new(),
            links,
            wake_links: false,
            local_users: HashMap::new(),
            next_user_id: 1,
            dup_cache: LruCache::new(MAX_DUP_CACHE),
            history: VecDeque::new(),
            link_txs: HashMap::new(),
        }
    }

    /// Our node station ID.
    pub(crate) fn node_id(&self) -> station::Id {
        self.config.node_id.clone()
    }

    /// Get the configuration for a specific link by index.
    pub(crate) fn link_config(&self, index: usize) -> &LinkCfg {
        &self.config.links[index]
    }

    /// Register a link data TX channel for structured IO.
    pub(crate) fn set_link_tx(&mut self, link_id: LinkId, tx: mpsc::Sender<Outbound>) {
        self.link_txs.insert(link_id, tx);
    }

    // ========================================================================
    // Local User API
    // ========================================================================

    /// Local user joins chat. Returns (id, welcome_text).
    /// Broadcasts Join to all links.
    pub(crate) fn user_login(
        &mut self,
        id: &station::Id,
        name: &str,
        qth: &str,
        tx: mpsc::Sender<String>,
    ) -> Result<(UserId, String), String> {
        let replaced = self.make_room(id)?;
        let node_id = self.config.node_id.clone();

        let user_id = UserId(self.next_user_id);
        self.next_user_id += 1;

        let user = User {
            id: id.clone(),
            name: name.to_string(),
            qth: qth.to_string(),
            node: node_id.clone(),
            topic: Topic::default(),
            prefs: Preferences::default(),
            time_connected: Instant::now(),
            via: Via::Local(user_id),
        };

        self.users.insert((id.clone(), node_id.clone()), user);
        self.local_users.insert(user_id, (id.clone(), tx));

        // Broadcast join
        let msg = Message {
            origin: id.clone(),
            node: node_id.clone(),
            topic: Topic::default(),
            body: MessageBody::Join { name: name.to_string(), qth: qth.to_string() },
        };
        self.publish_message(&msg);

        Ok((user_id, self.welcome(id, replaced)))
    }

    fn make_room(&mut self, id: &station::Id) -> Result<bool, String> {
        let node_id = &self.config.node_id;
        if let Some(elsewhere) = self.users.values().find(|u| u.id == *id && u.node != *node_id) {
            return Err(format!("*** {id} is already in chat at {}.\n", elsewhere.node));
        }
        let older = self.users.get(&(id.clone(), node_id.clone())).and_then(User::local);
        if let Some(older) = older {
            self.user_logout(older);
        }
        Ok(older.is_some())
    }

    fn welcome(&self, id: &station::Id, replaced: bool) -> String {
        // Build welcome text
        let mut welcome = String::new();
        if replaced {
            welcome.push_str("*** Your other chat session here is closed.\n");
        }
        if !self.config.welcome_msg.is_empty() {
            welcome.push_str(&self.config.welcome_msg);
            welcome.push('\n');
        }
        let _ = writeln!(welcome, "Hello {id}, welcome to {} chat", self.config.node_id);
        welcome.push_str("Type /H for help\n");

        // Show users in current topic
        let user_list = self.list_users_in_topic(&Topic::default());
        if !user_list.is_empty() {
            welcome.push_str("Users:\n");
            welcome.push_str(&user_list);
        }
        welcome
    }

    pub(crate) fn post(&mut self, id: &station::Id, topic: &str, text: &str) -> Result<(), String> {
        let here = (id.clone(), self.config.node_id.clone());
        if let Some(local) = self.users.get(&here).and_then(User::local) {
            self.user_input(local, text);
            return Ok(());
        }
        let (tx, _rx) = mpsc::channel(1);
        let (user_id, _) = self.user_login(id, &id.to_string(), "", tx)?;
        if !topic.is_empty() {
            self.user_input(user_id, &format!("/T {topic}"));
        }
        self.user_input(user_id, text);
        self.user_logout(user_id);
        Ok(())
    }

    /// Local user leaves chat. Broadcasts Leave to all links.
    pub(crate) fn user_logout(&mut self, user_id: UserId) {
        let Some((id, _)) = self.local_users.remove(&user_id) else { return };
        let node_id = self.config.node_id.clone();
        if let Some(user) = self.users.remove(&(id.clone(), node_id.clone())) {
            let msg = Message {
                origin: id,
                node: node_id,
                topic: user.topic,
                body: MessageBody::Leave { name: user.name, qth: String::new() },
            };
            self.publish_message(&msg);
        }
    }

    /// Local user sends a line. Returns Some(text) for commands with direct response.
    pub(crate) fn user_input(&mut self, user_id: UserId, line: &str) -> Option<String> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }

        // Slash commands
        if line.starts_with('/') {
            return self.process_slash_command(user_id, line.get(1..).unwrap_or(""));
        }

        // Regular chat message — broadcast to topic
        let (id, node_id, topic) = {
            let u = self.find_local_user(user_id)?;
            (u.id.clone(), u.node.clone(), u.topic.clone())
        };

        let msg = Message {
            origin: id.clone(),
            node: node_id,
            topic,
            body: MessageBody::Text(line.to_string()),
        };

        self.show(&msg);
        let frame = Frame::from(&msg);
        self.send_to_links_where(&frame, |link| self.interested(link, &msg.topic));

        // Echo to sender if echo enabled
        if let Some(user) = self.find_local_user(user_id)
            && user.prefs.echo
        {
            let _ = self.send_to_local_user(user_id, &msg.format_display());
        }

        None
    }

    // ========================================================================
    // Slash Commands
    // ========================================================================

    fn process_slash_command(&mut self, user_id: UserId, command: &str) -> Option<String> {
        let bound = match definitions().resolve(command) {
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
            ChatCommands::Send(to, text) => Some(self.cmd_send(user_id, &to, &text)),
            ChatCommands::Name(name) => Some(self.cmd_name(user_id, &name)),
            ChatCommands::Qth(qth) => Some(self.cmd_qth(user_id, &qth)),
            ChatCommands::Echo => Some(self.toggle(user_id, |p| &mut p.echo, "Echo")),
            ChatCommands::Alert => Some(self.toggle(user_id, |p| &mut p.bells, "Bells")),
            ChatCommands::ShowNames => Some(self.toggle(user_id, |p| &mut p.names, "Show Names")),
            ChatCommands::Time => Some(self.toggle(user_id, |p| &mut p.times, "Show Time")),
            ChatCommands::Known => Some(self.cmd_known_nodes()),
            ChatCommands::Ports => Some(self.cmd_ports()),
            ChatCommands::History(minutes) => Some(self.cmd_history(minutes)),
            ChatCommands::Force => Some(self.cmd_force_links()),
            ChatCommands::Help => Some(self.cmd_help()),
            ChatCommands::Bye | ChatCommands::Quit => None,
        }
    }

    fn cmd_topic(&mut self, user_id: UserId, args: &str) -> String {
        if args.is_empty() {
            let mut out = String::from("Topics:\n");
            for (topic, count) in self.all_topics() {
                let _ = writeln!(out, "  {topic} ({count} users)");
            }
            return out;
        }

        // Change topic
        let new_topic = self.topic_named(Topic::new(args));
        let Some(user) = self.find_local_user_mut(user_id) else {
            return "Not connected to chat\n".to_string();
        };
        let id = user.id.clone();
        let old_topic = std::mem::replace(&mut user.topic, new_topic.clone());

        if old_topic != new_topic {
            let msg = Message {
                origin: id.clone(),
                node: self.config.node_id.clone(),
                topic: old_topic.clone(),
                body: MessageBody::TopicChange { new_topic: new_topic.clone() },
            };
            let display = msg.format_display();

            // Notify old topic users
            self.text_tell_topic(&old_topic, &id, &display);

            // Notify new topic users
            self.text_tell_topic(&new_topic, &id, &display);

            // Relay to links
            self.send_to_all_links(&Frame::from(&msg));
        }

        // Show users in new topic
        let user_list = self.list_users_in_topic(&new_topic);
        format!("Topic changed to: {new_topic}\n{user_list}")
    }

    fn cmd_users(&self, user_id: UserId) -> String {
        let topic = self.find_local_user(user_id).map(|u| u.topic.clone()).unwrap_or_default();

        let mut out = format!("Users in topic {topic}:\n");
        out.push_str(&self.list_users_in_topic(&topic));
        out
    }

    fn cmd_send(&mut self, user_id: UserId, to: &station::Id, text: &str) -> String {
        let Some(from_id) = self.find_local_user(user_id).map(|u| u.id.clone()) else {
            return "Not connected to chat\n".to_string();
        };
        let Some(via) = self.users.values().find(|u| u.id == *to).map(|u| u.via) else {
            return format!("User {to} not found\n");
        };
        let msg = Message {
            origin: from_id,
            node: self.config.node_id.clone(),
            topic: Topic::default(),
            body: MessageBody::Private { dst: to.clone(), text: text.to_string() },
        };
        match via {
            Via::Local(local) => {
                let _ = self.send_to_local_user(local, &msg.format_display());
            }
            Via::Link(link) => self.send_to_link(link, &Frame::from(&msg)),
        }
        format!("Private to {to}: {text}\n")
    }

    fn cmd_name(&mut self, user_id: UserId, args: &str) -> String {
        if args.is_empty() {
            return match self.find_local_user(user_id) {
                Some(u) => format!("Name: {}\n", u.name),
                None => "Not connected to chat\n".to_string(),
            };
        }
        if let Some(user) = self.find_local_user_mut(user_id) {
            user.name = args.to_string();
            self.tell_links_who(user_id);
        }
        format!("Name set to: {args}\n")
    }

    fn tell_links_who(&mut self, user_id: UserId) {
        let Some(user) = self.find_local_user(user_id) else { return };
        let frame =
            protocol::frame_user_info(&self.config.node_id, &user.id, &user.name, &user.qth);
        self.send_to_all_links(&frame);
    }

    fn cmd_qth(&mut self, user_id: UserId, args: &str) -> String {
        if args.is_empty() {
            return match self.find_local_user(user_id) {
                Some(u) => format!("QTH: {}\n", u.qth),
                None => "Not connected to chat\n".to_string(),
            };
        }
        if let Some(user) = self.find_local_user_mut(user_id) {
            user.qth = args.to_string();
            self.tell_links_who(user_id);
        }
        format!("QTH set to: {args}\n")
    }

    fn toggle(
        &mut self,
        user_id: UserId,
        pick: fn(&mut Preferences) -> &mut bool,
        label: &str,
    ) -> String {
        let Some(user) = self.find_local_user_mut(user_id) else {
            return "Not connected to chat\n".to_string();
        };
        let flag = pick(&mut user.prefs);
        *flag = !*flag;
        format!("{label}: {}\n", if *flag { "ON" } else { "OFF" })
    }

    fn cmd_known_nodes(&self) -> String {
        let mut out = String::from("Known nodes:\n");
        // Our node
        let _ = writeln!(
            out,
            "  {} ({}) *local*",
            self.config.node_id,
            self.config.node_alias.as_ref().map_or("", netrom::Alias::as_str)
        );
        for node in self.nodes.values() {
            let ver = node.version.as_deref().unwrap_or("?");
            let _ = writeln!(
                out,
                "  {} ({}) v{}",
                node.id,
                node.alias.as_ref().map_or("", netrom::Alias::as_str),
                ver
            );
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
            let _ = writeln!(
                out,
                "  {} ({}) — {}",
                cfg.id,
                cfg.alias.as_ref().map_or("", netrom::Alias::as_str),
                state_str
            );
        }
        out
    }

    fn cmd_history(&self, minutes: u32) -> String {
        let span = std::time::Duration::from_secs(u64::from(minutes) * 60);

        let mut out = format!("History (last {minutes} min):\n");
        let mut count = 0;
        for record in &self.history {
            if record.time.elapsed() <= span {
                out.push_str(&record.formatted);
                count += 1;
            }
        }
        if count == 0 {
            out.push_str("  (no messages)\n");
        }
        out
    }

    pub(crate) fn cmd_force_links(&mut self) -> String {
        for link in &mut self.links {
            if link.life.is_idle() {
                link.life = Life::idle().connecting();
            }
        }
        self.wake_links = true;
        "Link reconnect forced\n".to_string()
    }

    /// Whether /F asked, since the last time this was asked, for the
    /// link tasks to be woken from their backoff.
    pub(crate) fn take_link_wake(&mut self) -> bool {
        std::mem::take(&mut self.wake_links)
    }

    /// Every link the task must run: its id and the node it reaches.
    pub(crate) fn links(&self) -> impl Iterator<Item = (LinkId, &station::Id)> {
        self.links.iter().map(|link| (link.id, &self.config.links[link.config_index].id))
    }

    fn cmd_help(&self) -> String {
        let mut out = String::from("Chat commands:\n");
        for entry in definitions().help() {
            let _ = writeln!(out, "  /{:<12} {}", entry.command, entry.description);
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
    pub(crate) fn link_message_received(&mut self, link_id: LinkId, msg: LinkMessage) {
        let Some(life) = self.find_link(link_id).map(|link| link.life) else { return };
        if life.is_answering() {
            self.answering(link_id, &msg);
            return;
        }
        match msg {
            LinkMessage::Handshake(ref text) if text == "OK" => {
                self.handle_ok(link_id);
            }
            LinkMessage::Handshake(_) => {
                // Unknown handshake text — ignore.
            }
            LinkMessage::Frame(frame) if life.is_linked() => {
                self.process_control_frame(link_id, &frame);
            }
            LinkMessage::Frame(_) => {}
        }
    }

    fn answering(&mut self, link_id: LinkId, msg: &LinkMessage) {
        match msg {
            LinkMessage::Handshake(text) if text == "*RTL" => self.handle_rtl(link_id),
            LinkMessage::Handshake(text) if text.starts_with('[') && text.ends_with(']') => {}
            _ => self.close_link(
                link_id,
                "Unexpected line on a chat link; disconnecting.",
                Ending::Refused,
            ),
        }
    }

    /// Link's L4 session connected (outgoing). Send *RTL handshake.
    pub(crate) fn link_connected(&mut self, link_id: LinkId) {
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = link.life.session_up();
            link.last_heard = Instant::now();

            // Send *RTL handshake
            self.send_to_link(link_id, "*RTL");
        }
    }

    pub(crate) fn has_heard_of(&self, node: &station::Id) -> bool {
        self.heard_of.contains(node)
    }

    pub(crate) fn may_dial(&mut self, link_id: LinkId) -> bool {
        if !self.neighbor_known(link_id) {
            return true;
        }
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = link.life.lost();
        }
        false
    }

    fn neighbor_known(&self, link_id: LinkId) -> bool {
        self.find_link(link_id)
            .is_some_and(|link| self.nodes.contains_key(&self.config.links[link.config_index].id))
    }

    pub(crate) fn may_replace(&self, link_id: LinkId) -> bool {
        self.find_link(link_id).is_none_or(|link| {
            !matches!(link.life, Life::Greeting(_))
                || self.config.links[link.config_index].id < self.config.node_id
        })
    }

    pub(crate) fn link_answered(&mut self, link_id: LinkId) {
        if self.find_link(link_id).is_some_and(|link| !link.life.is_idle()) {
            self.link_disconnected(link_id);
        }
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = link.life.answering();
            link.last_heard = Instant::now();
        }
    }

    /// Link's L4 session disconnected. Clean up remote users/nodes from this link.
    pub(crate) fn link_disconnected(&mut self, link_id: LinkId) {
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = link.life.lost();
        }
        self.link_drop(link_id);
    }

    fn link_drop(&mut self, lost: LinkId) {
        let (from_lost, kept): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut self.users)
            .into_iter()
            .partition(|(_, user)| user.via == Via::Link(lost));
        self.users = kept;
        let mut moved = Vec::new();
        let mut gone = BTreeMap::new();
        for (key, user) in from_lost {
            match self.nodes.get(&user.node).and_then(|node| node.other_link(lost)) {
                Some(link) => moved.push((key, link, user)),
                None => {
                    gone.insert(key, user);
                }
            }
        }
        let heard: Vec<station::Id> = self
            .nodes
            .values()
            .filter(|node| node.known_on(lost) && node.other_link(lost).is_none())
            .map(|node| node.id.clone())
            .collect();
        self.tell_link_drop(gone.values(), &heard);
        self.nodes.retain(|_, node| {
            node.refs.remove(&lost);
            !node.refs.is_empty()
        });
        for (key, link, user) in moved {
            self.refer(&user.node, link);
            self.users.insert(key, User { via: Via::Link(link), ..user });
        }
        for user in gone.values() {
            let msg = format!("*** {} has left (link lost)\n", user.id);
            self.text_tell_topic(&user.topic, &user.id, &msg);
        }
    }

    fn tell_link_drop<'a>(&self, gone: impl Iterator<Item = &'a User>, heard: &[station::Id]) {
        for user in gone {
            let frame = protocol::frame_leave(&user.node, &user.id, &user.name, &user.qth);
            self.send_to_links_where(&frame, |link| !self.known_on(&user.node, link));
        }
        // Broadcast unlink to other links
        for node in heard {
            let frame = protocol::frame_node_unlink(&self.config.node_id, node);
            self.send_to_links_where(&frame, |link| !self.known_on(node, link));
        }
    }

    /// Process incoming *RTL handshake from a link.
    fn handle_rtl(&mut self, link_id: LinkId) {
        let Some(link) = self.find_link(link_id) else { return };
        let neighbor = self.config.links[link.config_index].id.clone();
        if self.nodes.contains_key(&neighbor) {
            let refusal =
                format!("Link refused: {neighbor} is already known to {}.", self.config.node_id);
            self.close_link(link_id, &refusal, Ending::Refused);
            return;
        }
        self.send_to_link(link_id, "OK");
        self.linked(link_id);
        let keepalive = protocol::frame_keepalive(&self.config.node_id, &neighbor, VERSION);
        self.send_to_link(link_id, &keepalive);
    }

    fn close_link(&mut self, link_id: LinkId, why: &str, ending: Ending) {
        self.send_to_link(link_id, why);
        self.hang_up(link_id, ending);
    }

    fn hang_up(&mut self, link_id: LinkId, ending: Ending) {
        self.command_link(link_id, Outbound::Close(ending));
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = link.life.lost();
        }
    }

    /// Process OK response to our *RTL. Transition to Linked.
    fn handle_ok(&mut self, link_id: LinkId) {
        if self.neighbor_known(link_id) {
            self.hang_up(link_id, Ending::Refused);
            return;
        }
        self.linked(link_id);
    }

    fn linked(&mut self, link_id: LinkId) {
        let Some(link) = self.find_link_mut(link_id).filter(|link| !link.life.is_linked()) else {
            return;
        };
        link.life = link.life.answered();
        link.last_heard = Instant::now();
        let config_index = link.config_index;
        let LinkCfg { id: cfg_id, alias: cfg_alias } = self.config.links[config_index].clone();

        // Add remote node
        self.nodes
            .entry(cfg_id.clone())
            .or_insert_with(|| Node::heard(cfg_id.clone(), cfg_alias.clone(), None))
            .refer(link_id);
        self.heard_of.insert(cfg_id.clone());

        // Exchange state
        self.state_tell(link_id);

        // Broadcast link notification to other links
        let frame =
            protocol::frame_node_link(&self.config.node_id, &cfg_id, cfg_alias.as_ref(), VERSION);
        self.send_to_links_where(&frame, |link| link != link_id && !self.known_on(&cfg_id, link));

        self.command_link(link_id, Outbound::Linked);
        log::info!("Chat: linked to {cfg_id}");
    }

    // ========================================================================
    // Gossip Relay — process_control_frame
    // ========================================================================

    fn process_control_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if frame.frame_type == FrameType::Leave && self.answer_leave(origin_link, frame) {
            return;
        }
        // Loop prevention: ignore frames where node == our_node
        if frame.node == self.config.node_id || !self.nodes.contains_key(&frame.node) {
            return;
        }

        match frame.frame_type {
            FrameType::Data => self.handle_data_frame(frame),
            FrameType::Join => self.handle_join_frame(origin_link, frame),
            FrameType::Leave => self.handle_leave_frame(origin_link, frame),
            FrameType::Topic => self.handle_topic_frame(origin_link, frame),
            FrameType::Send => self.handle_send_frame(origin_link, frame),
            FrameType::NodeLink => self.handle_node_link_frame(origin_link, frame),
            FrameType::NodeUnlink => self.handle_node_unlink_frame(origin_link, frame),
            FrameType::Keepalive => self.handle_keepalive_frame(origin_link, frame),
            FrameType::Poll => self.handle_poll_frame(origin_link, frame),
            FrameType::PollResp => self.handle_poll_resp_frame(origin_link, frame),
            FrameType::UserInfo => self.handle_user_info_frame(origin_link, frame),
        }
    }

    fn handle_data_frame(&mut self, frame: &Frame) {
        let Some(mut msg) = Message::parse(frame) else { return };
        let MessageBody::Text(ref text) = msg.body else { return };
        if self.is_duplicate(&msg.origin, text) {
            return;
        }
        // Resolve the user's current topic from our local state.
        let user_key = (msg.origin.clone(), msg.node.clone());
        let Some(user) = self.users.get(&user_key) else { return };
        msg.topic = user.topic.clone();
        self.show(&msg);
        self.send_to_links_where(frame, |link| {
            !self.known_on(&frame.node, link) && self.interested(link, &msg.topic)
        });
    }

    fn handle_join_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };
        let MessageBody::Join { ref name, ref qth } = msg.body else { return };
        let user_key = (msg.origin.clone(), msg.node.clone());
        if self.users.contains_key(&user_key) {
            return;
        }

        self.relay(origin_link, frame);
        self.users.insert(
            user_key,
            User {
                id: msg.origin.clone(),
                name: name.clone(),
                qth: qth.clone(),
                node: msg.node.clone(),
                topic: Topic::default(),
                prefs: Preferences::default(),
                time_connected: Instant::now(),
                via: Via::Link(origin_link),
            },
        );
        self.refer(&msg.node, origin_link);
        self.show(&msg);
    }

    fn handle_leave_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };
        let user_key = (msg.origin.clone(), msg.node.clone());
        let Some(user) = self.users.remove(&user_key) else { return };

        self.relay(origin_link, frame);
        self.unrefer(&msg.node, origin_link);
        // Use the user's current topic for delivery.
        self.show(&Message { topic: user.topic, ..msg });
    }

    fn handle_topic_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };
        let MessageBody::TopicChange { ref new_topic } = msg.body else { return };
        let new_topic = self.topic_named(new_topic.clone());
        let Some(user) = self.users.get_mut(&(msg.origin.clone(), msg.node.clone())) else {
            return;
        };
        if user.topic == new_topic {
            return;
        }

        let old_topic = std::mem::replace(&mut user.topic, new_topic.clone());
        // Relay frame to other links.
        self.relay(origin_link, frame);
        let display = msg.format_display();
        // Notify both old and new topics.
        self.text_tell_topic(&old_topic, &msg.origin, &display);
        self.text_tell_topic(&new_topic, &msg.origin, &display);
    }

    fn topic_named(&self, named: Topic) -> Topic {
        self.users
            .values()
            .map(|user| &user.topic)
            .find(|topic| **topic == named)
            .cloned()
            .unwrap_or(named)
    }

    fn handle_send_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };
        let MessageBody::Private { ref dst, ref text } = msg.body else { return };
        if !self.users.contains_key(&(msg.origin.clone(), msg.node.clone())) {
            return;
        }
        let Some(target) = self.users.values().find(|u| u.id == *dst) else { return };
        match target.via {
            Via::Local(local) => {
                let _ = self.send_to_local_user(
                    local,
                    &format!("*** Private from {}: {text}\n", msg.origin),
                );
            }
            Via::Link(_) => self.relay(origin_link, frame),
        }
    }

    fn handle_node_link_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(remote_node_str) = frame.fields.first() else {
            return;
        };
        let alias =
            frame.fields.get(1).map(String::as_str).map(netrom::Alias::parse).and_then(Result::ok);
        let version = frame.fields.get(2).cloned();

        let Ok(remote_id) = station::Id::parse(remote_node_str) else { return };
        if remote_id == self.config.node_id || self.nodes.contains_key(&remote_id) {
            self.heard_again(origin_link, &remote_id);
            return;
        }

        // Relay
        self.relay(origin_link, frame);
        self.heard_of.insert(remote_id.clone());
        self.nodes
            .entry(remote_id.clone())
            .or_insert_with(|| Node::heard(remote_id, alias, version))
            .refer(origin_link);
    }

    fn neighbor(&self, link_id: LinkId) -> String {
        self.find_link(link_id)
            .map_or_else(String::new, |link| self.config.links[link.config_index].id.to_string())
    }

    fn edge(&self, link_id: LinkId) -> Option<(&station::Id, &station::Id)> {
        let neighbor = &self.config.links[self.find_link(link_id)?.config_index].id;
        let here = &self.config.node_id;
        Some(if here < neighbor { (here, neighbor) } else { (neighbor, here) })
    }

    fn heard_again(&mut self, heard_on: LinkId, heard_of: &station::Id) {
        if *heard_of == self.config.node_id {
            let why = format!(
                "Link closed: {heard_of} is this node, heard of through {}.",
                self.neighbor(heard_on)
            );
            return self.break_loop(heard_on, &why);
        }
        let Some(known) = self.nodes.get(heard_of).filter(|node| !node.known_on(heard_on)) else {
            return;
        };
        let Some(other) = known.other_link(heard_on) else { return };
        let later = known
            .refs
            .keys()
            .fold(heard_on, |later, link| if self.edge(*link) > self.edge(later) { *link } else { later });
        if later == heard_on {
            let why = format!(
                "Link closed: {heard_of} is already known to {} through {}.",
                self.config.node_id,
                self.neighbor(other)
            );
            return self.break_loop(heard_on, &why);
        }
        if self.find_link(later).is_some_and(|link| link.life.is_linked()) {
            let why = format!(
                "Link closed: {heard_of} is now heard of by {} through {}.",
                self.config.node_id,
                self.neighbor(heard_on)
            );
            self.break_loop(later, &why);
        }
    }

    fn break_loop(&mut self, link_id: LinkId, why: &str) {
        log::warn!("Chat: {why}");
        self.close_link(link_id, why, Ending::Refused);
    }

    fn answer_leave(&self, origin_link: LinkId, frame: &Frame) -> bool {
        let Some(msg) = Message::parse(frame) else { return false };
        let Some(user) = self.users.get(&(msg.origin, msg.node)) else { return false };
        if user.via == Via::Link(origin_link) {
            return false;
        }
        if let Some(node) = self.nodes.get(&user.node) {
            self.send_to_link(origin_link, &self.node_link_frame(node));
        }
        let join = protocol::frame_join(&user.node, &user.id, &user.name, &user.qth);
        self.send_to_link(origin_link, &join);
        let topic = protocol::frame_topic(&user.node, &user.id, user.topic.as_str());
        self.send_to_link(origin_link, &topic);
        true
    }

    fn node_link_frame(&self, node: &Node) -> Frame {
        protocol::frame_node_link(
            &self.config.node_id,
            &node.id,
            node.alias.as_ref(),
            node.version.as_deref().unwrap_or(""),
        )
    }

    fn handle_node_unlink_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(Ok(remote)) = frame.fields.first().map(|node| station::Id::parse(node)) else {
            return;
        };
        if !self.known_on(&remote, origin_link) {
            if let Some(node) = self.nodes.get(&remote) {
                self.send_to_link(origin_link, &self.node_link_frame(node));
            }
            return;
        }

        // Relay
        self.relay(origin_link, frame);
        self.unrefer(&remote, origin_link);
    }

    fn handle_keepalive_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if let Some(link) = self.find_link_mut(origin_link) {
            link.last_heard = Instant::now();
        }

        // Update version if provided
        if let [_, version, ..] = frame.fields.as_slice()
            && let Some(node) = self.nodes.get_mut(&frame.node)
        {
            node.version = Some(version.clone());
        }

        // Send poll response
        let resp = protocol::frame_poll_resp(&self.config.node_id, &frame.node);
        self.send_to_link(origin_link, &resp);
    }

    fn handle_poll_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if let Some(link) = self.find_link_mut(origin_link) {
            link.last_heard = Instant::now();
        }

        let resp = protocol::frame_poll_resp(&self.config.node_id, &frame.node);
        self.send_to_link(origin_link, &resp);
    }

    fn handle_poll_resp_frame(&mut self, origin_link: LinkId, _frame: &Frame) {
        if let Some(link) = self.find_link_mut(origin_link) {
            link.last_heard = Instant::now();
        }
    }

    fn handle_user_info_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let [call, name, qth, ..] = frame.fields.as_slice() else {
            return;
        };

        let Ok(call) = station::Id::parse(call) else { return };
        let Some(user) = self.users.get_mut(&(call, frame.node.clone())) else { return };
        if user.name == *name && user.qth == *qth {
            return;
        }
        user.name.clone_from(name);
        user.qth.clone_from(qth);

        // Relay
        self.relay(origin_link, frame);
    }

    // ========================================================================
    // State Sync
    // ========================================================================

    /// On new link establishment, send full state to the new link.
    fn state_tell(&self, link_id: LinkId) {
        // Send id_link for each known node
        for node in self.nodes.values().filter(|node| !node.known_on(link_id)) {
            self.send_to_link(link_id, &self.node_link_frame(node));
        }

        // Send id_join + id_topic for each known user
        for user in self.users.values() {
            if !self.known_on(&user.node, link_id) {
                let frame = protocol::frame_join(&user.node, &user.id, &user.name, &user.qth);
                self.send_to_link(link_id, &frame);
            }

            let frame = protocol::frame_topic(&user.node, &user.id, user.topic.as_str());
            self.send_to_link(link_id, &frame);
        }
    }

    // ========================================================================
    // Timer
    // ========================================================================

    /// Called every ~10 seconds by the chat task.
    ///
    /// Sends keepalives to all linked nodes.  Link reconnection is
    /// the link task's — not polled here.
    pub(crate) fn timer_tick(&mut self) {
        self.send_keepalives();
    }

    /// Send keepalives to all linked nodes.
    fn send_keepalives(&mut self) {
        let linked: Vec<(LinkId, usize)> = self
            .links
            .iter()
            .filter(|l| l.life.is_linked())
            .map(|l| (l.id, l.config_index))
            .collect();
        for (link_id, config_index) in linked {
            let cfg = &self.config.links[config_index];
            let frame = protocol::frame_keepalive(&self.config.node_id, &cfg.id, VERSION);
            self.send_to_link(link_id, &frame);
        }
    }

    // ========================================================================
    // Duplicate Suppression
    // ========================================================================

    fn is_duplicate(&mut self, id: &station::Id, text: &str) -> bool {
        let now = Instant::now();
        let key = (id.clone(), text.chars().take(99).collect::<String>());
        let fresh = self
            .dup_cache
            .get(&key)
            .is_some_and(|seen| now.duration_since(*seen).as_secs() <= DUP_TTL_SECS);
        if !fresh {
            self.dup_cache.put(key, now);
        }
        fresh
    }

    // ========================================================================
    // Internal Helpers
    // ========================================================================

    /// Broadcast a semantic [`Message`] to the chat system.
    ///
    /// This is the central delivery point: the message is formatted and
    /// sent to local users in the message's topic, recorded in history,
    /// and relayed as a wire frame to all links.
    fn publish_message(&mut self, msg: &Message) {
        self.show(msg);
        self.send_to_all_links(&Frame::from(msg));
    }

    fn show(&mut self, msg: &Message) {
        let display = msg.format_display();
        self.text_tell_topic(&msg.topic, &msg.origin, &display);
        self.add_history(&msg.topic, &display);
    }

    fn known_on(&self, node: &station::Id, link: LinkId) -> bool {
        self.nodes.get(node).is_some_and(|node| node.known_on(link))
    }

    fn refer(&mut self, node: &station::Id, link: LinkId) {
        if let Some(known) = self.nodes.get_mut(node) {
            known.refer(link);
        }
    }

    fn unrefer(&mut self, node: &station::Id, link: LinkId) {
        let Some(known) = self.nodes.get_mut(node) else { return };
        known.unrefer(link);
        if known.refs.is_empty() {
            self.nodes.remove(node);
        }
    }

    fn interested(&self, link: LinkId, topic: &Topic) -> bool {
        self.users.values().any(|user| user.via == Via::Link(link) && user.topic == *topic)
    }

    fn find_local_user(&self, user_id: UserId) -> Option<&User> {
        let (id, _) = self.local_users.get(&user_id)?;
        self.users.get(&(id.clone(), self.config.node_id.clone()))
    }

    fn find_local_user_mut(&mut self, user_id: UserId) -> Option<&mut User> {
        let (id, _) = self.local_users.get(&user_id)?;
        let key = (id.clone(), self.config.node_id.clone());
        self.users.get_mut(&key)
    }

    fn find_link(&self, link_id: LinkId) -> Option<&Link> {
        self.links.iter().find(|l| l.id == link_id)
    }

    fn find_link_mut(&mut self, link_id: LinkId) -> Option<&mut Link> {
        self.links.iter_mut().find(|l| l.id == link_id)
    }

    /// Send a `LinkMessage` to a specific link.
    fn send_to_link(&self, link_id: LinkId, msg: impl Into<LinkMessage>) {
        self.command_link(link_id, Outbound::Message(msg.into()));
    }

    fn command_link(&self, link_id: LinkId, command: Outbound) {
        if let Some(tx) = self.link_txs.get(&link_id)
            && tx.try_send(command).is_err()
        {
            log::warn!("Chat link {link_id:?}: send buffer full or closed");
        }
    }

    fn send_to_all_links(&self, frame: &Frame) {
        self.send_to_links_where(frame, |_| true);
    }

    fn send_to_links_where(&self, frame: &Frame, to: impl Fn(LinkId) -> bool) {
        for link in self.links.iter().filter(|link| link.life.is_linked() && to(link.id)) {
            self.send_to_link(link.id, frame);
        }
    }

    fn relay(&self, from: LinkId, frame: &Frame) {
        self.send_to_links_where(frame, |link| link != from && !self.known_on(&frame.node, link));
    }

    /// Send text to all local users in the given topic, excluding `exclude`.
    fn text_tell_topic(&self, topic: &Topic, exclude: &station::Id, text: &str) {
        for user in self.users.values() {
            if user.topic == *topic
                && user.node == self.config.node_id
                && user.id != *exclude
                && let Some(local) = user.local()
            {
                let _ = self.send_to_local_user(local, text);
            }
        }
    }

    /// Send text to a local user by UserId.
    fn send_to_local_user(&self, user_id: UserId, text: &str) -> Result<(), ()> {
        if let Some((_, tx)) = self.local_users.get(&user_id) {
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
                let _ = writeln!(out, "  {}{}", user.id, node_info);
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
    pub(crate) fn engine_local_tx(&self, user_id: UserId) -> Option<&mpsc::Sender<String>> {
        self.local_users.get(&user_id).map(|(_, tx)| tx)
    }

    /// Mark a link connection as failed.
    pub(crate) fn link_connect_failed(&mut self, link_id: LinkId) {
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = link.life.lost();
        }
    }

    // -- Status accessors for web UI --

    /// Iterate all known users (local and remote).
    pub(crate) fn all_users(&self) -> impl Iterator<Item = &User> {
        self.users.values()
    }

    /// Number of local users currently connected.
    pub(crate) fn local_user_count(&self) -> usize {
        self.local_users.len()
    }

    /// Iterate all chat links with their state.
    pub(crate) fn all_links(&self) -> &[Link] {
        &self.links
    }

    /// The topics in use, each with how many users are in it.
    pub(crate) fn all_topics(&self) -> Vec<(Topic, usize)> {
        let mut topics = std::collections::BTreeMap::<Topic, usize>::new();
        for user in self.users.values() {
            *topics.entry(user.topic.clone()).or_insert(0) += 1;
        }
        topics.into_iter().collect()
    }

    /// Get recent history records, optionally filtered by topic.
    pub(crate) fn recent_history(
        &self,
        topic_filter: Option<&Topic>,
        limit: usize,
    ) -> Vec<&HistoryRecord> {
        self.history
            .iter()
            .rev()
            .filter(|h| match topic_filter {
                Some(topic) => &h.topic == topic,
                None => true,
            })
            .take(limit)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod cycle;

    fn at(call: &str, node: &str) -> (station::Id, station::Id) {
        (station::Id::parse(call).unwrap(), station::Id::parse(node).unwrap())
    }

    fn id(text: &str) -> station::Id {
        station::Id::parse(text).unwrap()
    }

    fn test_config() -> Config {
        Config {
            enabled: true,
            node_id: station::Id::parse("N7LEM").unwrap(),
            node_alias: Some(netrom::Alias::parse("TEST").unwrap()),
            welcome_msg: "Welcome!".to_string(),
            links: vec![],
        }
    }

    fn test_config_with_link() -> Config {
        Config {
            enabled: true,
            node_id: station::Id::parse("N7LEM").unwrap(),
            node_alias: Some(netrom::Alias::parse("TEST").unwrap()),
            welcome_msg: "Welcome!".to_string(),
            links: vec![LinkCfg {
                id: station::Id::parse("VK2DOT").unwrap(),
                alias: Some(netrom::Alias::parse("RAZOR").unwrap()),
            }],
        }
    }

    struct Linked2 {
        engine: Engine,
        links: [mpsc::Receiver<Outbound>; 2],
        local: mpsc::Receiver<String>,
        user: UserId,
    }

    fn framed(frame: Frame) -> Outbound {
        Outbound::Message(LinkMessage::Frame(frame))
    }

    fn line(text: &str) -> Outbound {
        Outbound::Message(LinkMessage::Handshake(text.to_string()))
    }

    fn drain<T>(rx: &mut mpsc::Receiver<T>) -> Vec<T> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn heard(engine: &mut Engine, link: u32, frame: Frame) {
        engine.link_message_received(LinkId(link), LinkMessage::Frame(frame));
    }

    fn linked_to_two() -> Linked2 {
        let mut config = test_config_with_link();
        config.links.push(LinkCfg { id: id("VK2RZA"), alias: None });
        let mut engine = Engine::new(config);
        let (tx0, mut rx0) = mpsc::channel(64);
        let (tx1, mut rx1) = mpsc::channel(64);
        engine.set_link_tx(LinkId(0), tx0);
        engine.set_link_tx(LinkId(1), tx1);
        for link in [LinkId(0), LinkId(1)] {
            engine.link_connected(link);
            engine.link_message_received(link, LinkMessage::Handshake("OK".to_string()));
        }
        heard(&mut engine, 0, protocol::frame_join(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT"));
        heard(&mut engine, 1, protocol::frame_join(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK"));
        let (tx, local) = mpsc::channel(64);
        let (user, _) = engine.user_login(&id("K1LOC"), "Loc", "", tx).unwrap();
        drain(&mut rx0);
        drain(&mut rx1);
        Linked2 { engine, links: [rx0, rx1], local, user }
    }

    #[test]
    fn a_message_heard_on_two_links_is_shown_and_relayed_once() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();
        let said = protocol::frame_data(&id("VK2DOT"), &id("W1AW"), "Hello");

        heard(&mut engine, 0, said.clone());
        heard(&mut engine, 1, said.clone());

        assert_eq!(drain(&mut local), vec!["W1AW: Hello\n".to_string()]);
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![framed(said)]);
    }

    #[test]
    fn a_message_from_a_user_not_known_is_neither_shown_nor_relayed() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();

        heard(&mut engine, 0, protocol::frame_data(&id("VK2DOT"), &id("K1XX"), "Hi"));

        assert_eq!(drain(&mut local), Vec::<String>::new());
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![]);
    }

    #[test]
    fn a_frame_from_a_node_not_known_is_dropped() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();

        heard(&mut engine, 0, protocol::frame_join(&id("KB9ZZZ"), &id("W9X"), "Al", "IL"));

        assert_eq!(drain(&mut local), Vec::<String>::new());
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![]);
        assert!(!engine.users.contains_key(&at("W9X", "KB9ZZZ")));
    }

    #[test]
    fn a_join_for_a_user_already_known_is_not_relayed() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();

        heard(&mut engine, 0, protocol::frame_join(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT"));

        assert_eq!(drain(&mut local), Vec::<String>::new());
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![]);
    }

    #[test]
    fn a_leave_for_a_user_not_known_is_not_relayed() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();

        heard(&mut engine, 0, protocol::frame_leave(&id("VK2DOT"), &id("K1XX"), "Al", "IL"));

        assert_eq!(drain(&mut local), Vec::<String>::new());
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![]);
    }

    #[test]
    fn a_topic_frame_is_relayed_only_when_it_changes_a_known_users_topic() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();
        let moved = protocol::frame_topic(&id("VK2DOT"), &id("W1AW"), "DX");

        heard(&mut engine, 0, moved.clone());
        heard(&mut engine, 0, moved.clone());
        heard(&mut engine, 0, protocol::frame_topic(&id("VK2DOT"), &id("K1XX"), "DX"));

        assert_eq!(drain(&mut local), vec!["*** W1AW changed topic to DX\n".to_string()]);
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![framed(moved)]);
    }

    #[test]
    fn a_node_link_frame_is_relayed_only_for_a_node_not_known() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();
        let heard_of = protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, "");

        heard(&mut engine, 0, heard_of.clone());
        heard(&mut engine, 0, heard_of.clone());

        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![framed(heard_of)]);
    }

    #[test]
    fn a_frame_is_not_relayed_toward_a_link_on_which_its_node_is_known() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();

        heard(&mut engine, 1, protocol::frame_join(&id("VK2DOT"), &id("K2BBB"), "Bea", "NY"));

        assert_eq!(drain(&mut local), vec!["*** K2BBB (VK2DOT) has joined the chat\n".to_string()]);
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![]);
    }

    #[test]
    fn a_node_unlink_frame_counts_only_on_the_link_that_knows_the_node() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();

        heard(&mut engine, 1, protocol::frame_node_unlink(&id("VK2RZA"), &id("VK2DOT")));
        assert_eq!(drain(&mut rx0), vec![]);
        assert!(engine.nodes.contains_key(&id("VK2DOT")));

        heard(&mut engine, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
        drain(&mut rx1);
        let gone = protocol::frame_node_unlink(&id("VK2DOT"), &id("KB1XYZ"));
        heard(&mut engine, 0, gone.clone());
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![framed(gone)]);
        assert!(!engine.nodes.contains_key(&id("KB1XYZ")));
    }

    #[test]
    fn a_message_goes_only_to_links_with_a_user_in_its_topic() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, user } = linked_to_two();
        heard(&mut engine, 1, protocol::frame_topic(&id("VK2RZA"), &id("G4ABC"), "DX"));
        drain(&mut rx0);
        drain(&mut local);

        engine.user_input(user, "hi");
        heard(&mut engine, 0, protocol::frame_data(&id("VK2DOT"), &id("W1AW"), "Hello"));

        assert_eq!(
            drain(&mut rx0),
            vec![framed(protocol::frame_data(&id("N7LEM"), &id("K1LOC"), "hi"))]
        );
        assert_eq!(drain(&mut rx1), vec![]);
    }

    #[test]
    fn a_lost_link_forgets_and_tells_the_others_of_everyone_learned_on_it() {
        let Linked2 { mut engine, links: [_, mut rx1], mut local, .. } = linked_to_two();
        heard(&mut engine, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
        heard(&mut engine, 0, protocol::frame_join(&id("KB1XYZ"), &id("K1ABC"), "Al", "IL"));
        drain(&mut rx1);
        drain(&mut local);

        engine.link_disconnected(LinkId(0));

        assert_eq!(
            drain(&mut rx1),
            vec![
                framed(protocol::frame_leave(&id("KB1XYZ"), &id("K1ABC"), "Al", "IL")),
                framed(protocol::frame_leave(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT")),
                framed(protocol::frame_node_unlink(&id("N7LEM"), &id("KB1XYZ"))),
                framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2DOT"))),
            ]
        );
        assert_eq!(
            drain(&mut local),
            vec![
                "*** K1ABC has left (link lost)\n".to_string(),
                "*** W1AW has left (link lost)\n".to_string()
            ]
        );
        assert_eq!(
            engine.users.keys().cloned().collect::<Vec<_>>(),
            vec![at("G4ABC", "VK2RZA"), at("K1LOC", "N7LEM")]
        );
        assert_eq!(engine.nodes.keys().cloned().collect::<Vec<_>>(), vec![id("VK2RZA")]);
    }

    #[test]
    #[ignore = "usrv-6so.189.52: a link closed as a loop is not told to its task as one"]
    fn a_node_heard_of_on_a_second_link_is_a_loop_and_that_link_is_closed() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();
        heard(&mut engine, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
        drain(&mut rx1);

        heard(&mut engine, 1, protocol::frame_node_link(&id("VK2RZA"), &id("KB1XYZ"), None, ""));
        heard(&mut engine, 1, protocol::frame_join(&id("VK2RZA"), &id("G5NEW"), "Ann", "UK"));

        assert_eq!(
            drain(&mut rx1),
            vec![
                line("Link closed: KB1XYZ is already known to N7LEM through VK2DOT."),
                Outbound::Close(Ending::Looped)
            ]
        );
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut local), Vec::<String>::new());
        assert_eq!(
            engine.nodes[&id("KB1XYZ")].refs.keys().copied().collect::<Vec<_>>(),
            vec![LinkId(0)]
        );
        assert!(!engine.users.contains_key(&at("G5NEW", "VK2RZA")));
    }

    #[test]
    #[ignore = "usrv-6so.189.52: a link closed as a loop is not told to its task as one"]
    fn a_node_heard_of_on_an_earlier_link_closes_the_later_link_it_was_known_on() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();
        heard(&mut engine, 1, protocol::frame_node_link(&id("VK2RZA"), &id("KB1XYZ"), None, ""));
        drain(&mut rx0);

        heard(&mut engine, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));

        assert_eq!(
            drain(&mut rx1),
            vec![
                line("Link closed: KB1XYZ is now heard of by N7LEM through VK2DOT."),
                Outbound::Close(Ending::Looped)
            ]
        );
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(
            engine.nodes[&id("KB1XYZ")].refs.keys().copied().collect::<Vec<_>>(),
            vec![LinkId(1)]
        );

        engine.link_disconnected(LinkId(1));

        assert_eq!(
            drain(&mut rx0),
            vec![
                framed(protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK")),
                framed(protocol::frame_node_unlink(&id("N7LEM"), &id("KB1XYZ"))),
                framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2RZA"))),
            ]
        );
        assert!(!engine.nodes.contains_key(&id("KB1XYZ")));
    }

    #[test]
    fn a_lost_link_does_not_unlink_a_node_still_known_on_another_link() {
        let mut config = test_config_with_link();
        config.links.push(LinkCfg { id: id("VK2RZA"), alias: None });
        config.links.push(LinkCfg { id: id("G0CCC"), alias: None });
        let mut engine = Engine::new(config);
        let mut rxs: Vec<_> = (0..3)
            .map(|link| {
                let (tx, rx) = mpsc::channel(64);
                engine.set_link_tx(LinkId(link), tx);
                engine.link_connected(LinkId(link));
                engine.link_message_received(LinkId(link), LinkMessage::Handshake("OK".into()));
                rx
            })
            .collect();
        heard(&mut engine, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
        heard(&mut engine, 1, protocol::frame_join(&id("KB1XYZ"), &id("K5ZZZ"), "Zed", "TX"));
        for rx in &mut rxs {
            drain(rx);
        }

        engine.link_disconnected(LinkId(0));

        assert_eq!(
            drain(&mut rxs[2]),
            vec![framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2DOT")))]
        );
        assert_eq!(
            engine.nodes.keys().cloned().collect::<Vec<_>>(),
            vec![id("G0CCC"), id("KB1XYZ"), id("VK2RZA")]
        );
    }

    #[test]
    #[ignore = "usrv-6so.189.52: a link closed as a loop is not told to its task as one"]
    fn this_node_heard_of_on_a_link_is_a_loop_and_that_link_is_closed() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();

        heard(&mut engine, 1, protocol::frame_node_link(&id("VK2RZA"), &id("N7LEM"), None, ""));

        assert_eq!(
            drain(&mut rx1),
            vec![
                line("Link closed: N7LEM is this node, heard of through VK2RZA."),
                Outbound::Close(Ending::Looped)
            ]
        );
        assert_eq!(drain(&mut rx0), vec![]);
    }

    #[test]
    fn a_leave_for_a_user_heard_on_another_link_is_answered_with_that_user() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();

        heard(&mut engine, 1, protocol::frame_leave(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT"));

        assert_eq!(
            drain(&mut rx1),
            vec![
                framed(protocol::frame_node_link(
                    &id("N7LEM"),
                    &id("VK2DOT"),
                    Some(&netrom::Alias::parse("RAZOR").unwrap()),
                    ""
                )),
                framed(protocol::frame_join(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT")),
                framed(protocol::frame_topic(&id("VK2DOT"), &id("W1AW"), "General")),
            ]
        );
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut local), Vec::<String>::new());
        assert_eq!(engine.users[&at("W1AW", "VK2DOT")].via, Via::Link(LinkId(0)));
    }

    #[test]
    fn a_leave_for_a_user_here_is_answered_with_that_user() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();

        heard(&mut engine, 1, protocol::frame_leave(&id("N7LEM"), &id("K1LOC"), "Loc", ""));

        assert_eq!(
            drain(&mut rx1),
            vec![
                framed(protocol::frame_join(&id("N7LEM"), &id("K1LOC"), "Loc", "")),
                framed(protocol::frame_topic(&id("N7LEM"), &id("K1LOC"), "General")),
            ]
        );
        assert_eq!(drain(&mut rx0), vec![]);
        assert!(engine.users.contains_key(&at("K1LOC", "N7LEM")));
    }

    #[test]
    fn an_unlink_for_a_node_known_on_another_link_is_answered_with_that_node() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();

        heard(&mut engine, 1, protocol::frame_node_unlink(&id("VK2RZA"), &id("VK2DOT")));

        assert_eq!(
            drain(&mut rx1),
            vec![framed(protocol::frame_node_link(
                &id("N7LEM"),
                &id("VK2DOT"),
                Some(&netrom::Alias::parse("RAZOR").unwrap()),
                ""
            ))]
        );
        assert_eq!(drain(&mut rx0), vec![]);
        assert!(engine.nodes.contains_key(&id("VK2DOT")));
    }

    #[test]
    fn a_lost_link_keeps_a_user_whose_node_is_known_on_another_link() {
        let Linked2 { mut engine, links: [mut rx0, _], mut local, .. } = linked_to_two();
        heard(&mut engine, 1, protocol::frame_join(&id("VK2DOT"), &id("K2BBB"), "Bea", "NY"));
        drain(&mut rx0);
        drain(&mut local);

        engine.link_disconnected(LinkId(1));

        assert_eq!(
            drain(&mut rx0),
            vec![
                framed(protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK")),
                framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2RZA"))),
            ]
        );
        assert_eq!(drain(&mut local), vec!["*** G4ABC has left (link lost)\n".to_string()]);
        assert_eq!(
            engine.users.keys().cloned().collect::<Vec<_>>(),
            vec![at("K1LOC", "N7LEM"), at("K2BBB", "VK2DOT"), at("W1AW", "VK2DOT")]
        );
        assert_eq!(engine.users[&at("K2BBB", "VK2DOT")].via, Via::Link(LinkId(0)));
        assert_eq!(engine.nodes[&id("VK2DOT")].refs.get(&LinkId(0)).map(|n| n.get()), Some(3));
    }

    #[test]
    fn user_login_success() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, welcome) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();
        assert_eq!(id, UserId(1));
        assert_eq!(
            welcome,
            "Welcome!\nHello W1AW, welcome to N7LEM chat\nType /H for help\nUsers:\n  W1AW\n"
        );
    }

    #[test]
    fn user_login_creates_user_entry() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let _ = engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();
        assert!(engine.users.contains_key(&at("W1AW", "N7LEM")));
    }

    #[test]
    fn user_logout_removes_entry() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();
        engine.user_logout(id);
        assert!(!engine.users.contains_key(&at("W1AW", "N7LEM")));
        assert!(!engine.local_users.contains_key(&id));
    }

    #[test]
    fn user_input_broadcast() {
        let mut engine = Engine::new(test_config());
        let (tx1, _rx1) = mpsc::channel(16);
        let (tx2, mut rx2) = mpsc::channel(16);
        let (id1, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx1).unwrap();
        let (_id2, _) =
            engine.user_login(&station::Id::parse("N7LEM-2").unwrap(), "Test", "", tx2).unwrap();
        engine.user_input(id1, "Hello!");
        // User 2 should receive the message
        let msg = rx2.try_recv().unwrap();
        assert_eq!(msg, "W1AW: Hello!\n");
    }

    #[test]
    fn topic_change() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        let resp = engine.user_input(id, "/T General").unwrap();
        assert_eq!(resp, "Topic changed to: General\n  W1AW\n");

        let user = engine.users.get(&at("W1AW", "N7LEM")).unwrap();
        assert_eq!(user.topic, "General");
    }

    #[test]
    fn join_is_topic() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        assert_eq!(engine.user_input(id, "/J DX").unwrap(), "Topic changed to: DX\n  W1AW\n");
        assert_eq!(engine.users.get(&at("W1AW", "N7LEM")).unwrap().topic, "DX");
        assert_eq!(engine.all_topics(), vec![(Topic::new("DX"), 1)]);
        assert_eq!(engine.user_input(id, "/JOIN").unwrap(), "Topics:\n  DX (1 users)\n");
    }

    #[test]
    fn list_topics() {
        let mut engine = Engine::new(test_config());
        let (tx1, _rx1) = mpsc::channel(16);
        let (tx2, _rx2) = mpsc::channel(16);
        let (id1, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx1).unwrap();
        let (_id2, _) =
            engine.user_login(&station::Id::parse("N7LEM-2").unwrap(), "Test", "", tx2).unwrap();

        engine.user_input(id1, "/T DX");
        let resp = engine.user_input(id1, "/T").unwrap();
        assert_eq!(resp, "Topics:\n  DX (1 users)\n  General (1 users)\n");
    }

    #[test]
    fn private_message_local() {
        let mut engine = Engine::new(test_config());
        let (tx1, _rx1) = mpsc::channel(16);
        let (tx2, mut rx2) = mpsc::channel(16);
        let (id1, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx1).unwrap();
        let (_id2, _) =
            engine.user_login(&station::Id::parse("N7LEM-2").unwrap(), "Test", "", tx2).unwrap();

        let resp = engine.user_input(id1, "/S N7LEM-2 Hello private").unwrap();
        assert_eq!(resp, "Private to N7LEM-2: Hello private\n");

        let msg = rx2.try_recv().unwrap();
        assert_eq!(msg, "*** Private from W1AW: Hello private\n");
    }

    #[test]
    fn set_name_and_qth() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        let resp = engine.user_input(id, "/N John Smith").unwrap();
        assert_eq!(resp, "Name set to: John Smith\n");

        let resp = engine.user_input(id, "/Q Sydney").unwrap();
        assert_eq!(resp, "QTH set to: Sydney\n");
    }

    #[test]
    fn toggle_echo() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        let resp = engine.user_input(id, "/E").unwrap();
        assert_eq!(resp, "Echo: ON\n");

        let resp = engine.user_input(id, "/E").unwrap();
        assert_eq!(resp, "Echo: OFF\n");
    }

    #[test]
    fn help_command() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        assert_eq!(
            engine.user_input(id, "/H").unwrap(),
            "Chat commands:\n  /T[OPIC]      Join a topic, or list them\n  /U[SERS]      List users in this topic\n  /J[OIN]       Join a topic, or list them\n  /S[END]       Send a private message\n  /N[AME]       Show or set your name\n  /Q[TH]        Show or set your QTH\n  /E[CHO]       Toggle echo of your own lines\n  /A[LERT]      Toggle bells\n  /SHOWN[AMES]  Toggle name display\n  /TI[ME]       Toggle timestamps\n  /K[NOWN]      Show known nodes\n  /P[ORTS]      Show link status\n  /HI[STORY]    Show the last so many minutes\n  /F[ORCE]      Force link reconnect\n  /H[ELP]       Show this help\n  /B[YE]        Leave chat\n  /QUIT         Disconnect from the node\n  /?            help\n"
        );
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
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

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
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        let said = engine.user_input(id, "/NOSUCHTHING").unwrap();
        assert_eq!(said, "*** Unknown command: NOSUCHTHING\n");
    }

    #[test]
    fn known_nodes() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        assert_eq!(engine.user_input(id, "/K").unwrap(), "Known nodes:\n  N7LEM (TEST) *local*\n");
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
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        engine.user_input(id, "Test message");
        assert_eq!(
            engine.user_input(id, "/History 5").unwrap(),
            "History (last 5 min):\n*** W1AW (N7LEM) has joined the chat\nW1AW: Test message\n"
        );
    }

    #[test]
    fn history_takes_a_number_of_minutes_and_five_without_one() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        assert_eq!(
            engine.user_input(id, "/History many").unwrap(),
            "*** HISTORY: minutes takes an integer, not \"many\"\n"
        );
        assert_eq!(
            engine.user_input(id, "/History").unwrap(),
            "History (last 5 min):\n*** W1AW (N7LEM) has joined the chat\n"
        );
        assert_eq!(
            engine.user_input(id, "/History 4294967295").unwrap(),
            "History (last 4294967295 min):\n*** W1AW (N7LEM) has joined the chat\n"
        );
    }

    #[test]
    fn link_state_machine() {
        let engine = Engine::new(test_config_with_link());
        assert_eq!(engine.links.len(), 1);
        // Links start Connecting; the task connects them.
        assert_eq!(engine.links[0].life.name(), "Connecting");
    }

    #[test]
    fn link_connected_sends_rtl() {
        let mut engine = Engine::new(test_config_with_link());
        let (tx, mut rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);
        engine.links[0].life = Life::idle().connecting();

        engine.link_connected(LinkId(0));
        assert_eq!(engine.links[0].life.name(), "Greeting");

        // Should have sent *RTL
        let msg = rx.try_recv().expect("expected RTL message");
        assert_eq!(msg, line("*RTL"));
    }

    #[test]
    fn a_name_or_qth_a_user_sets_is_told_to_the_links() {
        let mut engine = Engine::new(test_config_with_link());
        let (link_tx, mut link_rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), link_tx);
        engine.links[0].life = Life::idle().connecting().session_up().answered();
        let (tx, _rx) = mpsc::channel(16);
        let (user, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();
        while link_rx.try_recv().is_ok() {}

        engine.user_input(user, "/name Hiram Percy");
        assert_eq!(
            link_rx.try_recv().unwrap(),
            framed(protocol::frame_user_info(&id("N7LEM"), &id("W1AW"), "Hiram Percy", ""))
        );
        engine.user_input(user, "/qth Hartford");
        assert_eq!(
            link_rx.try_recv().unwrap(),
            framed(protocol::frame_user_info(&id("N7LEM"), &id("W1AW"), "Hiram Percy", "Hartford"))
        );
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
        let user_key = at("W1AW", "VK2DOT");
        engine.users.insert(
            user_key.clone(),
            User {
                id: station::Id::parse("W1AW").unwrap(),
                name: "Hiram".to_string(),
                qth: String::new(),
                node: station::Id::parse("VK2DOT").unwrap(),
                topic: Topic::default(),
                prefs: Preferences::default(),
                time_connected: Instant::now(),
                via: Via::Link(LinkId(0)),
            },
        );

        engine.link_disconnected(LinkId(0));
        assert!(engine.links[0].life.is_idle());
        assert!(!engine.users.contains_key(&user_key));
    }

    #[test]
    fn gossip_relay_ignores_own_node() {
        let mut engine = Engine::new(test_config());
        let (tx, mut rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);

        let frame = protocol::frame_data(&id("N7LEM"), &id("W1AW"), "Hello");
        engine.link_message_received(LinkId(0), LinkMessage::Frame(frame));
        // Should not generate any relay actions (node == our_node)
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn state_tell_sends_users() {
        let mut engine = Engine::new(test_config_with_link());
        let (user_tx, _user_rx) = mpsc::channel(16);
        let _ =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", user_tx).unwrap();

        let (link_tx, mut link_rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), link_tx);

        engine.state_tell(LinkId(0));

        assert_eq!(
            link_rx.try_recv(),
            Ok(framed(protocol::frame_join(&id("N7LEM"), &id("W1AW"), "Hiram", "")))
        );
        assert_eq!(
            link_rx.try_recv(),
            Ok(framed(protocol::frame_topic(&id("N7LEM"), &id("W1AW"), "General")))
        );
        assert_eq!(link_rx.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    }

    #[test]
    fn ports_command() {
        let mut engine = Engine::new(test_config_with_link());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        // Links start in Connecting state (immediate connect queued).
        assert_eq!(
            engine.user_input(id, "/P").unwrap(),
            "Chat links:\n  VK2DOT (RAZOR) \u{2014} Connecting\n"
        );
    }

    #[test]
    fn send_missing_args() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        assert_eq!(engine.user_input(id, "/S").unwrap(), "*** Usage: S[END] call text\n");
    }

    #[test]
    fn send_user_not_found() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();

        assert_eq!(engine.user_input(id, "/S NOBODY hello").unwrap(), "User NOBODY not found\n");
    }

    // ====================================================================
    // Event-driven backoff tests (z07.5.1)
    // ====================================================================

    #[test]
    fn a_link_that_drops_and_comes_back_is_linked_again() {
        // link_connected on an Idle link stayed Idle, so a link that
        // had ever dropped relayed nothing outbound after reconnecting.
        let mut engine = Engine::new(test_config_with_link());
        let (tx, mut rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);
        engine.link_connected(LinkId(0));
        engine.link_message_received(LinkId(0), LinkMessage::Handshake("OK".to_string()));
        assert_eq!(engine.links[0].life, Life::Linked(Linked));
        assert_eq!(drain(&mut rx), vec![line("*RTL"), Outbound::Linked]);

        engine.link_disconnected(LinkId(0));
        assert_eq!(engine.links[0].life, Life::Idle(Idle));

        engine.link_connected(LinkId(0));
        assert_eq!(engine.links[0].life, Life::Greeting(Greeting), "greeting again");
        assert_eq!(drain(&mut rx), vec![line("*RTL")]);
        engine.link_message_received(LinkId(0), LinkMessage::Handshake("OK".to_string()));
        assert_eq!(engine.links[0].life, Life::Linked(Linked));
    }

    #[test]
    fn a_failed_connect_leaves_the_link_idle() {
        let mut engine = Engine::new(test_config_with_link());
        engine.link_connect_failed(LinkId(0));
        assert_eq!(engine.links[0].life, Life::Idle(Idle));
    }

    #[test]
    fn a_link_whose_first_connect_failed_greets_when_it_connects() {
        let mut engine = Engine::new(test_config_with_link());
        let (tx, mut rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);
        engine.link_connect_failed(LinkId(0));

        engine.link_connected(LinkId(0));

        assert_eq!(drain(&mut rx), vec![line("*RTL")]);
    }

    #[test]
    fn an_answered_link_that_sends_rtl_is_linked_and_told_the_state() {
        let mut engine = Engine::new(test_config_with_link());
        let (tx, mut rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);
        let (user_tx, _user_rx) = mpsc::channel(16);
        let _ = engine.user_login(&id("W1AW"), "Hiram", "", user_tx).unwrap();

        engine.link_answered(LinkId(0));
        assert_eq!(engine.links[0].life.name(), "Answering");
        assert_eq!(drain(&mut rx), vec![]);

        engine.link_message_received(LinkId(0), LinkMessage::Handshake("*RTL".to_string()));
        assert_eq!(
            drain(&mut rx),
            vec![
                line("OK"),
                framed(protocol::frame_join(&id("N7LEM"), &id("W1AW"), "Hiram", "")),
                framed(protocol::frame_topic(&id("N7LEM"), &id("W1AW"), "General")),
                Outbound::Linked,
                framed(protocol::frame_keepalive(
                    &id("N7LEM"),
                    &id("VK2DOT"),
                    &format!("noded-{}", env!("CARGO_PKG_VERSION"))
                )),
            ]
        );
        assert_eq!(engine.links[0].life, Life::Linked(Linked));
    }

    #[test]
    fn an_answered_link_from_a_node_already_known_is_refused() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();
        engine.link_disconnected(LinkId(0));
        heard(&mut engine, 1, protocol::frame_node_link(&id("VK2RZA"), &id("VK2DOT"), None, ""));
        drain(&mut rx0);
        drain(&mut rx1);

        engine.link_answered(LinkId(0));
        engine.link_message_received(LinkId(0), LinkMessage::Handshake("*RTL".to_string()));

        assert_eq!(
            drain(&mut rx0),
            vec![line("Link refused: VK2DOT is already known to N7LEM."), Outbound::Close(Ending::Refused)]
        );
        assert_eq!(drain(&mut rx1), vec![]);
        assert_eq!(engine.links[0].life, Life::Idle(Idle));
    }

    #[test]
    fn an_answered_link_that_says_anything_but_rtl_is_closed() {
        let mut engine = Engine::new(test_config_with_link());
        let (tx, mut rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);
        engine.link_answered(LinkId(0));

        let sid = LinkMessage::Handshake("[BPQChatServer-6.0.25.1]".to_string());
        engine.link_message_received(LinkId(0), sid);
        assert_eq!(drain(&mut rx), vec![]);

        engine.link_message_received(LinkId(0), LinkMessage::Handshake("hello".to_string()));
        assert_eq!(
            drain(&mut rx),
            vec![line("Unexpected line on a chat link; disconnecting."), Outbound::Close(Ending::Refused)]
        );
        assert_eq!(engine.links[0].life, Life::Idle(Idle));
    }

    #[test]
    fn a_private_message_goes_only_to_the_link_its_target_was_learned_on() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], user, .. } = linked_to_two();

        assert_eq!(engine.user_input(user, "/S G4ABC hi"), Some("Private to G4ABC: hi\n".into()));

        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(
            drain(&mut rx1),
            vec![framed(protocol::frame_send(&id("N7LEM"), &id("K1LOC"), &id("G4ABC"), "hi"))]
        );
    }

    #[test]
    fn a_private_message_from_or_to_a_user_not_known_is_not_relayed() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();

        heard(&mut engine, 0, protocol::frame_send(&id("VK2DOT"), &id("K1XX"), &id("G4ABC"), "a"));
        heard(&mut engine, 0, protocol::frame_send(&id("VK2DOT"), &id("W1AW"), &id("K9ZZZ"), "b"));

        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![]);
    }

    #[test]
    fn a_keepalive_records_the_version_against_the_node_that_sent_it() {
        let Linked2 { mut engine, user, .. } = linked_to_two();

        heard(&mut engine, 0, protocol::frame_keepalive(&id("VK2DOT"), &id("N7LEM"), "6.0.25.1"));

        assert_eq!(
            engine.user_input(user, "/K").unwrap(),
            "Known nodes:\n  N7LEM (TEST) *local*\n  VK2DOT (RAZOR) v6.0.25.1\n  VK2RZA () v?\n"
        );
    }

    #[test]
    fn a_local_user_who_says_the_same_line_twice_is_heard_twice() {
        let Linked2 { mut engine, links: [mut rx0, _], user, .. } = linked_to_two();
        let said = framed(protocol::frame_data(&id("N7LEM"), &id("K1LOC"), "hi"));

        engine.user_input(user, "hi");
        engine.user_input(user, "hi");

        assert_eq!(drain(&mut rx0), vec![said.clone(), said]);
    }

    #[test]
    fn a_callsign_in_chat_at_another_node_is_refused() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();
        let (tx, _rx) = mpsc::channel(16);

        assert_eq!(
            engine.user_login(&id("W1AW"), "Hiram", "", tx),
            Err("*** W1AW is already in chat at VK2DOT.\n".to_string())
        );
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![]);
        assert_eq!(engine.users[&at("W1AW", "VK2DOT")].via, Via::Link(LinkId(0)));
    }

    #[test]
    fn a_callsign_that_joins_again_here_closes_its_older_session() {
        let Linked2 { mut engine, links: [mut rx0, _], mut local, .. } = linked_to_two();
        let (tx, _rx) = mpsc::channel(16);

        let (_, welcome) = engine.user_login(&id("K1LOC"), "Loc", "", tx).unwrap();

        assert_eq!(
            welcome,
            "*** Your other chat session here is closed.\nWelcome!\nHello K1LOC, welcome to N7LEM chat\nType /H for help\nUsers:\n  G4ABC @ VK2RZA\n  K1LOC\n  W1AW @ VK2DOT\n"
        );
        assert_eq!(
            drain(&mut rx0),
            vec![
                framed(protocol::frame_leave(&id("N7LEM"), &id("K1LOC"), "Loc", "")),
                framed(protocol::frame_join(&id("N7LEM"), &id("K1LOC"), "Loc", "")),
            ]
        );
        assert_eq!(drain(&mut local), Vec::<String>::new());
        assert_eq!(local.try_recv(), Err(mpsc::error::TryRecvError::Disconnected));
        assert_eq!(engine.local_user_count(), 1);
    }

    #[test]
    fn a_topic_named_in_another_case_is_the_same_topic() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, user } = linked_to_two();

        assert_eq!(
            engine.user_input(user, "/T general").unwrap(),
            "Topic changed to: General\n  G4ABC @ VK2RZA\n  K1LOC\n  W1AW @ VK2DOT\n"
        );
        heard(&mut engine, 0, protocol::frame_topic(&id("VK2DOT"), &id("W1AW"), "GENERAL"));

        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(drain(&mut rx1), vec![]);
        assert_eq!(drain(&mut local), Vec::<String>::new());
        assert_eq!(engine.all_topics(), vec![(Topic::default(), 3)]);
    }

    #[test]
    fn a_link_whose_node_is_known_is_not_dialed() {
        let Linked2 { mut engine, links: [mut rx0, _], .. } = linked_to_two();
        engine.link_disconnected(LinkId(0));
        assert!(engine.may_dial(LinkId(0)));
        heard(&mut engine, 1, protocol::frame_node_link(&id("VK2RZA"), &id("VK2DOT"), None, ""));
        drain(&mut rx0);

        assert!(!engine.may_dial(LinkId(0)));
        assert_eq!(engine.links[0].life, Life::Idle(Idle));
        assert_eq!(drain(&mut rx0), vec![]);
    }

    #[test]
    #[ignore = "usrv-6so.189.52: a link closed as a loop is not told to its task as one"]
    fn ok_from_a_node_that_became_known_meanwhile_drops_the_link() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();
        engine.link_disconnected(LinkId(0));
        engine.link_connected(LinkId(0));
        heard(&mut engine, 1, protocol::frame_node_link(&id("VK2RZA"), &id("VK2DOT"), None, ""));
        drain(&mut rx0);
        drain(&mut rx1);

        engine.link_message_received(LinkId(0), LinkMessage::Handshake("OK".to_string()));

        assert_eq!(drain(&mut rx0), vec![Outbound::Close(Ending::Looped)]);
        assert_eq!(drain(&mut rx1), vec![]);
        assert_eq!(engine.links[0].life, Life::Idle(Idle));
    }

    #[test]
    fn rtl_on_a_link_usrv_dialed_is_not_answered() {
        let mut engine = Engine::new(test_config_with_link());
        let (tx, mut rx) = mpsc::channel(16);
        engine.set_link_tx(LinkId(0), tx);
        engine.link_connected(LinkId(0));
        drain(&mut rx);

        engine.link_message_received(LinkId(0), LinkMessage::Handshake("*RTL".to_string()));

        assert_eq!(drain(&mut rx), vec![]);
        assert_eq!(engine.links[0].life, Life::Greeting(Greeting));
    }

    #[test]
    fn an_answered_circuit_replaces_the_link_it_had() {
        let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();

        engine.link_answered(LinkId(0));

        assert_eq!(engine.links[0].life.name(), "Answering");
        assert_eq!(drain(&mut rx0), vec![]);
        assert_eq!(
            drain(&mut rx1),
            vec![
                framed(protocol::frame_leave(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT")),
                framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2DOT"))),
            ]
        );
        assert!(!engine.users.contains_key(&at("W1AW", "VK2DOT")));
    }

    #[test]
    fn force_marks_idle_links_connecting_and_asks_for_the_tasks_to_be_woken() {
        let mut engine = Engine::new(test_config_with_link());
        engine.links[0].life = Life::idle();
        assert!(!engine.take_link_wake());

        let (tx, _rx) = mpsc::channel(16);
        let (id, _) =
            engine.user_login(&station::Id::parse("W1AW").unwrap(), "Hiram", "", tx).unwrap();
        assert_eq!(engine.user_input(id, "/F"), Some("Link reconnect forced\n".to_string()));
        assert_eq!(engine.links[0].life, Life::Connecting(Connecting));
        assert!(engine.take_link_wake());
        assert!(!engine.take_link_wake(), "asked once");
    }

    #[test]
    fn timer_tick_does_not_connect() {
        let mut engine = Engine::new(test_config_with_link());
        engine.links[0].life = Life::idle();
        engine.timer_tick();
        assert!(engine.links[0].life.is_idle());
    }

    #[test]
    fn every_configured_link_is_one_the_task_runs() {
        let engine = Engine::new(test_config_with_link());
        let links: Vec<_> = engine.links().collect();
        assert_eq!(links, vec![(LinkId(0), &station::Id::parse("VK2DOT").unwrap())]);
    }
    #[tokio::test(start_paused = true)]
    async fn a_repeated_message_is_a_duplicate_only_within_its_ttl() {
        let mut engine = Engine::new(test_config());
        assert!(!engine.is_duplicate(&id("W1AW"), "Hello"));
        tokio::time::advance(std::time::Duration::from_secs(DUP_TTL_SECS)).await;
        assert!(engine.is_duplicate(&id("W1AW"), "Hello"), "still within the ttl");
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        assert!(!engine.is_duplicate(&id("W1AW"), "Hello"), "the ttl has passed");
    }

    #[tokio::test(start_paused = true)]
    async fn the_history_shows_only_the_minutes_asked_for() {
        let mut engine = Engine::new(test_config());
        let (tx, _rx) = mpsc::channel(16);
        let (user, _) = engine.user_login(&id("W1AW"), "Hiram", "", tx).unwrap();
        engine.user_input(user, "an old word");
        tokio::time::advance(std::time::Duration::from_secs(6 * 60)).await;
        engine.user_input(user, "a new word");
        assert_eq!(
            engine.user_input(user, "/History 5").unwrap(),
            "History (last 5 min):\nW1AW: a new word\n"
        );
    }
}
