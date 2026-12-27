// SPDX-License-Identifier: ISC

//! The CONVERS conference as a session mode.
//!
//! Design: [convers](/docs/chatd/design/convers.md),
//! [session-modes](/docs/ubbnode/design/session-modes.md)

use std::collections::BTreeMap;
use std::fmt::Write as _;

use bstr::{BStr, BString, ByteSlice, ByteVec};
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
    Channel(Option<BString>),
    Invite { who: Name, channel: Option<Channel> },
    Message { who: Name, text: BString },
    Name(Option<Name>),
    Personal(BString),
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
        let text = |name| bound.text_opt(name).map(Option::unwrap_or_default);
        Ok(match operation {
            "bye" => Self::Bye,
            "channel" => Self::Channel(bound.word_opt("which")?),
            "help" => Self::Help,
            "invite" => Self::Invite {
                who: addressee(operation, bound)?,
                channel: bound.int_opt_as("channel")?.map(Channel),
            },
            "msg" => Self::Message { who: addressee(operation, bound)?, text: bound.text("text")? },
            "name" => Self::Name(Name::parse(text("name")?)),
            "personal" => Self::Personal(text("text")?),
            "version" => Self::Version,
            "who" => Self::Who,
            other => return Err(Diagnostic::unknown(other)),
        })
    }
}

fn addressee(verb: &str, bound: &Invocation<'_>) -> Result<Name, Diagnostic> {
    let got = bound.word("who")?;
    Name::parse(&got).ok_or_else(|| Diagnostic::BadValue {
        verb: verb.to_owned(),
        place: "who".to_owned(),
        expected: "a name".to_owned(),
        got,
    })
}

pub(super) fn command(typed: &[u8]) -> Result<ConversCommands, Diagnostic> {
    if typed.trim_ascii().is_empty() {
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
    name: &'a BStr,
) -> impl Iterator<Item = &'a Member> {
    topics
        .iter()
        .flat_map(|(_, members)| members)
        .filter(move |member| member.node.is_here() && member.answers_to(name))
}

fn taken(name: &BStr) -> BString {
    octets::between("*** ", name, " is taken here.  Choose another.\n")
}

async fn sign_on(
    conferences: &Conferences,
    callsign: &str,
    channel: Channel,
) -> Result<(BString, BString), chatd_client::Error> {
    let topics = conferences.topics(Which::Convers).await?;
    let (name, shown) = if answering(&topics, callsign.into()).next().is_some() {
        (BString::default(), taken(callsign.into()))
    } else {
        (callsign.into(), format!("*** You are {callsign} on channel {channel}.\n").into())
    };
    Ok((name, octets::between("CONVERS.  /? for help.\n", shown, "")))
}

type Names = BTreeMap<(BString, Node), BString>;

fn key(member: &Member) -> (BString, Node) {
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
    greeting: Option<BString>,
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
                BString::default(),
                "CONVERS.  Type /name <yours> before you speak, /? for help.\n".into(),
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

    fn named(member: &Member) -> BString {
        if member.attributes.name.is_empty() {
            member.callsign.to_ascii_lowercase().into()
        } else {
            member.attributes.name.clone()
        }
    }

    fn answers_to_me(&self, who: &BStr) -> bool {
        self.attached.answers_to(who, &self.attributes)
    }

    async fn move_to(&mut self, which: Option<&BStr>) -> BString {
        let Some(which) = which else {
            return format!("*** You are on channel {}.\n", self.channel).into();
        };
        let name = which.to_ascii_lowercase();
        let named = name.to_str().ok().and_then(|name| self.conference.names.get(name)).copied();
        let Some(to) = named.or_else(|| octets::parse(which)) else {
            return octets::between("*** ", which, " is no channel here.\n");
        };
        if to == self.channel {
            return format!("*** Already on channel {to}.\n").into();
        }
        self.channel = to;
        let (topic, attributes) = (self.topic(), self.attributes.clone());
        let entered = self.attached.enter(&topic, &attributes).await;
        self.names = names(&self.attached.told(entered));
        format!("*** Now on channel {to}.\n").into()
    }

    async fn rename(&mut self, name: &Name) -> BString {
        let name = name.as_bstr();
        let topics = self.attached.conferences().topics(Which::Convers).await;
        let topics = self.attached.told(topics);
        if answering(&topics, name).any(|member| !self.attached.mine(member)) {
            return taken(name);
        }
        self.attributes.name = name.into();
        let renamed = self.attached.seated().rename(name).await;
        self.attached.told(renamed);
        octets::between("*** You are ", name, &format!(" on channel {}.\n", self.channel))
    }

    async fn speak(&mut self, line: &BStr) -> Then {
        if self.attributes.name.is_empty() {
            return Then::Show(Some("*** Tell me who you are first: /name <yours>.\n".into()));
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
            ConversCommands::Name(None) => "*** /name <yours>.\n".into(),
            ConversCommands::Name(Some(name)) => self.rename(&name).await,
            ConversCommands::Help => help().into(),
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
                let host = self.conference.host.as_bstr();
                octets::between("*** ", host, &format!(" running convers {REVISION}.\n"))
            }
            ConversCommands::Channel(which) => {
                self.move_to(which.as_ref().map(AsRef::as_ref)).await
            }
            ConversCommands::Personal(text) => {
                self.attributes.personal = text;
                let (topic, attributes) = (self.topic(), self.attributes.clone());
                let updated = self.attached.seated().update(&topic, &attributes).await;
                self.attached.told(updated);
                "*** Noted.\n".into()
            }
            ConversCommands::Message { who, text } => {
                let topic = self.topic();
                let to = Some(who.as_bstr());
                let said = self.attached.seated().say(&topic, Kind::Line, text.as_ref(), to).await;
                self.attached.told(said);
                relay::of_two("*** To ", who.as_bstr(), ": ", text.as_ref())
            }
            ConversCommands::Invite { who, channel } => {
                let channel = channel.unwrap_or(self.channel);
                let invited =
                    self.attached.seated().invite(who.as_bstr(), &Topic::Convers(channel)).await;
                self.attached.told(invited);
                octets::between("*** Invited ", who.as_bstr(), &format!(" to channel {channel}.\n"))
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

    fn who(&self, members: &[Member]) -> BString {
        let mut lines = BString::from("Channel  Name        Host        \n");
        for member in members {
            let name = octets::padded(Self::named(member).as_ref(), 11);
            let (channel, host) = (self.channel.to_string(), self.host_of(member));
            lines.push_str(octets::between(
                &format!("{channel:<8} "),
                name,
                &format!(" {host:<11} "),
            ));
            lines.push_str(octets::between("", &member.attributes.personal, "\n"));
        }
        lines
    }

    fn renamed(&mut self, member: &Member) -> Option<BString> {
        let name = Self::named(member);
        let was = self.names.insert(key(member), name.clone())?;
        (was != name).then(|| {
            ["*** ".as_bytes(), &member.callsign, b" is now ", &name, b".\n"].concat().into()
        })
    }

    fn said(&self, from: &Member, text: &BStr, to: Option<&BStr>) -> Option<BString> {
        match to {
            Some(to) if self.attached.mine(from) || !self.answers_to_me(to) => None,
            Some(_) => Some(relay::of_two("*", Self::named(from).as_ref(), "* ", text)),
            None => Some(relay::of_two("<", Self::named(from).as_ref(), "> ", text)),
        }
    }
}

impl Relay for ConversMode {
    fn attached(&mut self) -> &mut Attached {
        &mut self.attached
    }

    async fn rejoin(&mut self) -> Result<Option<BString>, chatd_client::Error> {
        let (topic, attributes) = (self.topic(), self.attributes.clone());
        let members = self.attached.enter(&topic, &attributes).await?;
        self.names = names(&members);
        Ok(Some(self.who(&members)))
    }

    async fn typed(&mut self, line: &BStr) -> Then {
        let line = line.trim_end_with(|c| matches!(c, '\r' | '\n'));
        let Some(typed) = line.strip_prefix(b"/") else {
            return self.speak(line.as_bstr()).await;
        };
        let command = match command(typed) {
            Ok(command) => command,
            Err(shown) => return Then::Show(Some(shown.line())),
        };
        let named = !self.attributes.name.is_empty();
        if !named
            && !matches!(
                command,
                ConversCommands::Name(_) | ConversCommands::Help | ConversCommands::Bye
            )
        {
            return Then::Show(Some("*** Tell me who you are first: /name <yours>.\n".into()));
        }
        self.obey(command).await
    }

    fn heard(&mut self, down: &Down) -> Option<BString> {
        let event = &down.event;
        if let Event::Invited { from, to, topic } = event {
            let Topic::Convers(channel) = topic else { return None };
            let invites = format!(" invites you to channel {channel}.\n");
            return self
                .answers_to_me(to.as_ref())
                .then(|| octets::between("*** ", Self::named(from), &invites));
        }
        if !event.is_private() && *event.topic() != self.topic() {
            return None;
        }
        let channel = self.channel;
        match event {
            Event::Arrived { member, .. } if !self.attached.mine(member) => {
                let name = Self::named(member);
                let joined = format!(" has joined channel {channel}.\n");
                let shown = octets::between("*** ", &name, &joined);
                self.names.insert(key(member), name);
                Some(shown)
            }
            Event::Departed { member, .. } if !self.attached.mine(member) => {
                self.names.remove(&key(member));
                let left = format!(" has left channel {channel}.\n");
                Some(octets::between("*** ", Self::named(member), &left))
            }
            Event::Changed { member, .. } if !self.attached.mine(member) => self.renamed(member),
            Event::Said { from, text, to, .. } => {
                self.said(from, text.as_ref(), to.as_ref().map(AsRef::as_ref))
            }
            Event::TopicSet { by, text, .. } => {
                let set = format!(" set the topic of channel {channel}: ");
                Some(relay::of_two("*** ", Self::named(by).as_ref(), &set, text.as_ref()))
            }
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
