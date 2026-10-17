// SPDX-License-Identifier: ISC

//! Chat session mode.
//!
//! Design: [session-modes](/docs/ubbnode/design/session-modes.md)

use std::fmt::Write as _;

use urf::chat::message::Topic as Room;
use urf::station::bus::{Attributes, Conference, Down, Event, Kind, Member, Node, Topic, Up};
use urf::tty::Tty;
use urf::types::station;

use super::relay::{self, Attached, Relay, Then};
use super::{Leave, Mode};
use crate::definitions::bind::{Bound, Reads, Signature};
use crate::definitions::{Definitions, Diagnostic, Invocation, ValueType, parsed_once};
use crate::session::State;
use async_trait::async_trait;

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
    History(u32),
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
    Signature {
        operation: "history",
        params: &[Reads::optional("minutes", ValueType::Int)],
        quals: &[],
    },
    Signature { operation: "help", params: &[], quals: &[] },
    Signature { operation: "bye", params: &[], quals: &[] },
    Signature { operation: "quit", params: &[], quals: &[] },
];

const CHAT: &str = include_str!("definitions/chat.kdl");

parsed_once! { fn definitions() -> Definitions = CHAT; }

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
            "history" => Self::History(bound.int_as("minutes")?),
            "help" => Self::Help,
            "bye" => Self::Bye,
            "quit" => Self::Quit,
            other => return Err(Diagnostic::Unknown(other.to_owned())),
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Display {
    echo: bool,
    bells: bool,
    names: bool,
    times: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Nothing,
    Users,
    Joining,
}

const GREETING: std::time::Duration = std::time::Duration::from_secs(10);

pub(crate) const BEHIND: &str = "*** You were disconnected from chat for falling behind.\n";

pub(crate) struct Joining {
    pub(crate) caller: station::Id,
    pub(crate) attributes: Attributes,
    pub(crate) greeting: String,
}

pub(crate) struct ChatMode {
    attached: Attached,
    room: Room,
    attributes: Attributes,
    display: Display,
    asked: Asked,
    history: Option<(jiff::Timestamp, jiff::Timestamp)>,
    greeting: Option<String>,
}

fn listing(members: &[Member]) -> String {
    let mut out = String::new();
    for member in members {
        let _ = match &member.node {
            Node::Here => writeln!(out, "  {}", member.callsign),
            Node::Remote(node) => writeln!(out, "  {} @ {node}", member.callsign),
        };
    }
    out
}

fn help() -> String {
    let mut out = String::from("Chat commands:\n");
    for entry in definitions().help() {
        let _ = writeln!(out, "  /{:<12} {}", entry.command, entry.description);
    }
    out
}

fn toggle(flag: &mut bool, label: &str) -> String {
    *flag = !*flag;
    format!("{label}: {}\n", if *flag { "ON" } else { "OFF" })
}

fn arrived_or_left(member: &Member, what: &str) -> String {
    match &member.node {
        Node::Here => format!("*** {} has {what} the chat\n", member.callsign),
        Node::Remote(node) => format!("*** {} ({node}) has {what} the chat\n", member.callsign),
    }
}

impl ChatMode {
    pub(crate) async fn join(
        bus: urf::station::bus::Bus,
        joining: Joining,
    ) -> Result<Self, urf::station::Error> {
        let room = Room::default();
        let join =
            Up::Join { topic: Topic::Chat(room.clone()), attributes: joining.attributes.clone() };
        let attached = Attached::join(bus, joining.caller, super::Kind::Chat, &join).await?;
        Ok(Self {
            attached,
            room,
            attributes: joining.attributes,
            display: Display::default(),
            asked: Asked::Joining,
            history: None,
            greeting: Some(joining.greeting),
        })
    }

    fn topic(&self) -> Topic {
        Topic::Chat(self.room.clone())
    }

    async fn update(&self) {
        self.attached
            .say(Up::Update { topic: self.topic(), attributes: self.attributes.clone() })
            .await;
    }

    async fn moved(&mut self, new: String) -> String {
        let room = Room::new(new);
        if room != self.room {
            self.attached.say(Up::Leave { topic: self.topic() }).await;
            self.room = room;
            self.attached
                .say(Up::Join { topic: self.topic(), attributes: self.attributes.clone() })
                .await;
            self.asked = Asked::Users;
        }
        format!("Topic changed to: {}\n", self.room)
    }

    async fn command(&mut self, command: ChatCommands) -> Then {
        let shown = match command {
            ChatCommands::Topic(new) if new.is_empty() => {
                self.attached.say(Up::Topics { conference: Conference::Chat }).await;
                return Then::Show(None);
            }
            ChatCommands::Topic(new) => self.moved(new).await,
            ChatCommands::Users => {
                self.asked = Asked::Users;
                self.attached.say(Up::Members { topic: self.topic() }).await;
                return Then::Show(None);
            }
            ChatCommands::Send(to, text) => {
                let to = to.to_string();
                let say = Up::Say {
                    topic: self.topic(),
                    kind: Kind::Line,
                    text: text.clone(),
                    to: Some(to.clone()),
                };
                self.attached.say(say).await;
                format!("Private to {to}: {text}\n")
            }
            ChatCommands::Name(name) if name.is_empty() => {
                format!("Name: {}\n", self.attributes.name)
            }
            ChatCommands::Name(name) => {
                self.attributes.name.clone_from(&name);
                self.update().await;
                format!("Name set to: {name}\n")
            }
            ChatCommands::Qth(qth) if qth.is_empty() => format!("QTH: {}\n", self.attributes.qth),
            ChatCommands::Qth(qth) => {
                self.attributes.qth.clone_from(&qth);
                self.update().await;
                format!("QTH set to: {qth}\n")
            }
            ChatCommands::Echo => toggle(&mut self.display.echo, "Echo"),
            ChatCommands::Alert => toggle(&mut self.display.bells, "Bells"),
            ChatCommands::ShowNames => toggle(&mut self.display.names, "Show Names"),
            ChatCommands::Time => toggle(&mut self.display.times, "Show Time"),
            ChatCommands::History(minutes) => {
                let now = jiff::Timestamp::now();
                let since = now - jiff::SignedDuration::from_secs(i64::from(minutes) * 60);
                self.history = Some((since, now));
                self.attached.say(Up::History { topic: self.topic() }).await;
                format!("History (last {minutes} min):\n")
            }
            ChatCommands::Help => help(),
            ChatCommands::Bye => {
                self.attached.leave(Up::Leave { topic: self.topic() }).await;
                return Then::Leave(Some(Leave::Back));
            }
            ChatCommands::Quit => return Then::Leave(None),
        };
        Then::Show(Some(shown))
    }

    fn line(&self, down: &Down, from: &Member, text: &str) -> String {
        let mut out = String::new();
        if self.display.bells && !self.attached.mine(from) {
            out.push('\x07');
        }
        if self.display.times {
            let _ = write!(out, "{} ", down.at.strftime("%H:%M"));
        }
        out.push_str(&from.callsign);
        if self.display.names && !from.attributes.name.is_empty() {
            let _ = write!(out, " ({})", from.attributes.name);
        }
        let _ = writeln!(out, ": {text}");
        out
    }

    fn replayed_too_early(&self, down: &Down) -> bool {
        self.history.is_some_and(|(since, asked)| down.at < asked && down.at < since)
    }

    fn said(
        &self,
        down: &Down,
        from: &Member,
        kind: Kind,
        text: &str,
        to: Option<&str>,
    ) -> Option<String> {
        if self.replayed_too_early(down) {
            return None;
        }
        let shown = self.display.echo || !self.attached.mine(from);
        match (kind, to) {
            (_, Some(_)) if self.attached.mine(from) => None,
            (_, Some(_)) => Some(format!("*** Private from {}: {text}\n", from.callsign)),
            (Kind::Notice, None) => Some(format!("*** {text}\n")),
            (Kind::Action, None) if shown => Some(format!("* {} {text}\n", from.callsign)),
            (Kind::Line, None) if shown => Some(self.line(down, from, text)),
            (Kind::Action | Kind::Line, None) => None,
        }
    }

    fn members(&mut self, members: &[Member]) -> Option<String> {
        match std::mem::replace(&mut self.asked, Asked::Nothing) {
            Asked::Users => Some(format!("Users in topic {}:\n{}", self.room, listing(members))),
            Asked::Joining => {
                let greeting = self.greeting.take().unwrap_or_default();
                Some(format!("{greeting}Users:\n{}", listing(members)))
            }
            Asked::Nothing => None,
        }
    }

    async fn greet(&mut self, tty: &mut Tty) -> Option<Leave> {
        while self.greeting.is_some() {
            let shown = match tokio::time::timeout(GREETING, self.attached.heard()).await {
                Ok(Ok(down)) => self.heard(&down),
                Ok(Err(gone)) => return relay::gone(tty, gone, BEHIND).await,
                Err(_) => self.greeting.take(),
            };
            if let Some(text) = shown
                && tty.send(&text).await.is_err()
            {
                return None;
            }
        }
        None
    }
}

impl Relay for ChatMode {
    const BEHIND: &'static str = BEHIND;

    fn attached(&mut self) -> &mut Attached {
        &mut self.attached
    }

    fn rejoin(&mut self) -> Up {
        self.asked = Asked::Users;
        self.greeting = None;
        Up::Join { topic: self.topic(), attributes: self.attributes.clone() }
    }

    async fn typed(&mut self, line: &str) -> Then {
        let line = line.trim();
        if line.is_empty() {
            return Then::Show(None);
        }
        let Some(command) = line.strip_prefix('/') else {
            let text = line.to_owned();
            self.attached
                .say(Up::Say { topic: self.topic(), kind: Kind::Line, text, to: None })
                .await;
            return Then::Show(None);
        };
        let bound = match definitions().resolve(command) {
            Ok(bound) => bound,
            Err(shown) => return Then::Show(Some(format!("{shown}\n"))),
        };
        match ChatCommands::bind(&bound.verb.bind, &bound) {
            Ok(command) => self.command(command).await,
            Err(shown) => Then::Show(Some(format!("{shown}\n"))),
        }
    }

    fn heard(&mut self, down: &Down) -> Option<String> {
        if let Event::Topics { topics, .. } = &down.event {
            return Some(active_topics(topics));
        }
        if down.event.topic() != Some(&self.topic()) {
            return None;
        }
        match &down.event {
            Event::Joined { members, .. } => self.members(members),
            Event::Arrived { member, .. } if !self.attached.mine(member) => {
                Some(arrived_or_left(member, "joined"))
            }
            Event::Departed { member, .. } if !self.attached.mine(member) => {
                Some(arrived_or_left(member, "left"))
            }
            Event::Said { from, kind, text, to, .. } => {
                self.said(down, from, *kind, text, to.as_deref())
            }
            Event::TopicSet { by, text, .. } => {
                Some(format!("*** {} set the topic: {text}\n", by.callsign))
            }
            Event::Invited { from, .. } => {
                Some(format!("*** {} invites you to {}\n", from.callsign, self.room))
            }
            Event::Arrived { .. }
            | Event::Departed { .. }
            | Event::Changed { .. }
            | Event::Topics { .. } => None,
        }
    }
}

fn active_topics(topics: &[(Topic, Vec<Member>)]) -> String {
    let mut shown = String::from("Active Topics are:\n");
    for (topic, members) in topics {
        let Topic::Chat(room) = topic else { continue };
        shown.push_str(&format!("{room}\n"));
        if !members.is_empty() {
            shown.push_str("  ");
            for member in members {
                shown.push_str(&format!(" {}", member.callsign));
            }
            shown.push('\n');
        }
    }
    shown
}

#[async_trait]
impl Mode for ChatMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        if let Err(left) = relay::renew(self, tty).await {
            return Some(left);
        }
        if let Some(left) = self.greet(tty).await {
            return Some(left);
        }
        relay::relay(self, tty, state).await
    }

    fn suspend(&mut self, _tty: &mut Tty) {}
}

#[cfg(test)]
mod tests;
