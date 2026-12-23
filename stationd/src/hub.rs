// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};

use urf::station::conference::{
    Address, Attributes, Conference, Down, Event, Kind, Member, Node, Topic,
};
use urf::types::station;
use urf::types::time::Clock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ClientId(pub(crate) u64);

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
    remote: BTreeMap<(String, Node), Member>,
}

impl Room {
    fn is_empty(&self) -> bool {
        self.local.is_empty() && self.remote.is_empty()
    }
}

fn key(member: &Member) -> (String, Node) {
    (member.callsign.to_ascii_uppercase(), member.node.clone())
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
        let member = Member { callsign: seat.caller.to_string(), node: Node::Here, attributes };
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
        text: String,
        to: Option<String>,
    ) -> Option<Down> {
        let from = self.joined_as(client, &topic)?;
        let down = self.here(Event::Said { topic, from, kind, text, to });
        self.deliver_said(&down);
        Some(down)
    }

    pub(crate) fn post(&mut self, caller: station::Id, topic: Topic, text: String) -> Down {
        let (topic, from) = self.present(&caller).unwrap_or_else(|| {
            let attributes = Attributes::default();
            (topic, Member { callsign: caller.to_string(), node: Node::Here, attributes })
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

    pub(crate) fn rename(&mut self, client: ClientId, name: &str) -> Vec<Here> {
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
        text: String,
    ) -> Option<Down> {
        let by = self.joined_as(client, &topic)?;
        let down = self.here(Event::TopicSet { topic, by, text });
        self.publish(&down);
        Some(down)
    }

    pub(crate) fn invite(&mut self, client: ClientId, to: &str, topic: &Topic) -> Option<Down> {
        let seat = self.seats.get(&client)?;
        let from =
            seat.joined.get(topic).or_else(|| seat.joined.values().next()).cloned().unwrap_or_else(
                || Member {
                    callsign: seat.caller.to_string(),
                    node: Node::Here,
                    attributes: Attributes::default(),
                },
            );
        let down = self.here(Event::Invited { topic: topic.clone(), from, to: to.to_owned() });
        self.send_to(to, &down);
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
            Event::Invited { to, .. } => self.send_to(&to.clone(), &down),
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

    fn send_to(&mut self, who: &str, down: &Down) {
        let mut calls: BTreeSet<String> = self
            .seats
            .values()
            .filter(|seat| seat.joined.values().any(|member| member.answers_to(who)))
            .map(|seat| seat.caller.to_string())
            .collect();
        calls.insert(who.to_ascii_uppercase());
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
                let (who, from) = (who.clone(), from.callsign.clone());
                self.send_to(&who, down);
                if !from.eq_ignore_ascii_case(&who) {
                    self.sent.push(Sent {
                        to: Address::Station(from.to_ascii_uppercase()),
                        down: down.clone(),
                    });
                }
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

pub(crate) enum Request {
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
        text: String,
        to: Option<String>,
    },
    Update {
        client: ClientId,
        topic: Topic,
        attributes: Attributes,
    },
    Rename {
        client: ClientId,
        name: String,
    },
    Invite {
        client: ClientId,
        to: String,
        topic: Topic,
    },
    SetTopic {
        client: ClientId,
        topic: Topic,
        text: String,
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
        text: String,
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
            Request::Rename { client, name } => self.rename(client, &name),
            Request::Invite { client, to, topic } => one(client, self.invite(client, &to, &topic)),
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
pub(crate) struct Service {
    requests: mpsc::Sender<Request>,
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

    pub(crate) async fn send(&self, request: Request) {
        let _ = self.requests.send(request).await;
    }

    pub(crate) fn unseat(&self, client: ClientId) {
        let requests = self.requests.clone();
        tokio::spawn(async move { requests.send(Request::Unseat { client }).await });
    }

    pub(crate) async fn seat(&self, caller: station::Id) -> Option<ClientId> {
        self.ask(|reply| Request::Seat { caller, reply }).await
    }

    pub(crate) async fn join(
        &self,
        client: ClientId,
        topic: Topic,
        attributes: Attributes,
    ) -> Option<Vec<Member>> {
        self.ask(|reply| Request::Join { client, topic, attributes, reply }).await.flatten()
    }

    pub(crate) async fn members(&self, topic: Topic) -> Vec<Member> {
        self.ask(|reply| Request::Members { topic, reply }).await.unwrap_or_default()
    }

    pub(crate) async fn topics(&self) -> Vec<(Topic, Vec<Member>)> {
        self.ask(|reply| Request::Topics { reply }).await.unwrap_or_default()
    }

    pub(crate) async fn history(&self, topic: Topic) -> Vec<Down> {
        self.ask(|reply| Request::History { topic, reply }).await.unwrap_or_default()
    }

    pub(crate) async fn post(&self, caller: station::Id, topic: Topic, text: String) {
        self.send(Request::Post { caller, topic, text }).await;
    }
}

#[derive(Clone)]
pub(crate) struct Publisher {
    frames: std::sync::mpsc::Sender<[Vec<u8>; 2]>,
    endpoint: String,
}

const OUTSTANDING: i32 = 1000;

impl Publisher {
    pub(crate) fn bind(endpoint: &str) -> Result<Self, zmq::Error> {
        let socket = zmq::Context::new().socket(zmq::PUB)?;
        socket.set_sndhwm(OUTSTANDING)?;
        socket.bind(endpoint)?;
        let endpoint = socket.get_last_endpoint()?.unwrap_or_else(|_| endpoint.to_owned());
        let (frames, sent) = std::sync::mpsc::channel::<[Vec<u8>; 2]>();
        std::thread::spawn(move || {
            while let Ok(frames) = sent.recv() {
                if let Err(e) = socket.send_multipart(frames, 0) {
                    log::warn!("the conference publisher: {e}");
                }
            }
        });
        Ok(Self { frames, endpoint })
    }

    pub(crate) fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub(crate) fn send(&self, sent: &Sent) {
        let _ = self.frames.send(urf::station::conference::frames(&sent.to, &sent.down));
    }
}

#[cfg(test)]
pub(crate) mod listening;

#[cfg(test)]
mod tests;
