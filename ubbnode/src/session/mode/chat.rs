// SPDX-License-Identifier: ISC

//! Chat session mode.
//!
//! Design: [session-modes](/docs/ubbnode/design/session-modes.md)

use std::fmt::Write as _;

use bstr::{BStr, BString, ByteSlice, ByteVec};
use chatd_client::chat::Topic as Room;
use chatd_client::conference::{
    Attributes, ChatLink, Conference, Down, Event, Kind, KnownNode, Member, Node, Topic,
};
use urf::netrom;
use urf::station;
use urf_mail::octets;
use urf_term::Tty;

use super::relay::{self, Attached, Relay, Then};
use super::{Leave, Mode};
use crate::definitions::bind::{Bound, Reads, Signature};
use crate::definitions::{Definitions, Diagnostic, Invocation, ValueType, parsed_once};
use crate::session::State;
use async_trait::async_trait;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChatCommands {
    Topic(BString),
    Users,
    Send(station::Id, BString),
    Name(BString),
    Qth(BString),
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
            "known" => Self::Known,
            "ports" => Self::Ports,
            "history" => Self::History(bound.int_as("minutes")?),
            "force" => Self::Force,
            "help" => Self::Help,
            "bye" => Self::Bye,
            "quit" => Self::Quit,
            other => return Err(Diagnostic::unknown(other)),
        })
    }
}

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    struct Display: u8 {
        const ECHO = 1;
        const BELLS = 1 << 1;
        const NAMES = 1 << 2;
        const TIMES = 1 << 3;
    }
}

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
    greeting: Option<BString>,
}

fn listing(members: &[Member]) -> BString {
    let lines = members.iter().map(|member| match &member.node {
        Node::Here | Node::Seat(_) => octets::between("  ", &member.callsign, "\n"),
        Node::Remote(node) => octets::between("  ", &member.callsign, &format!(" @ {node}\n")),
    });
    bstr::concat(lines).into()
}

fn users_in(room: &Room, members: &[Member]) -> BString {
    ["Users in topic ".as_bytes(), room.as_bstr(), b":\n", &listing(members)].concat().into()
}

fn help() -> String {
    let mut out = String::from("Chat commands:\n");
    for entry in definitions().help() {
        let _ = writeln!(out, "  /{:<12} {}", entry.command, entry.description);
    }
    out
}

fn toggle(display: &mut Display, flag: Display, label: &str) -> String {
    display.toggle(flag);
    format!("{label}: {}\n", if display.contains(flag) { "ON" } else { "OFF" })
}

fn arrived_or_left(member: &Member, what: &str) -> BString {
    let said = match &member.node {
        Node::Here | Node::Seat(_) => format!(" has {what} the chat\n"),
        Node::Remote(node) => format!(" ({node}) has {what} the chat\n"),
    };
    octets::between("*** ", &member.callsign, &said)
}

impl ChatMode {
    pub(crate) async fn join(
        conferences: chatd_client::conference::Conferences,
        joining: Joining,
    ) -> Result<Self, chatd_client::Error> {
        let room = Room::default();
        let topic = Topic::Chat(room.clone());
        let (attached, members) = Attached::join(
            conferences,
            joining.caller,
            super::Kind::Chat,
            &topic,
            &joining.attributes,
        )
        .await?;
        let greeting =
            octets::between(&format!("{}Users:\n", joining.greeting), listing(&members), "");
        Ok(Self {
            attached,
            room,
            attributes: joining.attributes,
            display: Display::default(),
            greeting: Some(greeting),
        })
    }

    fn topic(&self) -> Topic {
        Topic::Chat(self.room.clone())
    }

    async fn update(&mut self) {
        let (topic, attributes) = (self.topic(), self.attributes.clone());
        let updated = self.attached.seated().update(&topic, &attributes).await;
        self.attached.told(updated);
    }

    async fn users(&mut self) -> BString {
        let topic = self.topic();
        let members = self.attached.conferences().members(&topic).await;
        let members = self.attached.told(members);
        users_in(&self.room, &members)
    }

    async fn moved(&mut self, new: BString) -> BString {
        let room = Room::new(new);
        if room == self.room {
            return octets::between("Topic changed to: ", self.room.as_bstr(), "\n");
        }
        self.room = room;
        let (topic, attributes) = (self.topic(), self.attributes.clone());
        let members = self.attached.enter(&topic, &attributes).await;
        let members = self.attached.told(members);
        let changed = octets::between("Topic changed to: ", self.room.as_bstr(), "\n");
        [changed, users_in(&self.room, &members)].concat().into()
    }

    async fn history(&mut self, minutes: u32) -> BString {
        let since =
            jiff::Timestamp::now() - jiff::SignedDuration::from_secs(i64::from(minutes) * 60);
        let topic = self.topic();
        let said = self.attached.conferences().history(&topic).await;
        let said = self.attached.told(said);
        let mut shown = BString::from(format!("History (last {minutes} min):\n"));
        for down in said.iter().filter(|down| down.at >= since) {
            if let Event::Said { from, kind, text, to, .. } = &down.event {
                let to = to.as_ref().map(AsRef::as_ref);
                if let Some(line) = self.said(down, from, *kind, text.as_ref(), to) {
                    shown.push_str(line);
                }
            }
        }
        shown
    }

    async fn command(&mut self, command: ChatCommands) -> Then {
        let shown = match command {
            ChatCommands::Topic(new) if new.is_empty() => {
                let topics = self.attached.conferences().topics(Conference::Chat).await;
                active_topics(&self.attached.told(topics))
            }
            ChatCommands::Topic(new) => self.moved(new).await,
            ChatCommands::Users => self.users().await,
            ChatCommands::Send(to, text) => {
                let (to, topic) = (to.to_string(), self.topic());
                let addressee = Some(to.as_bytes().as_bstr());
                let seated = self.attached.seated();
                let said = seated.say(&topic, Kind::Line, text.as_ref(), addressee).await;
                self.attached.told(said);
                octets::between(&format!("Private to {to}: "), text, "\n")
            }
            ChatCommands::Name(name) if name.is_empty() => {
                octets::between("Name: ", &self.attributes.name, "\n")
            }
            ChatCommands::Name(name) => {
                self.attributes.name.clone_from(&name);
                self.update().await;
                octets::between("Name set to: ", name, "\n")
            }
            ChatCommands::Qth(qth) if qth.is_empty() => {
                octets::between("QTH: ", &self.attributes.qth, "\n")
            }
            ChatCommands::Qth(qth) => {
                self.attributes.qth.clone_from(&qth);
                self.update().await;
                octets::between("QTH set to: ", qth, "\n")
            }
            ChatCommands::Echo => toggle(&mut self.display, Display::ECHO, "Echo").into(),
            ChatCommands::Alert => toggle(&mut self.display, Display::BELLS, "Bells").into(),
            ChatCommands::ShowNames => {
                toggle(&mut self.display, Display::NAMES, "Show Names").into()
            }
            ChatCommands::Time => toggle(&mut self.display, Display::TIMES, "Show Time").into(),
            ChatCommands::Known => {
                let nodes = self.attached.conferences().nodes().await;
                known_nodes(&self.attached.told(nodes))
            }
            ChatCommands::Ports => {
                let links = self.attached.conferences().links().await;
                ports(&self.attached.told(links)).into()
            }
            ChatCommands::History(minutes) => self.history(minutes).await,
            ChatCommands::Force => {
                let relinked = self.attached.conferences().relink().await;
                self.attached.told(relinked);
                "Link reconnect forced\n".into()
            }
            ChatCommands::Help => help().into(),
            ChatCommands::Bye => {
                let topic = self.topic();
                self.attached.leave(&topic).await;
                return Then::Leave(Some(Leave::Back));
            }
            ChatCommands::Quit => return Then::Leave(None),
        };
        Then::Show(Some(shown))
    }

    fn line(&self, down: &Down, from: &Member, text: &BStr) -> BString {
        let mut out = BString::default();
        if self.display.contains(Display::BELLS) && !self.attached.mine(from) {
            out.push(b'\x07');
        }
        if self.display.contains(Display::TIMES) {
            out.push_str(down.at.strftime("%H:%M ").to_string());
        }
        out.push_str(&from.callsign);
        if self.display.contains(Display::NAMES) && !from.attributes.name.is_empty() {
            out.push_str(octets::between(" (", &from.attributes.name, ")"));
        }
        out.push_str(octets::between(": ", text, "\n"));
        out
    }

    fn said(
        &self,
        down: &Down,
        from: &Member,
        kind: Kind,
        text: &BStr,
        to: Option<&BStr>,
    ) -> Option<BString> {
        let shown = self.display.contains(Display::ECHO) || !self.attached.mine(from);
        match (kind, to) {
            (_, Some(to)) => (!self.attached.mine(from)
                && self.attached.answers_to(to, &self.attributes))
            .then(|| relay::of_two("*** Private from ", from.callsign.as_ref(), ": ", text)),
            (Kind::Notice, None) => Some(octets::between("*** ", text, "\n")),
            (Kind::Action, None) if shown => {
                Some(relay::of_two("* ", from.callsign.as_ref(), " ", text))
            }
            (Kind::Line, None) if shown => Some(self.line(down, from, text)),
            (Kind::Action | Kind::Line, None) => None,
        }
    }
}

impl Relay for ChatMode {
    fn attached(&mut self) -> &mut Attached {
        &mut self.attached
    }

    async fn rejoin(&mut self) -> Result<Option<BString>, chatd_client::Error> {
        let (topic, attributes) = (self.topic(), self.attributes.clone());
        let members = self.attached.enter(&topic, &attributes).await?;
        Ok(Some(users_in(&self.room, &members)))
    }

    async fn typed(&mut self, line: &BStr) -> Then {
        let line = line.trim_ascii();
        if line.is_empty() {
            return Then::Show(None);
        }
        let Some(command) = line.strip_prefix(b"/") else {
            let topic = self.topic();
            let said = self.attached.seated().say(&topic, Kind::Line, line.as_bstr(), None).await;
            self.attached.told(said);
            return Then::Show(None);
        };
        let bound = match definitions().resolve(command) {
            Ok(bound) => bound,
            Err(shown) => return Then::Show(Some(shown.line())),
        };
        match ChatCommands::bind(&bound.verb.bind, &bound) {
            Ok(command) => self.command(command).await,
            Err(shown) => Then::Show(Some(shown.line())),
        }
    }

    fn heard(&mut self, down: &Down) -> Option<BString> {
        if !down.event.is_private() && *down.event.topic() != self.topic() {
            return None;
        }
        match &down.event {
            Event::Arrived { member, .. } if !self.attached.mine(member) => {
                Some(arrived_or_left(member, "joined"))
            }
            Event::Departed { member, .. } if !self.attached.mine(member) => {
                Some(arrived_or_left(member, "left"))
            }
            Event::Said { from, kind, text, to, .. } => {
                self.said(down, from, *kind, text.as_ref(), to.as_ref().map(AsRef::as_ref))
            }
            Event::TopicSet { by, text, .. } => {
                Some(relay::of_two("*** ", by.callsign.as_ref(), " set the topic: ", text.as_ref()))
            }
            Event::Invited { from, .. } => Some(relay::of_two(
                "*** ",
                from.callsign.as_ref(),
                " invites you to ",
                self.room.as_bstr(),
            )),
            Event::Arrived { .. } | Event::Departed { .. } | Event::Changed { .. } => None,
        }
    }
}

fn known_nodes(nodes: &[KnownNode]) -> BString {
    let mut shown = BString::from("Known nodes:\n");
    for node in nodes {
        let label = netrom::label(&node.id, node.alias.as_ref());
        shown.push_str(match (&node.version, node.local) {
            (_, true) => format!("  {label} *local*\n").into(),
            (Some(version), false) => octets::between(&format!("  {label} v"), version, "\n"),
            (None, false) => format!("  {label} v?\n").into(),
        });
    }
    shown
}

fn ports(links: &[ChatLink]) -> String {
    let mut shown = String::from("Chat links:\n");
    if links.is_empty() {
        shown.push_str("  (none configured)\n");
    }
    for link in links {
        let _ = writeln!(
            shown,
            "  {} — {}",
            netrom::label(&link.id, link.alias.as_ref()),
            link.life.name()
        );
    }
    shown
}

fn active_topics(topics: &[(Topic, Vec<Member>)]) -> BString {
    let mut shown = BString::from("Active Topics are:\n");
    for (topic, members) in topics {
        let Topic::Chat(room) = topic else { continue };
        shown.push_str(octets::between("", room.as_bstr(), "\n"));
        if !members.is_empty() {
            shown.push_str("  ");
            for member in members {
                shown.push_str(octets::between(" ", &member.callsign, ""));
            }
            shown.push(b'\n');
        }
    }
    shown
}

#[async_trait]
impl Mode for ChatMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        if let Some(greeting) = self.greeting.take()
            && state.say(tty, greeting).await.is_err()
        {
            return None;
        }
        if let Err(left) = relay::renew(self, tty, state).await {
            return left;
        }
        relay::relay(self, tty, state).await
    }
}

#[cfg(test)]
mod tests;
