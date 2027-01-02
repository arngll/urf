// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use bstr::{BStr, BString};
use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};

pub use chatd_client::conference::Seat as ClientId;
use chatd_client::conference::{
    Address, Attributes, Conference, Down, Event, Kind, Member, Node, Topic,
};
use urf::station;
use urf::time::Clock;
use zeromq::{PubSocket, Socket, SocketSend, ZmqError, ZmqMessage};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Published {
    pub(crate) at: Timestamp,
    pub(crate) node: String,
    pub(crate) event: Event,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sent {
    pub(crate) to: Address,
    pub(crate) down: Down,
}

struct Seat {
    caller: station::Id,
    joined: BTreeMap<Topic, Member>,
}

#[derive(Default)]
struct Room {
    sequence: u64,
    local: BTreeSet<ClientId>,
    remote: BTreeMap<(BString, Node), Member>,
}

impl Room {
    fn is_empty(&self) -> bool {
        self.local.is_empty() && self.remote.is_empty()
    }
}

fn key(member: &Member) -> (BString, Node) {
    (member.callsign.to_ascii_uppercase().into(), member.node.clone())
}

pub(crate) struct Hub {
    conference: Conference,
    clock: Clock,
    kept: usize,
    next: u64,
    seats: BTreeMap<ClientId, Seat>,
    rooms: BTreeMap<Topic, Room>,
    history: BTreeMap<Topic, VecDeque<Down>>,
    sent: Vec<Sent>,
}

pub(crate) enum Here {
    Down(ClientId, Down),
    Moved(ClientId, Down),
    Posted(Down),
}

impl Hub {
    pub(crate) fn new(conference: Conference, clock: Clock, kept: usize) -> Self {
        Self {
            conference,
            clock,
            kept,
            next: 1,
            seats: BTreeMap::new(),
            rooms: BTreeMap::new(),
            history: BTreeMap::new(),
            sent: Vec::new(),
        }
    }

    pub(crate) fn numbered_from(self, first: u64) -> Self {
        Self { next: first, ..self }
    }

    pub(crate) fn take_sent(&mut self) -> Vec<Sent> {
        std::mem::take(&mut self.sent)
    }

    pub(crate) fn seat(&mut self, caller: station::Id) -> ClientId {
        let client = ClientId(self.next);
        self.next += 1;
        self.seats.insert(client, Seat { caller, joined: BTreeMap::new() });
        client
    }

    pub(crate) fn unseat(&mut self, client: ClientId) -> Vec<Here> {
        let topics = self.joined(client);
        let left = topics.iter().filter_map(|topic| self.leave(client, topic));
        let left = left.map(|down| Here::Down(client, down)).collect();
        self.seats.remove(&client);
        left
    }

    fn joined(&self, client: ClientId) -> Vec<Topic> {
        self.seats
            .get(&client)
            .map(|seat| seat.joined.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub(crate) fn join(
        &mut self,
        client: ClientId,
        topic: &Topic,
        attributes: Attributes,
    ) -> (Vec<Here>, Option<Vec<Member>>) {
        let Some(seat) = self.seats.get(&client) else { return (Vec::new(), None) };
        if topic.conference() != self.conference {
            return (Vec::new(), None);
        }
        if seat.joined.contains_key(topic) {
            return (Vec::new(), Some(self.members(topic)));
        }
        let before = seat.joined.keys().next().cloned();
        let left = before.and_then(|old| self.leave(client, &old));
        let Some(seat) = self.seats.get_mut(&client) else { return (Vec::new(), None) };
        let node = Node::Seat(client);
        let member = Member { callsign: seat.caller.to_string().into(), node, attributes };
        seat.joined.insert(topic.clone(), member.clone());
        self.rooms.entry(topic.clone()).or_default().local.insert(client);
        let arrived = self.here(Event::Arrived { topic: topic.clone(), member });
        self.publish(&arrived);
        let members = Some(self.members(topic));
        match left {
            Some(_) => (vec![Here::Moved(client, arrived)], members),
            None => (vec![Here::Down(client, arrived)], members),
        }
    }

    pub(crate) fn leave(&mut self, client: ClientId, topic: &Topic) -> Option<Down> {
        let member = self.seats.get_mut(&client)?.joined.remove(topic)?;
        if let Some(room) = self.rooms.get_mut(topic) {
            room.local.remove(&client);
        }
        let down = self.here(Event::Departed { topic: topic.clone(), member });
        self.publish(&down);
        self.forget_if_empty(topic);
        Some(down)
    }

    pub(crate) fn say(
        &mut self,
        client: ClientId,
        topic: Topic,
        kind: Kind,
        text: BString,
        to: Option<BString>,
    ) -> Option<Down> {
        let from = self.joined_as(client, &topic)?;
        let down = self.here(Event::Said { topic, from, kind, text, to });
        self.deliver_said(&down);
        Some(down)
    }

    pub(crate) fn post(&mut self, caller: station::Id, topic: Topic, text: BString) -> Down {
        let (topic, from) = self.present(&caller).unwrap_or_else(|| {
            let attributes = Attributes::default();
            (topic, Member { callsign: caller.to_string().into(), node: Node::Here, attributes })
        });
        let down = self.here(Event::Said { topic, from, kind: Kind::Line, text, to: None });
        self.deliver_said(&down);
        self.forget_if_empty(down.event.topic());
        down
    }

    pub(crate) fn present(&self, caller: &station::Id) -> Option<(Topic, Member)> {
        let (topic, member) = self
            .seats
            .values()
            .filter(|seat| seat.caller == *caller)
            .find_map(|seat| seat.joined.first_key_value())?;
        Some((topic.clone(), member.clone()))
    }

    pub(crate) fn change(
        &mut self,
        client: ClientId,
        topic: &Topic,
        edit: impl FnOnce(&mut Member),
    ) -> Option<Down> {
        let member = self.seats.get_mut(&client)?.joined.get_mut(topic)?;
        edit(member);
        let member = member.clone();
        let down = self.here(Event::Changed { topic: topic.clone(), member });
        self.publish(&down);
        Some(down)
    }

    pub(crate) fn rename(&mut self, client: ClientId, name: &BStr) -> Vec<Here> {
        let topics = self.joined(client);
        let changed = topics.iter().filter_map(|topic| {
            self.change(client, topic, |member| member.attributes.name = name.to_owned())
        });
        changed.map(|down| Here::Down(client, down)).collect()
    }

    pub(crate) fn set_topic(
        &mut self,
        client: ClientId,
        topic: Topic,
        text: BString,
    ) -> Option<Down> {
        let by = self.joined_as(client, &topic)?;
        let down = self.here(Event::TopicSet { topic, by, text });
        self.publish(&down);
        Some(down)
    }

    pub(crate) fn invite(&mut self, client: ClientId, to: &BStr, topic: &Topic) -> Option<Down> {
        let seat = self.seats.get(&client)?;
        let from =
            seat.joined.get(topic).or_else(|| seat.joined.values().next()).cloned().unwrap_or_else(
                || Member {
                    callsign: seat.caller.to_string().into(),
                    node: Node::Seat(client),
                    attributes: Attributes::default(),
                },
            );
        let down = self.here(Event::Invited { topic: topic.clone(), from, to: to.to_owned() });
        self.send_to(self.stations(to), &down);
        self.forget_if_empty(topic);
        Some(down)
    }

    pub(crate) fn members(&self, topic: &Topic) -> Vec<Member> {
        let Some(room) = self.rooms.get(topic) else { return Vec::new() };
        let mut members: Vec<Member> = room
            .local
            .iter()
            .filter_map(|client| self.seats.get(client)?.joined.get(topic).cloned())
            .chain(room.remote.values().cloned())
            .collect();
        members.sort_by_key(key);
        members
    }

    pub(crate) fn topics(&self) -> Vec<(Topic, Vec<Member>)> {
        self.rooms.keys().map(|topic| (topic.clone(), self.members(topic))).collect()
    }

    pub(crate) fn history(&self, topic: &Topic) -> Vec<Down> {
        self.history.get(topic).map_or_else(Vec::new, |lines| lines.iter().cloned().collect())
    }

    pub(crate) fn heard(&mut self, Published { at, node, event }: Published) -> Option<Down> {
        let topic = event.topic().clone();
        match &event {
            Event::Arrived { member, .. } | Event::Changed { member, .. } => {
                self.rooms
                    .entry(topic.clone())
                    .or_default()
                    .remote
                    .insert(key(member), member.clone());
            }
            Event::Departed { member, .. } => {
                self.rooms.get_mut(&topic)?.remote.remove(&key(member))?;
            }
            Event::Said { .. } | Event::Invited { .. } | Event::TopicSet { .. } => {}
        }
        let down = self.stamp(Node::Remote(node), at, event);
        match &down.event {
            Event::Said { .. } => self.deliver_said(&down),
            Event::Invited { to, .. } => self.send_to(self.stations(to.as_ref()), &down),
            _ => self.publish(&down),
        }
        self.forget_if_empty(&topic);
        Some(down)
    }

    fn joined_as(&self, client: ClientId, topic: &Topic) -> Option<Member> {
        self.seats.get(&client)?.joined.get(topic).cloned()
    }

    fn stamp(&mut self, origin: Node, at: Timestamp, event: Event) -> Down {
        let room = self.rooms.entry(event.topic().clone()).or_default();
        room.sequence += 1;
        Down { at, origin, sequence: room.sequence, event }
    }

    fn here(&mut self, event: Event) -> Down {
        let at = self.clock.now();
        self.stamp(Node::Here, at, event)
    }

    fn publish(&mut self, down: &Down) {
        let to = Address::Topic(down.event.topic().clone());
        self.sent.push(Sent { to, down: down.clone() });
    }

    fn stations(&self, who: &BStr) -> BTreeSet<BString> {
        let mut calls: BTreeSet<BString> = self
            .seats
            .values()
            .filter(|seat| seat.joined.values().any(|member| member.answers_to(who)))
            .map(|seat| seat.caller.to_string().into())
            .collect();
        calls.insert(who.to_ascii_uppercase().into());
        calls
    }

    fn send_to(&mut self, calls: BTreeSet<BString>, down: &Down) {
        for call in calls {
            self.sent.push(Sent { to: Address::Station(call), down: down.clone() });
        }
    }

    fn deliver_said(&mut self, down: &Down) {
        let Event::Said { from, to, .. } = &down.event else { return };
        match to {
            None => {
                self.remember(down);
                self.publish(down);
            }
            Some(who) => {
                let mut calls = self.stations(who.as_ref());
                calls.insert(from.callsign.to_ascii_uppercase().into());
                self.send_to(calls, down);
            }
        }
    }

    fn remember(&mut self, down: &Down) {
        let lines = self.history.entry(down.event.topic().clone()).or_default();
        if lines.len() == self.kept {
            lines.pop_front();
        }
        lines.push_back(down.clone());
    }

    fn forget_if_empty(&mut self, topic: &Topic) {
        if self.rooms.get(topic).is_some_and(Room::is_empty) {
            self.rooms.remove(topic);
        }
    }
}

pub enum Request {
    Seat {
        caller: station::Id,
        reply: oneshot::Sender<ClientId>,
    },
    Unseat {
        client: ClientId,
    },
    Join {
        client: ClientId,
        topic: Topic,
        attributes: Attributes,
        reply: oneshot::Sender<Option<Vec<Member>>>,
    },
    Leave {
        client: ClientId,
        topic: Topic,
    },
    Say {
        client: ClientId,
        topic: Topic,
        kind: Kind,
        text: BString,
        to: Option<BString>,
    },
    Update {
        client: ClientId,
        topic: Topic,
        attributes: Attributes,
    },
    Rename {
        client: ClientId,
        name: BString,
    },
    Invite {
        client: ClientId,
        to: BString,
        topic: Topic,
    },
    SetTopic {
        client: ClientId,
        topic: Topic,
        text: BString,
    },
    Members {
        topic: Topic,
        reply: oneshot::Sender<Vec<Member>>,
    },
    Topics {
        reply: oneshot::Sender<Vec<(Topic, Vec<Member>)>>,
    },
    History {
        topic: Topic,
        reply: oneshot::Sender<Vec<Down>>,
    },
    Post {
        caller: station::Id,
        topic: Topic,
        text: BString,
    },
}

impl Hub {
    pub(crate) fn serve(&mut self, request: Request) -> Vec<Here> {
        let one = |client: ClientId, down: Option<Down>| {
            down.map(|down| Here::Down(client, down)).into_iter().collect()
        };
        match request {
            Request::Seat { caller, reply } => {
                let _ = reply.send(self.seat(caller));
                Vec::new()
            }
            Request::Unseat { client } => self.unseat(client),
            Request::Join { client, topic, attributes, reply } => {
                let (here, members) = self.join(client, &topic, attributes);
                let _ = reply.send(members);
                here
            }
            Request::Leave { client, topic } => one(client, self.leave(client, &topic)),
            Request::Say { client, topic, kind, text, to } => {
                one(client, self.say(client, topic, kind, text, to))
            }
            Request::Update { client, topic, attributes } => {
                one(client, self.change(client, &topic, |member| member.attributes = attributes))
            }
            Request::Rename { client, name } => self.rename(client, name.as_ref()),
            Request::Invite { client, to, topic } => {
                one(client, self.invite(client, to.as_ref(), &topic))
            }
            Request::SetTopic { client, topic, text } => {
                one(client, self.set_topic(client, topic, text))
            }
            Request::Members { topic, reply } => {
                let _ = reply.send(self.members(&topic));
                Vec::new()
            }
            Request::Topics { reply } => {
                let _ = reply.send(self.topics());
                Vec::new()
            }
            Request::History { topic, reply } => {
                let _ = reply.send(self.history(&topic));
                Vec::new()
            }
            Request::Post { caller, topic, text } => {
                vec![Here::Posted(self.post(caller, topic, text))]
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Service {
    requests: mpsc::Sender<Request>,
}

pub(crate) fn first_seat() -> u64 {
    rand::random::<u64>() >> 1
}

impl Service {
    pub(crate) fn new(requests: mpsc::Sender<Request>) -> Self {
        Self { requests }
    }

    async fn ask<T>(&self, request: impl FnOnce(oneshot::Sender<T>) -> Request) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.requests.send(request(reply)).await.ok()?;
        answer.await.ok()
    }

    pub async fn closed(&self) {
        self.requests.closed().await;
    }

    pub async fn send(&self, request: Request) -> Option<()> {
        self.requests.send(request).await.ok()
    }

    pub fn unseat(&self, client: ClientId) {
        let requests = self.requests.clone();
        tokio::spawn(async move { requests.send(Request::Unseat { client }).await });
    }

    pub async fn seat(&self, caller: station::Id) -> Option<ClientId> {
        self.ask(|reply| Request::Seat { caller, reply }).await
    }

    pub async fn join(
        &self,
        client: ClientId,
        topic: Topic,
        attributes: Attributes,
    ) -> Option<Vec<Member>> {
        self.ask(|reply| Request::Join { client, topic, attributes, reply }).await.flatten()
    }

    pub async fn members(&self, topic: Topic) -> Option<Vec<Member>> {
        self.ask(|reply| Request::Members { topic, reply }).await
    }

    pub async fn topics(&self) -> Option<Vec<(Topic, Vec<Member>)>> {
        self.ask(|reply| Request::Topics { reply }).await
    }

    pub async fn history(&self, topic: Topic) -> Option<Vec<Down>> {
        self.ask(|reply| Request::History { topic, reply }).await
    }
}

#[derive(Clone)]
pub struct Publisher {
    messages: mpsc::UnboundedSender<ZmqMessage>,
    endpoint: String,
}

impl Publisher {
    pub async fn bind(path: &Path) -> Result<Self, ZmqError> {
        match tokio::fs::remove_file(path).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let mut socket = PubSocket::new();
        let endpoint = socket.bind(&format!("ipc://{}", path.display())).await?.to_string();
        let (messages, mut sent) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(message) = sent.recv().await {
                if let Err(e) = socket.send(message).await {
                    log::warn!("the conference publisher: {e}");
                }
            }
        });
        Ok(Self { messages, endpoint })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub(crate) fn send(&self, sent: &Sent) {
        let _ = self.messages.send(chatd_client::conference::message(&sent.to, &sent.down));
    }
}

#[cfg(test)]
pub(crate) mod listening;

#[cfg(test)]
mod tests;
