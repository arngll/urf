// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};

use urf::station::bus::{Attributes, Conference, Down, Event, Member, Node, Topic, Up};
use urf::types::station;
use urf::types::time::Clock;

use crate::backlog::{self, Limits, Overrun};

pub(crate) type Receiver = backlog::Reader<Down>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ClientId(u64);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Down(Box<Down>),
    HistoryAsked { client: ClientId, topic: Topic },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Published {
    pub(crate) at: Timestamp,
    pub(crate) node: String,
    pub(crate) event: Event,
}

enum Command {
    Attach { caller: station::Id, reply: oneshot::Sender<(ClientId, Receiver)> },
    Up { client: ClientId, up: Up },
    Detach { client: ClientId },
    Component { conference: Conference, heard: mpsc::UnboundedSender<Heard> },
    Publish { published: Published, reply: oneshot::Sender<Option<Down>> },
    Replay { client: ClientId, downs: Vec<Down> },
}

#[derive(Clone)]
pub(crate) struct Bus {
    commands: mpsc::UnboundedSender<Command>,
}

pub(crate) struct Speaker {
    client: ClientId,
    commands: mpsc::UnboundedSender<Command>,
}

impl Speaker {
    pub(crate) fn say(&self, up: Up) {
        let _ = self.commands.send(Command::Up { client: self.client, up });
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Detach { client: self.client });
    }
}

pub(crate) struct Component {
    commands: mpsc::UnboundedSender<Command>,
    heard: mpsc::UnboundedReceiver<Heard>,
    history: BTreeMap<Topic, VecDeque<Down>>,
    kept: usize,
    peeked: Option<Down>,
}

impl Component {
    pub(crate) async fn recv(&mut self) -> Option<Down> {
        if let Some(down) = self.peeked.take() {
            return Some(down);
        }
        loop {
            let heard = self.heard.recv().await?;
            if let Some(down) = self.hear(heard) {
                return Some(down);
            }
        }
    }

    fn try_recv(&mut self) -> Option<Down> {
        if let Some(down) = self.peeked.take() {
            return Some(down);
        }
        loop {
            let heard = self.heard.try_recv().ok()?;
            if let Some(down) = self.hear(heard) {
                return Some(down);
            }
        }
    }

    pub(crate) fn moved_to<T>(
        &mut self,
        callsign: &str,
        within: impl FnOnce(&Topic) -> Option<T>,
    ) -> Option<T> {
        let next = self.try_recv()?;
        let moved = match &next.event {
            Event::Arrived { topic, member }
                if member.node == Node::Here && member.callsign == callsign =>
            {
                within(topic)
            }
            _ => None,
        };
        if moved.is_none() {
            self.peeked = Some(next);
        }
        moved
    }

    pub(crate) async fn publish(&mut self, published: Published) -> Option<Down> {
        let (reply, stamped) = oneshot::channel();
        self.commands.send(Command::Publish { published, reply }).ok()?;
        let down = stamped.await.ok().flatten()?;
        self.remember(&down);
        Some(down)
    }

    pub(crate) fn history(&self, topic: &Topic, limit: usize) -> Vec<Down> {
        self.history.get(topic).map_or_else(Vec::new, |lines| {
            lines.iter().skip(lines.len().saturating_sub(limit)).cloned().collect()
        })
    }

    fn hear(&mut self, heard: Heard) -> Option<Down> {
        match heard {
            Heard::HistoryAsked { client, topic } => {
                let downs = self.history(&topic, self.kept);
                let _ = self.commands.send(Command::Replay { client, downs });
                None
            }
            Heard::Down(down) => {
                self.remember(&down);
                Some(*down)
            }
        }
    }

    fn remember(&mut self, down: &Down) {
        let Event::Said { topic, .. } = &down.event else { return };
        let lines = self.history.entry(topic.clone()).or_default();
        if lines.len() == self.kept {
            lines.pop_front();
        }
        lines.push_back(down.clone());
    }
}

impl Bus {
    pub(crate) fn spawn(clock: Clock, limits: Limits) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let state = State {
            clock,
            limits,
            overrun: Vec::new(),
            next: 1,
            seats: BTreeMap::new(),
            rooms: BTreeMap::new(),
            components: BTreeMap::new(),
        };
        tokio::spawn(state.run(received));
        Self { commands }
    }

    pub(crate) async fn attach(&self, caller: station::Id) -> Option<(Speaker, Receiver)> {
        let (reply, attached) = oneshot::channel();
        self.commands.send(Command::Attach { caller, reply }).ok()?;
        let (client, receiver) = attached.await.ok()?;
        Some((Speaker { client, commands: self.commands.clone() }, receiver))
    }

    pub(crate) fn component(&self, conference: Conference, kept: usize) -> Component {
        let (heard, receiver) = mpsc::unbounded_channel();
        let _ = self.commands.send(Command::Component { conference, heard });
        Component {
            commands: self.commands.clone(),
            heard: receiver,
            history: BTreeMap::new(),
            kept,
            peeked: None,
        }
    }
}

pub(crate) async fn post(
    bus: &Bus,
    caller: station::Id,
    room: urf::chat::message::Topic,
    text: String,
) {
    let Some((speaker, _heard)) = bus.attach(caller).await else { return };
    let topic = Topic::Chat(room);
    speaker.say(Up::Join { topic: topic.clone(), attributes: Attributes::default() });
    speaker.say(Up::Say {
        topic: topic.clone(),
        kind: urf::station::bus::Kind::Line,
        text,
        to: None,
    });
    speaker.say(Up::Leave { topic });
}

struct Seat {
    caller: station::Id,
    queue: backlog::Writer<Down>,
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

struct State {
    clock: Clock,
    limits: Limits,
    overrun: Vec<ClientId>,
    next: u64,
    seats: BTreeMap<ClientId, Seat>,
    rooms: BTreeMap<Topic, Room>,
    components: BTreeMap<Conference, mpsc::UnboundedSender<Heard>>,
}

impl State {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let mut sweep = tokio::time::interval(self.limits.period / 4);
        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let command = tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => command,
                    None => break,
                },
                _ = sweep.tick() => {
                    self.sweep();
                    self.disconnect_overrun();
                    continue;
                }
            };
            match command {
                Command::Attach { caller, reply } => {
                    let client = ClientId(self.next);
                    self.next += 1;
                    let (queue, receiver) = backlog::backlog(self.limits);
                    self.seats.insert(client, Seat { caller, queue, joined: BTreeMap::new() });
                    let _ = reply.send((client, receiver));
                }
                Command::Up { client, up } => self.up(client, up),
                Command::Detach { client } => self.detach(client),
                Command::Component { conference, heard } => {
                    self.components.insert(conference, heard);
                }
                Command::Publish { published, reply } => {
                    let _ = reply.send(self.publish(published));
                }
                Command::Replay { client, downs } => {
                    for down in &downs {
                        self.tell([client], down);
                    }
                }
            }
            self.disconnect_overrun();
        }
    }

    fn sweep(&mut self) {
        let behind: Vec<ClientId> = self
            .seats
            .iter()
            .filter(|(_, seat)| seat.queue.check().is_err())
            .map(|(client, _)| *client)
            .collect();
        self.overrun.extend(behind);
    }

    fn disconnect_overrun(&mut self) {
        while let Some(client) = self.overrun.pop() {
            if let Some(seat) = self.seats.get(&client) {
                log::info!("the bus disconnected {} for falling behind", seat.caller);
            }
            self.detach(client);
        }
    }

    fn stamp(&mut self, origin: Node, at: Timestamp, event: Event) -> Down {
        let sequence = match event.topic() {
            Some(topic) => {
                let room = self.rooms.entry(topic.clone()).or_default();
                room.sequence += 1;
                room.sequence
            }
            None => 0,
        };
        Down { at, origin, sequence, event }
    }

    fn here(&mut self, event: Event) -> Down {
        let at = self.clock.now();
        self.stamp(Node::Here, at, event)
    }

    fn tell(&mut self, clients: impl IntoIterator<Item = ClientId>, down: &Down) {
        for client in clients {
            let pushed = self.seats.get(&client).map(|seat| seat.queue.push(down.clone()));
            if pushed == Some(Err(Overrun)) && !self.overrun.contains(&client) {
                self.overrun.push(client);
            }
        }
    }

    fn tell_component(&self, down: &Down) {
        let Some(topic) = down.event.topic() else { return };
        if let Some(component) = self.components.get(&topic.conference()) {
            let _ = component.send(Heard::Down(Box::new(down.clone())));
        }
    }

    fn locals(&self, topic: &Topic) -> Vec<ClientId> {
        self.rooms.get(topic).map(|room| room.local.iter().copied().collect()).unwrap_or_default()
    }

    fn tell_room(&mut self, down: &Down, except: Option<ClientId>) {
        let Some(topic) = down.event.topic() else { return };
        let clients = self.locals(topic).into_iter().filter(|c| Some(*c) != except);
        self.tell(clients, down);
    }

    fn answering(&self, conference: Conference, who: &str) -> Vec<ClientId> {
        self.seats
            .iter()
            .filter(|(_, seat)| {
                seat.joined.iter().any(|(topic, member)| {
                    topic.conference() == conference && member.answers_to(who)
                })
            })
            .map(|(client, _)| *client)
            .collect()
    }

    fn members(&self, topic: &Topic) -> Vec<Member> {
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

    fn joined_as(&self, client: ClientId, topic: &Topic) -> Option<Member> {
        self.seats.get(&client)?.joined.get(topic).cloned()
    }

    fn up(&mut self, client: ClientId, up: Up) {
        match up {
            Up::Join { topic, attributes } => self.join(client, topic, attributes),
            Up::Leave { topic } => self.leave(client, &topic),
            Up::Say { topic, kind, text, to } => {
                let Some(from) = self.joined_as(client, &topic) else { return };
                let down = self.here(Event::Said { topic, from, kind, text, to });
                self.said(&down, Some(client));
            }
            Up::Update { topic, attributes } => self.change(client, &topic, |m| {
                m.attributes = attributes;
            }),
            Up::Rename { name } => {
                let topics: Vec<Topic> = self
                    .seats
                    .get(&client)
                    .map(|seat| {
                        seat.joined
                            .keys()
                            .filter(|t| t.conference() == Conference::Convers)
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                for topic in topics {
                    self.change(client, &topic, |m| m.attributes.name.clone_from(&name));
                }
            }
            Up::Invite { to, topic } => self.invite(client, to, topic),
            Up::SetTopic { topic, text } => {
                let Some(by) = self.joined_as(client, &topic) else { return };
                let down = self.here(Event::TopicSet { topic, by, text });
                self.tell_room(&down, None);
                self.tell_component(&down);
            }
            Up::Members { topic } => self.members_to(client, topic),
            Up::Topics { conference } => self.topics_to(client, conference),
            Up::History { topic } => {
                if let Some(component) = self.components.get(&topic.conference()) {
                    let _ = component.send(Heard::HistoryAsked { client, topic });
                }
            }
        }
    }

    fn members_to(&mut self, client: ClientId, topic: Topic) {
        let sequence = self.rooms.get(&topic).map_or(0, |room| room.sequence);
        let members = self.members(&topic);
        let down = Down {
            at: self.clock.now(),
            origin: Node::Here,
            sequence,
            event: Event::Joined { topic, members },
        };
        self.tell([client], &down);
    }

    fn topics_to(&mut self, client: ClientId, conference: Conference) {
        let topics = self
            .rooms
            .keys()
            .filter(|topic| topic.conference() == conference)
            .map(|topic| (topic.clone(), self.members(topic)))
            .collect();
        let down = Down {
            at: self.clock.now(),
            origin: Node::Here,
            sequence: 0,
            event: Event::Topics { conference, topics },
        };
        self.tell([client], &down);
    }

    fn join(&mut self, client: ClientId, topic: Topic, attributes: Attributes) {
        let Some(seat) = self.seats.get_mut(&client) else { return };
        if seat.joined.contains_key(&topic) {
            return;
        }
        let member = Member { callsign: seat.caller.to_string(), node: Node::Here, attributes };
        seat.joined.insert(topic.clone(), member.clone());
        self.rooms.entry(topic.clone()).or_default().local.insert(client);
        let down = self.here(Event::Arrived { topic: topic.clone(), member });
        self.tell_room(&down, Some(client));
        self.tell_component(&down);
        self.members_to(client, topic);
    }

    fn leave(&mut self, client: ClientId, topic: &Topic) {
        let Some(member) = self.seats.get_mut(&client).and_then(|seat| seat.joined.remove(topic))
        else {
            return;
        };
        if let Some(room) = self.rooms.get_mut(topic) {
            room.local.remove(&client);
        }
        let down = self.here(Event::Departed { topic: topic.clone(), member });
        self.tell_room(&down, None);
        self.tell_component(&down);
        self.forget_if_empty(topic);
    }

    fn forget_if_empty(&mut self, topic: &Topic) {
        if self.rooms.get(topic).is_some_and(Room::is_empty) {
            self.rooms.remove(topic);
        }
    }

    fn change(&mut self, client: ClientId, topic: &Topic, edit: impl FnOnce(&mut Member)) {
        let Some(member) = self.seats.get_mut(&client).and_then(|seat| seat.joined.get_mut(topic))
        else {
            return;
        };
        edit(member);
        let member = member.clone();
        let down = self.here(Event::Changed { topic: topic.clone(), member });
        self.tell_room(&down, None);
        self.tell_component(&down);
    }

    fn said(&mut self, down: &Down, sender: Option<ClientId>) {
        let Event::Said { topic, to, .. } = &down.event else { return };
        match to {
            None => self.tell_room(down, None),
            Some(who) => {
                let mut clients = self.answering(topic.conference(), who);
                clients.extend(sender.filter(|sender| !clients.contains(sender)));
                self.tell(clients, down);
            }
        }
        if sender.is_some() {
            self.tell_component(down);
        }
    }

    fn invite(&mut self, client: ClientId, to: String, topic: Topic) {
        let Some(seat) = self.seats.get(&client) else { return };
        let from = seat
            .joined
            .get(&topic)
            .or_else(|| {
                seat.joined
                    .iter()
                    .find(|(t, _)| t.conference() == topic.conference())
                    .map(|(_, m)| m)
            })
            .cloned()
            .unwrap_or_else(|| Member {
                callsign: seat.caller.to_string(),
                node: Node::Here,
                attributes: Attributes::default(),
            });
        let invited = self.answering(topic.conference(), &to);
        let down = self.here(Event::Invited { topic: topic.clone(), from, to });
        self.tell(invited, &down);
        self.tell_component(&down);
        self.forget_if_empty(&topic);
    }

    fn detach(&mut self, client: ClientId) {
        let topics: Vec<Topic> = self
            .seats
            .get(&client)
            .map(|seat| seat.joined.keys().cloned().collect())
            .unwrap_or_default();
        for topic in &topics {
            self.leave(client, topic);
        }
        self.seats.remove(&client);
    }

    fn publish(&mut self, Published { at, node, event }: Published) -> Option<Down> {
        let topic = event.topic()?.clone();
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
            Event::Joined { .. } | Event::Topics { .. } => return None,
            Event::Said { .. } | Event::Invited { .. } | Event::TopicSet { .. } => {}
        }
        let down = self.stamp(Node::Remote(node), at, event);
        match &down.event {
            Event::Said { .. } => self.said(&down, None),
            Event::Invited { to, .. } => self.tell(self.answering(topic.conference(), to), &down),
            _ => self.tell_room(&down, None),
        }
        self.forget_if_empty(&topic);
        Some(down)
    }
}

#[cfg(test)]
mod tests;
