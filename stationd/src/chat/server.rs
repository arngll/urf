// SPDX-License-Identifier: ISC

//! The chat server, which owns all chat state and implements the chat
//! protocol.
//!
//! The chat task owns the `Server`, which handles:
//! - the link protocol (the RTL handshake, state synchronization and
//!   keepalives)
//! - relaying frames from one link to the others
//! - duplicate suppression (a line from the same user with the same first
//!   99 characters within 5 seconds)
//!
//! The server sends and receives structured [`LinkMessage`] values, each
//! a `Frame` or a `Handshake`.  The link task encodes them for the wire,
//! where `\r` ends each one, and reassembles what it receives.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZeroUsize;
use tokio::time::Instant;

use lru::LruCache;

use crate::backlog;
use crate::chat::roster::Roster;
use crate::chat::types::*;
use urf::chat::message::{Message, MessageBody, Topic as Room};
use urf::chat::protocol::{self, Ending, Frame, FrameType, LinkMessage, Outbound};
use urf::config::services::Address;
use urf::station::conference::{
    Attributes, ChatLink, Event, Kind, KnownNode, Member, Node as Where, Topic,
};
use urf::types::netrom;
use urf::types::station;

/// Version string sent in keepalives and link handshakes.
pub(crate) const VERSION: &str = concat!("unode-", env!("CARGO_PKG_VERSION"));

/// Maximum number of duplicate cache entries.
const MAX_DUP_CACHE: NonZeroUsize = NonZeroUsize::new(10).unwrap();

/// Duplicate cache TTL in seconds.
const DUP_TTL_SECS: u64 = 5;

const POSTER_STAYS: std::time::Duration = std::time::Duration::from_secs(3);

/// Configuration for the chat system.
#[derive(Debug, Clone)]
pub(crate) struct Config {
    pub node_id: station::Id,
    pub alias: Option<netrom::Alias>,
    pub links: Vec<LinkCfg>,
}

impl Config {
    /// Build the chat configuration from the station's, or `None` if chat
    /// is not configured.
    pub(crate) fn from_station_config(config: &urf::config::Config) -> Option<Self> {
        let chat = config.services.as_ref()?.chat.as_ref()?;
        let call = chat.address.iter().find_map(|a| match a {
            Address::Ax25 { id, .. } => Some(*id),
            _ => None,
        });
        Some(Self {
            node_id: call.unwrap_or(config.station.id),
            alias: config.node_alias().copied(),
            links: chat.links.iter().map(|l| LinkCfg { id: l.remote, alias: l.alias }).collect(),
        })
    }
}

/// Configuration for a single chat link.
#[derive(Debug, Clone)]
pub(crate) struct LinkCfg {
    pub id: station::Id,
    pub alias: Option<netrom::Alias>,
}

pub(crate) struct Server {
    config: Config,

    /// All known users, keyed by (id, node).
    users: Roster,
    posters: HashMap<station::Id, Instant>,
    /// All known remote nodes, keyed by node id.
    nodes: BTreeMap<station::Id, Node>,
    heard_of: BTreeSet<station::Id>,
    /// The chat links, in the same order as `config.links`.
    links: Vec<Link>,

    /// Duplicate suppression cache.
    dup_cache: LruCache<(station::Id, String), Instant>,

    /// The queue of messages to send on each link, read by the link's task.
    link_txs: HashMap<LinkId, backlog::Writer<Outbound>>,

    published: Vec<(station::Id, Event)>,
}

fn member_of(user: &User) -> Member {
    Member {
        callsign: user.id.to_string(),
        node: Where::Remote(user.node.to_string()),
        attributes: Attributes {
            name: user.name.clone(),
            qth: user.qth.clone(),
            personal: String::new(),
        },
    }
}

impl Server {
    /// Create a new chat server from configuration.
    pub(crate) fn new(config: Config) -> Self {
        let links: Vec<Link> = config
            .links
            .iter()
            .enumerate()
            .map(|(i, _)| Link {
                id: LinkId(u32::try_from(i).expect("a configured link index fits a u32")),
                config_index: i,
                life: Life::Connecting,
                last_heard: Instant::now(),
                told: Told::default(),
            })
            .collect();

        Self {
            config,
            users: Roster::default(),
            posters: HashMap::new(),
            nodes: BTreeMap::new(),
            heard_of: BTreeSet::new(),
            links,
            dup_cache: LruCache::new(MAX_DUP_CACHE),
            link_txs: HashMap::new(),
            published: Vec::new(),
        }
    }

    /// This node's station ID.
    pub(crate) fn node_id(&self) -> station::Id {
        self.config.node_id
    }

    pub(crate) fn users(&self) -> Vec<User> {
        self.users.values().cloned().collect()
    }

    pub(crate) fn known_nodes(&self) -> Vec<KnownNode> {
        let here = KnownNode {
            id: self.config.node_id,
            alias: self.config.alias,
            version: Some(VERSION.to_owned()),
            local: true,
        };
        let heard = self.nodes.values().map(|node| KnownNode {
            id: node.id,
            alias: node.alias,
            version: node.version.clone(),
            local: false,
        });
        std::iter::once(here).chain(heard).collect()
    }

    pub(crate) fn circuits(&self) -> Vec<ChatLink> {
        self.links
            .iter()
            .map(|link| {
                let cfg = &self.config.links[link.config_index];
                ChatLink { id: cfg.id, alias: cfg.alias, state: link.life.name().to_owned() }
            })
            .collect()
    }

    pub(crate) fn link_states(&self) -> Vec<(station::Id, Life)> {
        self.links.iter().map(|link| (self.config.links[link.config_index].id, link.life)).collect()
    }

    pub(crate) fn topics(&self) -> Vec<(Room, usize)> {
        let mut topics: BTreeMap<Room, usize> = BTreeMap::new();
        for user in self.users.values() {
            *topics.entry(user.topic.clone()).or_default() += 1;
        }
        topics.into_iter().collect()
    }

    /// Every link that the task must run: its id and the node it connects
    /// to.
    pub(crate) fn links(&self) -> impl Iterator<Item = (LinkId, &station::Id)> {
        self.links.iter().map(|link| (link.id, &self.config.links[link.config_index].id))
    }

    pub(crate) fn take_published(&mut self) -> Vec<(station::Id, Event)> {
        std::mem::take(&mut self.published)
    }

    fn publish(&mut self, node: station::Id, event: Event) {
        self.published.push((node, event));
    }

    fn departed(&mut self, user: &User) {
        let departed =
            Event::Departed { topic: Topic::Chat(user.topic.clone()), member: member_of(user) };
        self.publish(user.node, departed);
    }

    // ========================================================================
    // Events from the hub about members at this node
    // ========================================================================

    fn here(&self, who: &station::Id) -> (station::Id, station::Id) {
        (*who, self.config.node_id)
    }

    pub(crate) fn arrived(&mut self, who: &station::Id, attributes: &Attributes, topic: Room) {
        if let Some(elsewhere) =
            self.users.values().find(|u| u.id == *who && u.node != self.config.node_id)
        {
            log::info!(
                "Chat: {who} is in chat at {} already; not told to the links",
                elsewhere.node
            );
            return;
        }
        self.posters.remove(who);
        self.changed(who, attributes);
        let user = User {
            id: *who,
            name: attributes.name.clone(),
            qth: attributes.qth.clone(),
            node: self.config.node_id,
            topic,
            via: Via::Local,
        };
        self.users.insert(self.here(who), user);
        self.tell_links();
    }

    pub(crate) fn posted(&mut self, who: &station::Id, room: Room, text: &str) {
        if self.posters.contains_key(who) {
            self.moved(who, room);
        } else if !self.users.contains_key(&self.here(who)) {
            let attributes = Attributes { name: who.to_string(), ..Attributes::default() };
            self.arrived(who, &attributes, room);
            self.posters.insert(*who, Instant::now() + POSTER_STAYS);
        }
        self.said(who, Kind::Line, text, None);
    }

    fn posters_leave(&mut self) {
        let now = Instant::now();
        let gone: Vec<station::Id> = self
            .posters
            .extract_if(|_, stays_until| *stays_until <= now)
            .map(|(who, _)| who)
            .collect();
        for who in gone {
            let key = self.here(&who);
            self.users.remove(&key);
        }
    }

    pub(crate) fn departed_here(&mut self, who: &station::Id, topic: &Room) {
        let key = self.here(who);
        if self.users.get(&key).is_some_and(|user| user.topic == *topic) {
            self.users.remove(&key);
            self.tell_links();
        }
    }

    pub(crate) fn moved(&mut self, who: &station::Id, to: Room) {
        let to = self.topic_named(to);
        if self.users.retopic(&self.here(who), to).is_some() {
            self.tell_links();
        }
    }

    pub(crate) fn changed(&mut self, who: &station::Id, attributes: &Attributes) {
        let key = self.here(who);
        if !self.users.rename(&key, &attributes.name, &attributes.qth) {
            return;
        }
        let frame =
            protocol::frame_user_info(&self.config.node_id, who, &attributes.name, &attributes.qth);
        self.send_to_all_links(&frame);
    }

    pub(crate) fn said(&mut self, who: &station::Id, kind: Kind, text: &str, to: Option<&str>) {
        let Some(user) = self.users.get(&self.here(who)) else { return };
        if kind == Kind::Notice {
            return;
        }
        let topic = user.topic.clone();
        let Some(to) = to else {
            let msg = Message {
                origin: *who,
                node: self.config.node_id,
                topic,
                body: MessageBody::Text(text.to_owned()),
            };
            let frame = Frame::from(&msg);
            self.send_to_links_where(&frame, |link| self.interested(link, &msg.topic));
            return;
        };
        let Some((dst, Via::Link(link))) = self
            .users
            .values()
            .find(|u| u.id.to_string().eq_ignore_ascii_case(to))
            .map(|u| (u.id, u.via))
        else {
            return;
        };
        let msg = Message {
            origin: *who,
            node: self.config.node_id,
            topic,
            body: MessageBody::Private { dst, text: text.to_owned() },
        };
        self.send_to_link(link, &Frame::from(&msg));
    }

    // ========================================================================
    // Link Protocol API
    // ========================================================================

    /// Process a message received from a link.
    pub(crate) fn link_message_received(&mut self, link_id: LinkId, msg: LinkMessage) {
        let Some(life) = self.find_link(link_id).map(|link| link.life) else { return };
        if life.is_answering() {
            self.answering(link_id, &msg);
        } else {
            self.heard(link_id, life, msg);
        }
    }

    fn heard(&mut self, link_id: LinkId, life: Life, msg: LinkMessage) {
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

    /// Record that an outgoing link connected, and send the *RTL
    /// handshake.
    pub(crate) fn link_connected(&mut self, link_id: LinkId, outbound: backlog::Writer<Outbound>) {
        self.link_txs.insert(link_id, outbound);
        if let Some(link) = self.find_link_mut(link_id) {
            // The link task has a new session, so the link starts again at
            // the greeting, whatever state we had recorded for it.
            link.life = Life::Greeting;
            link.last_heard = Instant::now();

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
            link.life = Life::Idle;
        }
        false
    }

    fn neighbor_known(&self, link_id: LinkId) -> bool {
        self.find_link(link_id)
            .is_some_and(|link| self.nodes.contains_key(&self.config.links[link.config_index].id))
    }

    pub(crate) fn may_replace(&self, link_id: LinkId) -> bool {
        self.find_link(link_id).is_none_or(|link| {
            link.life != Life::Greeting
                || self.config.links[link.config_index].id < self.config.node_id
        })
    }

    pub(crate) fn link_answered(&mut self, link_id: LinkId, outbound: backlog::Writer<Outbound>) {
        if self.find_link(link_id).is_some_and(|link| !link.life.is_idle()) {
            self.link_disconnected(link_id);
        }
        self.link_txs.insert(link_id, outbound);
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = Life::Answering;
            link.last_heard = Instant::now();
            self.send_to_link(link_id, format!("[BPQChatServer-{VERSION}]").as_str());
        }
    }

    /// Record that a link disconnected, and remove the users and nodes
    /// known through it.
    pub(crate) fn link_disconnected(&mut self, link_id: LinkId) {
        self.link_txs.remove(&link_id);
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = Life::Idle;
        }
        self.link_drop(link_id);
    }

    fn link_drop(&mut self, lost: LinkId) {
        let gone = self.forget(lost);
        self.tell_links();
        self.show_gone(&gone);
    }

    fn forget(&mut self, lost: LinkId) -> Vec<User> {
        let gone = self.users.forget(lost);
        self.nodes.retain(|_, node| {
            node.refs.remove(&lost);
            !node.refs.is_empty()
        });
        if let Some(link) = self.find_link_mut(lost) {
            link.told = Told::default();
        }
        gone
    }

    fn show_gone(&mut self, gone: &[User]) {
        for user in gone {
            self.departed(user);
        }
    }

    /// Process an incoming *RTL handshake from a link.
    fn handle_rtl(&mut self, link_id: LinkId) {
        let Some(link) = self.find_link(link_id) else { return };
        let neighbor = self.config.links[link.config_index].id;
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
            link.life = Life::Idle;
        }
    }

    /// Process the OK that answers our *RTL, which completes the link.
    fn handle_ok(&mut self, link_id: LinkId) {
        if self.neighbor_known(link_id) {
            self.hang_up(link_id, Ending::Looped);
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
        link.told = Told::default();
        let config_index = link.config_index;
        let LinkCfg { id: cfg_id, alias: cfg_alias } = self.config.links[config_index].clone();

        self.nodes
            .entry(cfg_id)
            .or_insert_with(|| Node::heard(cfg_id, cfg_alias, None))
            .refer(link_id);
        self.heard_of.insert(cfg_id);
        self.tell_links();

        self.command_link(link_id, Outbound::Linked);
        log::info!("Chat: linked to {cfg_id}");
    }

    // ========================================================================
    // Frames relayed from other nodes
    // ========================================================================

    fn process_control_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        // Ignore our own frames, which come back if the links form a
        // loop, and frames from nodes we do not know.
        if frame.node == self.config.node_id || !self.nodes.contains_key(&frame.node) {
            return;
        }

        match frame.frame_type {
            FrameType::Data => self.handle_data_frame(frame),
            FrameType::Join => self.handle_join_frame(origin_link, frame),
            FrameType::Leave => self.handle_leave_frame(origin_link, frame),
            FrameType::Topic => self.handle_topic_frame(frame),
            FrameType::Send => self.handle_send_frame(origin_link, frame),
            FrameType::NodeLink => self.handle_node_link_frame(origin_link, frame),
            FrameType::NodeUnlink => self.handle_node_unlink_frame(origin_link, frame),
            FrameType::Keepalive => self.handle_keepalive_frame(origin_link, frame),
            FrameType::Poll => self.handle_poll_frame(origin_link, frame),
            FrameType::PollResp => self.handle_poll_resp_frame(origin_link, frame),
            FrameType::UserInfo => self.handle_user_info_frame(origin_link, frame),
        }
        self.tell_links();
    }

    fn handle_data_frame(&mut self, frame: &Frame) {
        let Some(mut msg) = Message::parse(frame) else { return };
        let MessageBody::Text(ref text) = msg.body else { return };
        if self.is_duplicate(&msg.origin, text) {
            return;
        }
        // Resolve the user's current topic from our local state.
        let user_key = (msg.origin, msg.node);
        let Some(user) = self.users.get(&user_key) else { return };
        msg.topic = user.topic.clone();
        let said = Event::Said {
            topic: Topic::Chat(msg.topic.clone()),
            from: member_of(user),
            kind: Kind::Line,
            text: text.clone(),
            to: None,
        };
        self.publish(msg.node, said);
        self.send_to_links_where(frame, |link| {
            !self.known_on(&frame.node, link) && self.interested(link, &msg.topic)
        });
    }

    fn handle_join_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };
        let MessageBody::Join { ref name, ref qth } = msg.body else { return };
        let user_key = (msg.origin, msg.node);
        if self.users.contains_key(&user_key) {
            return;
        }

        let user = User {
            id: msg.origin,
            name: name.clone(),
            qth: qth.clone(),
            node: msg.node,
            topic: Room::default(),
            via: Via::Link(origin_link),
        };
        let arrived =
            Event::Arrived { topic: Topic::Chat(Room::default()), member: member_of(&user) };
        self.users.insert(user_key, user);
        self.refer(&msg.node, origin_link);
        self.publish(msg.node, arrived);
    }

    fn handle_leave_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };
        let user_key = (msg.origin, msg.node);
        let Some(user) = self.users.remove(&user_key) else { return };

        self.unrefer(&msg.node, origin_link);
        self.departed(&user);
    }

    fn handle_topic_frame(&mut self, frame: &Frame) {
        let Some(msg) = Message::parse(frame) else { return };
        let MessageBody::TopicChange { ref new_topic } = msg.body else { return };
        let new_topic = self.topic_named(new_topic.clone());
        let key = (msg.origin, msg.node);
        let Some(old_topic) = self.users.retopic(&key, new_topic.clone()) else {
            return;
        };
        let Some(member) = self.users.get(&key).map(member_of) else { return };
        let departed = Event::Departed { topic: Topic::Chat(old_topic), member: member.clone() };
        self.publish(msg.node, departed);
        self.publish(msg.node, Event::Arrived { topic: Topic::Chat(new_topic), member });
    }

    fn topic_named(&self, named: Room) -> Room {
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
        let Some(from) = self.users.get(&(msg.origin, msg.node)).map(member_of) else {
            return;
        };
        let Some(target) = self.users.values().find(|u| u.id == *dst) else { return };
        match target.via {
            Via::Local => {
                let said = Event::Said {
                    topic: Topic::Chat(target.topic.clone()),
                    from,
                    kind: Kind::Line,
                    text: text.clone(),
                    to: Some(dst.to_string()),
                };
                self.publish(msg.node, said);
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
        let heard = Node::heard(remote_id, alias, version);
        if remote_id == self.config.node_id || self.nodes.contains_key(&remote_id) {
            return self.heard_again(origin_link, heard);
        }
        self.hear(heard, origin_link);
    }

    fn hear(&mut self, heard: Node, on: LinkId) {
        self.heard_of.insert(heard.id);
        self.nodes.entry(heard.id).or_insert(heard).refer(on);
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

    fn heard_again(&mut self, heard_on: LinkId, heard: Node) {
        let heard_of = &heard.id;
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
        let later = known.refs.keys().fold(heard_on, |later, link| {
            if self.edge(*link) > self.edge(later) { *link } else { later }
        });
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
        let gone = self.forget(later);
        self.show_gone(&gone);
        self.hear(heard, heard_on);
    }

    fn break_loop(&mut self, link_id: LinkId, why: &str) {
        log::warn!("Chat: {why}");
        self.close_link(link_id, why, Ending::Looped);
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
        if self.known_on(&remote, origin_link) {
            self.unrefer(&remote, origin_link);
        }
    }

    fn handle_keepalive_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if let Some(link) = self.find_link_mut(origin_link) {
            link.last_heard = Instant::now();
        }

        if let [_, version, ..] = frame.fields.as_slice()
            && let Some(node) = self.nodes.get_mut(&frame.node)
        {
            node.version = Some(version.clone());
        }

        let resp = protocol::frame_poll_resp(&self.config.node_id, &frame.node);
        self.send_frame(origin_link, &resp);
    }

    fn handle_poll_frame(&mut self, origin_link: LinkId, frame: &Frame) {
        if let Some(link) = self.find_link_mut(origin_link) {
            link.last_heard = Instant::now();
        }

        let resp = protocol::frame_poll_resp(&self.config.node_id, &frame.node);
        self.send_frame(origin_link, &resp);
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
        let key = (call, frame.node);
        if !self.users.rename(&key, name, qth) {
            return;
        }
        if let Some(user) = self.users.get(&key) {
            let changed =
                Event::Changed { topic: Topic::Chat(user.topic.clone()), member: member_of(user) };
            self.publish(frame.node, changed);
        }

        self.relay(origin_link, frame);
    }

    // ========================================================================
    // State Sync
    // ========================================================================

    fn tell_links(&mut self) {
        let linked: Vec<LinkId> =
            self.links.iter().filter(|link| link.life.is_linked()).map(|link| link.id).collect();
        for link_id in linked {
            let Some(mut told) = self.find_link(link_id).map(|link| link.told.clone()) else {
                continue;
            };
            let due = self.due(link_id);
            for (change, frames) in self.difference(&told, &due) {
                if !self.send_all(link_id, &frames) {
                    break;
                }
                told.apply(change);
            }
            if let Some(link) = self.find_link_mut(link_id) {
                link.told = told;
            }
        }
    }

    fn send_frame(&self, link_id: LinkId, frame: &Frame) {
        self.send_all(link_id, std::slice::from_ref(frame));
    }

    fn send_all(&self, link_id: LinkId, frames: &[Frame]) -> bool {
        let Some(tx) = self.link_txs.get(&link_id) else { return false };
        frames.iter().all(|frame| tx.push(Outbound::Message(frame.into())).is_ok())
    }

    fn due(&self, link: LinkId) -> Told {
        let far = self.find_link(link).map(|link| self.config.links[link.config_index].id);
        let nodes = self
            .nodes
            .values()
            .filter(|node| Some(node.id) != far && node.refs.keys().any(|on| *on != link))
            .map(|node| (node.id, node.alias))
            .collect();
        let users = self
            .users
            .iter()
            .filter(|(_, user)| Some(user.node) != far && user.via != Via::Link(link))
            .map(|(key, user)| (*key, Joined::from(user)))
            .collect();
        Told { nodes, users }
    }

    fn difference(&self, was: &Told, now: &Told) -> Vec<(Change, Vec<Frame>)> {
        let links = now
            .nodes
            .iter()
            .filter(|(node, _)| !was.nodes.contains_key(node))
            .filter_map(|(node, alias)| Some((Change::Link(*node, *alias), self.nodes.get(node)?)))
            .map(|(change, node)| (change, vec![self.node_link_frame(node)]));
        let joins = now.users.iter().filter(|(key, _)| !was.users.contains_key(key)).map(
            |(key, joined)| (Change::Join(*key, joined.clone()), join_frames(key, joined).into()),
        );
        let topics = now
            .users
            .iter()
            .filter(|(key, joined)| {
                was.users.get(key).is_some_and(|told| told.topic != joined.topic)
            })
            .map(|(key @ (id, node), joined)| {
                let frame = protocol::frame_topic(node, id, joined.topic.as_str());
                (Change::Join(*key, joined.clone()), vec![frame])
            });
        let leaves = was.users.iter().filter(|(key, _)| !now.users.contains_key(key)).map(
            |(key @ (id, node), joined)| {
                (
                    Change::Leave(*key),
                    vec![protocol::frame_leave(node, id, &joined.name, &joined.qth)],
                )
            },
        );
        let unlinks = was.nodes.iter().filter(|(node, _)| !now.nodes.contains_key(node)).map(
            |(node, alias)| {
                let frame = protocol::frame_node_unlink(&self.config.node_id, node, alias.as_ref());
                (Change::Unlink(*node), vec![frame])
            },
        );
        links.chain(joins).chain(topics).chain(leaves).chain(unlinks).collect()
    }

    // ========================================================================
    // Timer
    // ========================================================================

    /// Send updates and keepalives to all linked nodes.  The chat task
    /// calls this about every 10 seconds.  It does not check for links
    /// that are down, because each link task reconnects its own link.
    pub(crate) fn timer_tick(&mut self) {
        self.posters_leave();
        self.tell_links();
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
            self.send_frame(link_id, &frame);
        }
    }

    // ========================================================================
    // Duplicate Suppression
    // ========================================================================

    fn is_duplicate(&mut self, id: &station::Id, text: &str) -> bool {
        let now = Instant::now();
        let key = (*id, text.chars().take(99).collect::<String>());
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

    fn interested(&self, link: LinkId, topic: &Room) -> bool {
        self.users
            .subscribers(topic)
            .is_some_and(|subscribers| subscribers.links.contains_key(&link))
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
            && tx.push(command).is_err()
        {
            log::warn!("Chat link {link_id:?}: fell behind");
        }
    }

    fn send_to_all_links(&self, frame: &Frame) {
        self.send_to_links_where(frame, |_| true);
    }

    fn send_to_links_where(&self, frame: &Frame, to: impl Fn(LinkId) -> bool) {
        for link in self.links.iter().filter(|link| link.life.is_linked() && to(link.id)) {
            self.send_frame(link.id, frame);
        }
    }

    fn relay(&self, from: LinkId, frame: &Frame) {
        self.send_to_links_where(frame, |link| link != from && !self.known_on(&frame.node, link));
    }

    /// Record that an attempt to connect a link failed.
    pub(crate) fn link_connect_failed(&mut self, link_id: LinkId) {
        if let Some(link) = self.find_link_mut(link_id) {
            link.life = Life::Idle;
        }
    }
}

fn join_frames((id, node): &(station::Id, station::Id), joined: &Joined) -> [Frame; 2] {
    [
        protocol::frame_join(node, id, &joined.name, &joined.qth),
        protocol::frame_topic(node, id, joined.topic.as_str()),
    ]
}

#[cfg(test)]
mod tests;
