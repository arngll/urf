// SPDX-License-Identifier: ISC

//! The CONVERS conference as a session mode.
//!
//! Design: [convers](/docs/ubbnode/design/convers.md),
//! [session-modes](/docs/ubbnode/design/session-modes.md)

use std::collections::BTreeMap;
use std::fmt::Write as _;

use urf::convers::protocol::{Channel, User};
use urf::station::bus::{Attributes, Event, Kind, Listener, Member, Node, Speaker, Topic, Up};
use urf::tty::Tty;
use urf::types::station;

use super::{Leave, Mode};
use crate::session::State;
use async_trait::async_trait;

const REVISION: &str = "1.0";

const HELP: &str = "\
Commands, which answer to any unique prefix:
  /channel [n]   which channel you are on, or move to one
  /who           who is in the conference
  /msg <who> ... say something to one person
  /invite <who>  ask them to your channel
  /name <yours>  who you are
  /personal ...  what /who shows beside your name
  /version       what this host runs
  /bye           leave
Anything else goes to your channel.
";

pub(crate) const BEHIND: &str =
    "*** You were disconnected from the conference for falling behind.\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    Node,
    Address,
}

pub(crate) struct Conference {
    pub(crate) host: String,
    pub(crate) names: BTreeMap<String, Channel>,
}

impl Conference {
    pub(crate) fn of(config: &urf::config::Config) -> Option<Self> {
        let convers = config.services.as_ref()?.convers.as_ref()?;
        let host = convers
            .host
            .clone()
            .unwrap_or_else(|| config.station.id.operator().to_string().to_ascii_lowercase());
        let names = convers
            .channels
            .iter()
            .map(|(name, &n)| (name.to_ascii_lowercase(), Channel(n)))
            .collect();
        Some(Self { host, names })
    }
}

enum Then {
    Show(Option<String>),
    Leave(Option<Leave>),
}

enum Gone {
    Behind,
    Ended,
}

pub(crate) struct ConversMode {
    speaker: Speaker,
    listener: Listener,
    caller: station::Id,
    conference: Conference,
    channel: Channel,
    attributes: Attributes,
    asked_who: bool,
    greeting: Option<String>,
}

impl ConversMode {
    pub(crate) async fn join(
        mut bus: urf::station::bus::Bus,
        caller: station::Id,
        conference: Conference,
        entry: Entry,
    ) -> Result<Self, urf::station::Error> {
        let (speaker, listener) = bus.attach().await?;
        let channel = Channel::default();
        let (name, greeting) = match entry {
            Entry::Node => (
                caller.to_string(),
                format!("CONVERS.  /? for help.\n*** You are {caller} on channel {channel}.\n"),
            ),
            Entry::Address => (
                String::new(),
                "CONVERS.  Type /name <yours> before you speak, /? for help.\n".to_owned(),
            ),
        };
        let attributes = Attributes { name, ..Attributes::default() };
        let join = Up::Join { topic: Topic::Convers(channel), attributes: attributes.clone() };
        speaker.send(&join).await?;
        Ok(Self {
            speaker,
            listener,
            caller,
            conference,
            channel,
            attributes,
            asked_who: false,
            greeting: Some(greeting),
        })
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

    fn mine(&self, member: &Member) -> bool {
        member.node == Node::Here && member.callsign.eq_ignore_ascii_case(&self.caller.to_string())
    }

    fn answers_to_me(&self, who: &str) -> bool {
        who.eq_ignore_ascii_case(&self.caller.to_string())
            || (!self.attributes.name.is_empty() && who.eq_ignore_ascii_case(&self.attributes.name))
    }

    async fn say(&self, up: Up) {
        if let Err(e) = self.speaker.send(&up).await {
            log::info!("CONVERS {}: {e}", self.caller);
        }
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
        self.say(Up::Leave { topic: self.topic() }).await;
        self.channel = to;
        self.say(Up::Join { topic: self.topic(), attributes: self.attributes.clone() }).await;
        format!("*** Now on channel {to}.\n")
    }

    async fn typed(&mut self, line: &str) -> Then {
        let command = urf::convers::protocol::user(line);
        let named = !self.attributes.name.is_empty();
        if !named && !matches!(command, User::Name(_) | User::Help | User::Bye) {
            return Then::Show(Some("*** Tell me who you are first: /name <yours>.\n".to_owned()));
        }
        let shown = match command {
            User::Said(text) if text.is_empty() => return Then::Show(None),
            User::Said(text) => {
                self.say(Up::Say { topic: self.topic(), kind: Kind::Line, text, to: None }).await;
                return Then::Show(None);
            }
            User::Name(name) if name.trim().is_empty() => "*** /name <yours>.\n".to_owned(),
            User::Name(name) => {
                let name = name.trim().to_owned();
                self.attributes.name.clone_from(&name);
                self.say(Up::Rename { name: name.clone() }).await;
                format!("*** You are {name} on channel {}.\n", self.channel)
            }
            User::Help => HELP.to_owned(),
            User::Bye => return Then::Leave(Some(Leave::Back)),
            User::Who => {
                self.asked_who = true;
                self.say(Up::Members { topic: self.topic() }).await;
                return Then::Show(None);
            }
            User::Version => {
                format!("*** {} running convers {REVISION}.\n", self.conference.host)
            }
            User::Channel(which) => self.move_to(which.as_deref()).await,
            User::Personal(text) => {
                self.attributes.personal = text;
                let attributes = self.attributes.clone();
                self.say(Up::Update { topic: self.topic(), attributes }).await;
                "*** Noted.\n".to_owned()
            }
            User::Message { who, text } => {
                let say = Up::Say {
                    topic: self.topic(),
                    kind: Kind::Line,
                    text: text.clone(),
                    to: Some(who.clone()),
                };
                self.say(say).await;
                format!("*** To {who}: {text}\n")
            }
            User::Invite { who, channel } => {
                let channel = channel.unwrap_or(self.channel);
                let invite = Up::Invite { to: who.clone(), topic: Topic::Convers(channel) };
                self.say(invite).await;
                format!("*** Invited {who} to channel {channel}.\n")
            }
            User::Unknown(word) => format!("*** {word} is no command here.  /? for help.\n"),
        };
        Then::Show(Some(shown))
    }

    fn host_of(&self, member: &Member) -> String {
        match &member.node {
            Node::Here => self.conference.host.clone(),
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

    fn said(&self, from: &Member, text: &str, to: Option<&str>) -> Option<String> {
        match to {
            Some(_) if self.mine(from) => None,
            Some(_) => Some(format!("*{}* {text}\n", Self::named(from))),
            None => Some(format!("<{}> {text}\n", Self::named(from))),
        }
    }

    fn heard(&mut self, event: &Event) -> Option<String> {
        if let Event::Invited { from, to, topic } = event {
            let Topic::Convers(channel) = topic else { return None };
            return self
                .answers_to_me(to)
                .then(|| format!("*** {} invites you to channel {channel}.\n", Self::named(from)));
        }
        if event.topic() != &self.topic() {
            return None;
        }
        let channel = self.channel;
        match event {
            Event::Joined { members, .. } => {
                std::mem::take(&mut self.asked_who).then(|| self.who(members))
            }
            Event::Arrived { member, .. } if !self.mine(member) => {
                Some(format!("*** {} has joined channel {channel}.\n", Self::named(member)))
            }
            Event::Departed { member, .. } if !self.mine(member) => {
                Some(format!("*** {} has left channel {channel}.\n", Self::named(member)))
            }
            Event::Changed { member, .. } if !self.mine(member) => {
                Some(format!("*** {} is now {}.\n", member.callsign, Self::named(member)))
            }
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

    async fn heard_from_bus(&mut self) -> Result<Option<String>, Gone> {
        match self.listener.next().await {
            Ok(Some(down)) => Ok(self.heard(&down.event)),
            Ok(None) => Err(Gone::Ended),
            Err(e) if e.fell_behind() => Err(Gone::Behind),
            Err(_) => Err(Gone::Ended),
        }
    }

    async fn relay(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        if let Some(greeting) = self.greeting.take()
            && tty.send(&greeting).await.is_err()
        {
            return None;
        }
        loop {
            let idle_deadline = state.idle_deadline();
            let shown = tokio::select! {
                line = tty.read_line() => {
                    let Ok(line) = line else { return None };
                    state.touch();
                    let line = String::from_utf8_lossy(&line).into_owned();
                    match self.typed(&line).await {
                        Then::Show(shown) => shown,
                        Then::Leave(leave) => return leave,
                    }
                }
                heard = self.heard_from_bus() => match heard {
                    Ok(shown) => shown,
                    Err(Gone::Behind) => {
                        let _ = tty.send(BEHIND).await;
                        return Some(Leave::Back);
                    }
                    Err(Gone::Ended) => return Some(Leave::Back),
                },
                () = tokio::time::sleep_until(idle_deadline) => {
                    tty.timed_out().await;
                    state.touch();
                    return Some(Leave::Back);
                }
            };
            if let Some(text) = shown
                && tty.send(&text).await.is_err()
            {
                return None;
            }
        }
    }
}

#[async_trait]
impl Mode for ConversMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        self.relay(tty, state).await
    }

    fn suspend(&mut self, _tty: &mut Tty) {}
}

#[cfg(test)]
mod tests;
