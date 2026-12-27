// SPDX-License-Identifier: ISC

//! The CONVERS conference as a session mode.
//!
//! Design: [convers](/docs/chatd/design/convers.md),
//! [session-modes](/docs/ubbnode/design/session-modes.md)

use std::collections::BTreeMap;
use std::fmt::Write as _;

use chatd_client::conference::{
    Attributes, Conference as Which, Conferences, Down, Event, Kind, Member, Node, Topic,
};
use chatd_client::convers::{Channel, Name, REVISION};
use urf::station;
use urf_mail::octets;
use urf_term::Tty;

use super::relay::{self, Attached, Relay, Then};
use super::{Leave, Mode, Next};
use crate::definitions::bind::{Bound, Reads, Signature};
use crate::definitions::{Binding, Diagnostic, Invocation, ValueType, parsed_once};
use crate::session::State;
use async_trait::async_trait;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConversCommands {
    Help,
    Bye,
    Channel(Option<String>),
    Invite { who: Name, channel: Option<Channel> },
    Message { who: Name, text: String },
    Name(Option<Name>),
    Personal(String),
    Version,
    Who,
}

const SIGNATURES: &[Signature] = &[
    Signature { operation: "bye", params: &[], quals: &[] },
    Signature {
        operation: "channel",
        params: &[Reads::optional("which", ValueType::Word)],
        quals: &[],
    },
    Signature { operation: "help", params: &[], quals: &[] },
    Signature {
        operation: "invite",
        params: &[
            Reads::required("who", ValueType::Word),
            Reads::optional("channel", ValueType::Int),
        ],
        quals: &[],
    },
    Signature {
        operation: "msg",
        params: &[
            Reads::required("who", ValueType::Word),
            Reads::required("text", ValueType::Text),
        ],
        quals: &[],
    },
    Signature {
        operation: "name",
        params: &[Reads::optional("name", ValueType::Text)],
        quals: &[],
    },
    Signature {
        operation: "personal",
        params: &[Reads::optional("text", ValueType::Text)],
        quals: &[],
    },
    Signature { operation: "version", params: &[], quals: &[] },
    Signature { operation: "who", params: &[], quals: &[] },
];

const CONVERS: &str = include_str!("definitions/convers.kdl");

parsed_once! { fn definitions() -> Binding<ConversCommands> = CONVERS; }

impl Bound for ConversCommands {
    const NAME: &'static str = "ConversCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        let text = |name| bound.text_opt(name).map(|text| octets::lossy(&text.unwrap_or_default()));
        Ok(match operation {
            "bye" => Self::Bye,
            "channel" => Self::Channel(bound.word_opt("which")?.map(|which| octets::lossy(&which))),
            "help" => Self::Help,
            "invite" => Self::Invite {
                who: addressee(operation, bound)?,
                channel: bound.int_opt_as("channel")?.map(Channel),
            },
            "msg" => Self::Message {
                who: addressee(operation, bound)?,
                text: octets::lossy(&bound.text("text")?),
            },
            "name" => Self::Name(Name::parse(&text("name")?)),
            "personal" => Self::Personal(text("text")?),
            "version" => Self::Version,
            "who" => Self::Who,
            other => return Err(Diagnostic::unknown(other)),
        })
    }
}

fn addressee(verb: &str, bound: &Invocation<'_>) -> Result<Name, Diagnostic> {
    let got = bound.word("who")?;
    Name::parse(&octets::lossy(&got)).ok_or_else(|| Diagnostic::BadValue {
        verb: verb.to_owned(),
        place: "who".to_owned(),
        expected: "a name".to_owned(),
        got,
    })
}

pub(super) fn command(typed: &str) -> Result<ConversCommands, Diagnostic> {
    if typed.trim().is_empty() {
        return Ok(ConversCommands::Help);
    }
    let bound = definitions().resolve(typed)?;
    ConversCommands::bind(&bound.verb.bind, &bound)
}

fn help() -> String {
    let mut out = String::from("CONVERS commands:\n");
    for entry in definitions().help() {
        let _ = writeln!(out, "  /{:<12} {}", entry.command, entry.description);
    }
    out.push_str("Anything else goes to your channel.\n");
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    Node,
    Address,
}

impl Entry {
    pub(crate) fn of(initial: &Next) -> Self {
        if *initial == Next::Convers { Self::Address } else { Self::Node }
    }
}

pub(crate) struct Conference {
    pub(crate) host: Name,
    pub(crate) names: BTreeMap<String, Channel>,
}

impl Conference {
    pub(crate) fn of(config: &urf_config::Config) -> Option<Self> {
        let convers = config.services.as_ref()?.convers.as_ref()?;
        let host = Name::of_host(convers.host.as_ref(), &config.station.id);
        let names = convers
            .channels
            .iter()
            .map(|(name, &n)| (name.to_ascii_lowercase(), Channel(n)))
            .collect();
        Some(Self { host, names })
    }
}

fn answering<'a>(
    topics: &'a [(Topic, Vec<Member>)],
    name: &'a str,
) -> impl Iterator<Item = &'a Member> {
    topics
        .iter()
        .flat_map(|(_, members)| members)
        .filter(move |member| member.node.is_here() && member.answers_to(name))
}

fn taken(name: &str) -> String {
    format!("*** {name} is taken here.  Choose another.\n")
}

async fn sign_on(
    conferences: &Conferences,
    callsign: &str,
    channel: Channel,
) -> Result<(String, String), chatd_client::Error> {
    let topics = conferences.topics(Which::Convers).await?;
    let (name, shown) = if answering(&topics, callsign).next().is_some() {
        (String::new(), taken(callsign))
    } else {
        (callsign.to_owned(), format!("*** You are {callsign} on channel {channel}.\n"))
    };
    Ok((name, format!("CONVERS.  /? for help.\n{shown}")))
}

type Names = BTreeMap<(String, Node), String>;

fn key(member: &Member) -> (String, Node) {
    (member.callsign.clone(), member.node.clone())
}

fn names(members: &[Member]) -> Names {
    members.iter().map(|member| (key(member), ConversMode::named(member))).collect()
}

pub(crate) struct ConversMode {
    attached: Attached,
    conference: Conference,
    channel: Channel,
    names: Names,
    attributes: Attributes,
    greeting: Option<String>,
}

impl ConversMode {
    pub(crate) async fn join(
        conferences: Conferences,
        caller: station::Id,
        conference: Conference,
        entry: Entry,
    ) -> Result<Self, chatd_client::Error> {
        let channel = Channel::default();
        let (name, greeting) = match entry {
            Entry::Node => sign_on(&conferences, &caller.to_string(), channel).await?,
            Entry::Address => (
                String::new(),
                "CONVERS.  Type /name <yours> before you speak, /? for help.\n".to_owned(),
            ),
        };
        let attributes = Attributes { name, ..Attributes::default() };
        let topic = Topic::Convers(channel);
        let (attached, members) =
            Attached::join(conferences, caller, super::Kind::Convers, &topic, &attributes).await?;
        let (names, greeting) = (names(&members), Some(greeting));
        Ok(Self { attached, conference, channel, names, attributes, greeting })
    }

    fn topic(&self) -> Topic {
        Topic::Convers(self.channel)
    }

    fn named(member: &Member) -> String {
        if member.attributes.name.is_empty() {
            member.callsign.to_ascii_lowercase()
        } else {
            member.attributes.name.clone()
        }
    }

    fn answers_to_me(&self, who: &str) -> bool {
        self.attached.answers_to(who, &self.attributes)
    }

    async fn move_to(&mut self, which: Option<&str>) -> String {
        let Some(which) = which else {
            return format!("*** You are on channel {}.\n", self.channel);
        };
        let named = self.conference.names.get(&which.to_ascii_lowercase()).copied();
        let Some(to) = named.or_else(|| which.parse().ok()) else {
            return format!("*** {which} is no channel here.\n");
        };
        if to == self.channel {
            return format!("*** Already on channel {to}.\n");
        }
        self.channel = to;
        let (topic, attributes) = (self.topic(), self.attributes.clone());
        let entered = self.attached.enter(&topic, &attributes).await;
        self.names = names(&self.attached.told(entered));
        format!("*** Now on channel {to}.\n")
    }

    async fn rename(&mut self, name: &Name) -> String {
        let name = &name.to_string();
        let topics = self.attached.conferences().topics(Which::Convers).await;
        let topics = self.attached.told(topics);
        if answering(&topics, name).any(|member| !self.attached.mine(member)) {
            return taken(name);
        }
        name.clone_into(&mut self.attributes.name);
        let renamed = self.attached.seated().rename(name).await;
        self.attached.told(renamed);
        format!("*** You are {name} on channel {}.\n", self.channel)
    }

    async fn speak(&mut self, line: &str) -> Then {
        if self.attributes.name.is_empty() {
            return Then::Show(Some("*** Tell me who you are first: /name <yours>.\n".to_owned()));
        }
        if !line.is_empty() {
            let topic = self.topic();
            let said = self.attached.seated().say(&topic, Kind::Line, line, None).await;
            self.attached.told(said);
        }
        Then::Show(None)
    }

    async fn obey(&mut self, command: ConversCommands) -> Then {
        let shown = match command {
            ConversCommands::Name(None) => "*** /name <yours>.\n".to_owned(),
            ConversCommands::Name(Some(name)) => self.rename(&name).await,
            ConversCommands::Help => help(),
            ConversCommands::Bye => {
                let topic = self.topic();
                self.attached.leave(&topic).await;
                return Then::Leave(Some(Leave::Back));
            }
            ConversCommands::Who => {
                let topic = self.topic();
                let members = self.attached.conferences().members(&topic).await;
                let members = self.attached.told(members);
                self.who(&members)
            }
            ConversCommands::Version => {
                format!("*** {} running convers {REVISION}.\n", self.conference.host)
            }
            ConversCommands::Channel(which) => self.move_to(which.as_deref()).await,
            ConversCommands::Personal(text) => {
                self.attributes.personal = text;
                let (topic, attributes) = (self.topic(), self.attributes.clone());
                let updated = self.attached.seated().update(&topic, &attributes).await;
                self.attached.told(updated);
                "*** Noted.\n".to_owned()
            }
            ConversCommands::Message { who, text } => {
                let topic = self.topic();
                let to = who.to_string();
                let said = self.attached.seated().say(&topic, Kind::Line, &text, Some(&to)).await;
                self.attached.told(said);
                format!("*** To {who}: {text}\n")
            }
            ConversCommands::Invite { who, channel } => {
                let channel = channel.unwrap_or(self.channel);
                let invited =
                    self.attached.seated().invite(&who.to_string(), &Topic::Convers(channel)).await;
                self.attached.told(invited);
                format!("*** Invited {who} to channel {channel}.\n")
            }
        };
        Then::Show(Some(shown))
    }

    fn host_of(&self, member: &Member) -> String {
        match &member.node {
            Node::Here | Node::Seat(_) => self.conference.host.to_string(),
            Node::Remote(node) => node.clone(),
        }
    }

    fn who(&self, members: &[Member]) -> String {
        let mut lines = String::from("Channel  Name        Host        \n");
        for member in members {
            let _ = writeln!(
                lines,
                "{:<8} {:<11} {:<11} {}",
                self.channel,
                Self::named(member),
                self.host_of(member),
                member.attributes.personal
            );
        }
        lines
    }

    fn renamed(&mut self, member: &Member) -> Option<String> {
        let name = Self::named(member);
        let was = self.names.insert(key(member), name.clone())?;
        (was != name).then(|| format!("*** {} is now {name}.\n", member.callsign))
    }

    fn said(&self, from: &Member, text: &str, to: Option<&str>) -> Option<String> {
        match to {
            Some(to) if self.attached.mine(from) || !self.answers_to_me(to) => None,
            Some(_) => Some(format!("*{}* {text}\n", Self::named(from))),
            None => Some(format!("<{}> {text}\n", Self::named(from))),
        }
    }
}

impl Relay for ConversMode {
    fn attached(&mut self) -> &mut Attached {
        &mut self.attached
    }

    async fn rejoin(&mut self) -> Result<Option<String>, chatd_client::Error> {
        let (topic, attributes) = (self.topic(), self.attributes.clone());
        let members = self.attached.enter(&topic, &attributes).await?;
        self.names = names(&members);
        Ok(Some(self.who(&members)))
    }

    async fn typed(&mut self, line: &str) -> Then {
        let line = line.trim_end_matches(['\r', '\n']);
        let Some(typed) = line.strip_prefix('/') else {
            return self.speak(line).await;
        };
        let command = match command(typed) {
            Ok(command) => command,
            Err(shown) => return Then::Show(Some(octets::lossy(&shown.line()))),
        };
        let named = !self.attributes.name.is_empty();
        if !named
            && !matches!(
                command,
                ConversCommands::Name(_) | ConversCommands::Help | ConversCommands::Bye
            )
        {
            return Then::Show(Some("*** Tell me who you are first: /name <yours>.\n".to_owned()));
        }
        self.obey(command).await
    }

    fn heard(&mut self, down: &Down) -> Option<String> {
        let event = &down.event;
        if let Event::Invited { from, to, topic } = event {
            let Topic::Convers(channel) = topic else { return None };
            return self
                .answers_to_me(to)
                .then(|| format!("*** {} invites you to channel {channel}.\n", Self::named(from)));
        }
        if !event.is_private() && *event.topic() != self.topic() {
            return None;
        }
        let channel = self.channel;
        match event {
            Event::Arrived { member, .. } if !self.attached.mine(member) => {
                let name = Self::named(member);
                let shown = format!("*** {name} has joined channel {channel}.\n");
                self.names.insert(key(member), name);
                Some(shown)
            }
            Event::Departed { member, .. } if !self.attached.mine(member) => {
                self.names.remove(&key(member));
                Some(format!("*** {} has left channel {channel}.\n", Self::named(member)))
            }
            Event::Changed { member, .. } if !self.attached.mine(member) => self.renamed(member),
            Event::Said { from, text, to, .. } => self.said(from, text, to.as_deref()),
            Event::TopicSet { by, text, .. } => Some(format!(
                "*** {} set the topic of channel {channel}: {text}\n",
                Self::named(by)
            )),
            Event::Arrived { .. }
            | Event::Departed { .. }
            | Event::Changed { .. }
            | Event::Invited { .. } => None,
        }
    }
}

#[async_trait]
impl Mode for ConversMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        if let Err(left) = relay::renew(self, tty, state).await {
            return left;
        }
        if let Some(greeting) = self.greeting.take()
            && state.say(tty, greeting).await.is_err()
        {
            return None;
        }
        relay::relay(self, tty, state).await
    }
}

#[cfg(test)]
mod tests;
