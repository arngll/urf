// SPDX-License-Identifier: ISC

//! The conference: who is on which channel, here and elsewhere.
//!
//! Design: [convers](/docs/ubbnode/design/convers.md)
//!
//! Sans-IO.  Everything that happens is a method returning what to
//! say and to whom; delivering them is the caller's business.

use std::collections::BTreeMap;

use urf::convers::protocol::{Change, Channel, Host, Name};
use urf::station::conference::{Attributes, Event, Kind, Member as Seen, Node as Where, Topic};
use urf::types::time::Clock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Id(pub(crate) u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Member {
    pub name: Name,
    pub host: Name,
    pub channel: Channel,
    pub personal: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Say {
    Bus(Name, Event),
    Hosts(Host),
    ToHost(Id, Host),
    Close(Id),
}

/// What this station knows a linked host by.
///
/// The name is what the wire calls that host, which its members are
/// recorded under; it is empty until the host greets us.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Greeting {
    name: Name,
    opened: bool,
    /// Whether our own greeting has gone to them.  A link we opened
    /// is greeted as it comes up; one that called us is greeted in
    /// answer, once, so that each end learns the other's name.
    greeted: bool,
    /// Whether this is the spare of two links to the same host, which
    /// nothing is said on so that nothing is said twice.
    mute: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Remote {
    member: Member,
    via: Id,
}

/// What the greeting says this host runs.
const REVISION: &str = "1.0";

fn seen(member: &Member) -> Seen {
    Seen {
        callsign: member.name.to_string(),
        node: Where::Remote(member.host.to_string()),
        attributes: Attributes {
            name: member.name.to_string(),
            qth: String::new(),
            personal: member.personal.clone(),
        },
    }
}

/// The conference this host holds.
pub(crate) struct Conference {
    /// This host's name, as it goes on the wire.
    host: Name,
    /// Callers here, by their callsign.
    local: BTreeMap<String, Member>,
    /// Members at other hosts, keyed by name.
    remote: BTreeMap<Name, Remote>,
    /// The hosts we are linked to, by the circuit each stands on.
    linked: BTreeMap<Id, Greeting>,
    clock: Clock,
}

impl Conference {
    pub(crate) fn new(host: &str, clock: Clock) -> Self {
        Self {
            host: Name::new(host),
            local: BTreeMap::new(),
            remote: BTreeMap::new(),
            linked: BTreeMap::new(),
            clock,
        }
    }

    /// The time as the wire counts it: seconds since the Unix epoch.
    fn at(&self) -> u64 {
        u64::try_from(self.clock.now().as_second()).unwrap_or(0)
    }

    fn user(&self, member: &Member, change: Change) -> Say {
        Say::Hosts(Host::User {
            user: member.name.clone(),
            host: self.host.clone(),
            timestamp: self.at(),
            change,
        })
    }

    pub(crate) fn joined(
        &mut self,
        callsign: &str,
        attributes: &Attributes,
        to: Channel,
    ) -> Vec<Say> {
        let name = match attributes.name.trim() {
            "" => Name::new(&callsign.to_ascii_lowercase()),
            given => Name::new(given),
        };
        let member = Member {
            name,
            host: self.host.clone(),
            channel: to,
            personal: attributes.personal.clone(),
        };
        let said = vec![self.user(&member, Change::Joined(to))];
        self.local.insert(callsign.to_ascii_uppercase(), member);
        said
    }

    pub(crate) fn left(&mut self, callsign: &str, from: Channel) -> Vec<Say> {
        let key = callsign.to_ascii_uppercase();
        if self.local.get(&key).is_none_or(|member| member.channel != from) {
            return Vec::new();
        }
        let Some(gone) = self.local.remove(&key) else { return Vec::new() };
        vec![self.user(&gone, Change::Left(from))]
    }

    pub(crate) fn moved(&mut self, callsign: &str, to: Channel) -> Vec<Say> {
        let Some(member) = self.local.get_mut(&callsign.to_ascii_uppercase()) else {
            return Vec::new();
        };
        let from = std::mem::replace(&mut member.channel, to);
        let member = member.clone();
        vec![self.user(&member, Change::Moved { from, to })]
    }

    pub(crate) fn changed(&mut self, callsign: &str, attributes: &Attributes) -> Vec<Say> {
        let Some(member) = self.local.get_mut(&callsign.to_ascii_uppercase()) else {
            return Vec::new();
        };
        member.personal.clone_from(&attributes.personal);
        let name = Name::new(attributes.name.trim());
        if name.is_empty() || name == member.name {
            return Vec::new();
        }
        let was = std::mem::replace(&mut member.name, name);
        let (now, channel) = (member.clone(), member.channel);
        let mut gone = now.clone();
        gone.name = was;
        vec![self.user(&gone, Change::Left(channel)), self.user(&now, Change::Joined(channel))]
    }

    pub(crate) fn said(
        &self,
        callsign: &str,
        kind: Kind,
        text: &str,
        to: Option<&str>,
    ) -> Vec<Say> {
        let Some(member) = self.local.get(&callsign.to_ascii_uppercase()) else {
            return Vec::new();
        };
        if kind == Kind::Notice {
            return Vec::new();
        }
        match to {
            None => vec![Say::Hosts(Host::Channel {
                user: member.name.clone(),
                channel: member.channel,
                text: text.to_owned(),
            })],
            Some(to) if self.remote.contains_key(&Name::new(to)) => {
                vec![Say::Hosts(Host::Personal {
                    from: member.name.clone(),
                    to: Name::new(to),
                    text: text.to_owned(),
                })]
            }
            Some(_) => Vec::new(),
        }
    }

    pub(crate) fn invited(&self, callsign: &str, to: &str, channel: Channel) -> Vec<Say> {
        let Some(member) = self.local.get(&callsign.to_ascii_uppercase()) else {
            return Vec::new();
        };
        let to = Name::new(to);
        if !self.remote.contains_key(&to) {
            return Vec::new();
        }
        vec![Say::Hosts(Host::Invite { from: member.name.clone(), to, channel })]
    }

    /// Which circuits are hosts, which is everyone the conference
    /// tells what happens here.
    pub(crate) fn hosts(&self) -> Vec<Id> {
        self.linked.iter().filter(|(_, known)| !known.mute).map(|(id, _)| *id).collect()
    }

    /// A link this station opened came up.
    ///
    /// The greeting is what says we are a host and not a person, so
    /// it goes first; the far end learns our name from it, and we
    /// learn theirs from the one they send back.
    pub(crate) fn linked(&mut self, link: Id) -> Vec<Say> {
        self.linked.insert(
            link,
            Greeting { name: Name::default(), opened: true, greeted: true, mute: false },
        );
        vec![Say::ToHost(link, self.greeting())]
    }

    pub(crate) fn answered(&mut self, link: Id) {
        self.linked.entry(link).or_default();
    }

    pub(crate) fn heard(&mut self, link: Id, line: &[u8]) -> Vec<Say> {
        let Some(message) = urf::convers::protocol::host(line) else { return Vec::new() };
        self.answered(link);
        self.told(link, message)
    }

    /// The spare of two links to the same host, if this greeting
    /// makes one: the link opened by the higher-named host.
    ///
    /// We opened one end or they did, and each host names the same
    /// spare, so both fall silent on the same circuit and one link
    /// between the two of them speaks.
    fn duplicate(&self, link: Id, name: &Name) -> Option<Id> {
        let opened = self.linked.get(&link).is_some_and(|known| known.opened);
        let (other, older) =
            self.linked.iter().find(|(id, known)| **id != link && known.name == *name)?;
        let opened_this = if opened { &self.host } else { name };
        let opened_other = if older.opened { &self.host } else { name };
        Some(if opened_this > opened_other { link } else { *other })
    }

    fn heard_elsewhere(&self, link: Id, host: &Name) -> Option<Name> {
        if *host == self.host {
            return Some(self.host.clone());
        }
        let arriving = self.linked.get(&link).map(|known| &known.name).filter(|n| !n.is_empty())?;
        self.remote
            .values()
            .filter(|heard| heard.member.host == *host && heard.via != link)
            .filter_map(|heard| self.linked.get(&heard.via).map(|known| &known.name))
            .find(|via| !via.is_empty() && *via != arriving)
            .cloned()
    }

    fn looped(&self, link: Id, looped: Name, via: Name) -> Vec<Say> {
        vec![
            Say::ToHost(link, Host::Loop { host: self.host.clone(), looped, via }),
            Say::Close(link),
        ]
    }

    fn greeting(&self) -> Host {
        Host::Hello { name: self.host.clone(), revision: REVISION.to_owned() }
    }

    fn members_for(&self, link: Id) -> impl Iterator<Item = Host> + '_ {
        let at = self.at();
        self.local
            .values()
            .chain(self.remote.values().filter(move |r| r.via != link).map(|r| &r.member))
            .map(move |m| Host::User {
                user: m.name.clone(),
                host: m.host.clone(),
                timestamp: at,
                change: Change::Joined(m.channel),
            })
    }

    fn sender(&self, link: Id, name: &Name) -> Member {
        match self.remote.get(name) {
            Some(known) => known.member.clone(),
            None => Member {
                name: name.clone(),
                host: self.linked.get(&link).map(|known| known.name.clone()).unwrap_or_default(),
                channel: Channel(0),
                personal: String::new(),
            },
        }
    }

    fn arrived_member(member: &Member) -> Say {
        let event = Event::Arrived { topic: Topic::Convers(member.channel), member: seen(member) };
        Say::Bus(member.host.clone(), event)
    }

    fn departed_member(member: &Member, from: Channel) -> Say {
        let event = Event::Departed { topic: Topic::Convers(from), member: seen(member) };
        Say::Bus(member.host.clone(), event)
    }

    /// What another host told us.
    pub(crate) fn told(&mut self, link: Id, message: Host) -> Vec<Say> {
        match message {
            Host::Hello { name, .. } if name == self.host => {
                // Our own name coming back is a cycle.
                self.looped(link, self.host.clone(), self.host.clone())
            }
            Host::Hello { name, .. } => {
                // Two stations that each link to the other end up with
                // two circuits between them, and everything said would
                // cross both.  One of them goes: the link the
                // lower-named host opened is the one that stays, which
                // both ends work out alike without asking.
                let spare = self.duplicate(link, &name);
                let known = self.linked.entry(link).or_default();
                known.name = name.clone();
                let greet = !known.greeted;
                known.greeted = true;
                if let Some(spare) = spare {
                    self.linked.entry(spare).or_default().mute = true;
                }
                let mut said = Vec::new();
                if greet {
                    // They called us, so they do not know our name yet.
                    said.push(Say::ToHost(link, self.greeting()));
                }
                if spare != Some(link) {
                    said.extend(self.members_for(link).map(|user| Say::ToHost(link, user)));
                }
                said
            }
            Host::Loop { .. } => vec![Say::Close(link)],
            Host::Pong => Vec::new(),
            Host::Ping => vec![Say::Hosts(Host::Pong)],
            Host::User { user: ref name, change: Change::Left(_), .. } => {
                match self.remote.remove(name) {
                    Some(Remote { member: gone, .. }) => {
                        vec![Self::departed_member(&gone, gone.channel), Say::Hosts(message)]
                    }
                    None => Vec::new(),
                }
            }
            Host::User {
                user: ref name,
                ref host,
                change: ref change @ (Change::Joined(to) | Change::Moved { to, .. }),
                ..
            } => {
                if let Change::Joined(_) = change
                    && let Some(via) = self.heard_elsewhere(link, host)
                {
                    return self.looped(link, host.clone(), via);
                }
                let member = Member {
                    name: name.clone(),
                    host: host.clone(),
                    channel: to,
                    personal: String::new(),
                };
                let known =
                    self.remote.insert(name.clone(), Remote { member: member.clone(), via: link });
                let mut said = Vec::new();
                match known {
                    Some(was) if was.member.channel == to => return said,
                    Some(was) => said.push(Self::departed_member(&was.member, was.member.channel)),
                    None => {}
                }
                said.push(Self::arrived_member(&member));
                said.push(Say::Hosts(message));
                said
            }
            Host::Channel { ref user, channel, ref text } => {
                let from = self.sender(link, user);
                let event = Event::Said {
                    topic: Topic::Convers(channel),
                    from: seen(&from),
                    kind: Kind::Line,
                    text: text.clone(),
                    to: None,
                };
                vec![Say::Bus(from.host.clone(), event), Say::Hosts(message)]
            }
            Host::Personal { ref from, ref to, ref text } => match self.local_named(to) {
                Some(here) => {
                    let sender = self.sender(link, from);
                    let event = Event::Said {
                        topic: Topic::Convers(here.channel),
                        from: seen(&sender),
                        kind: Kind::Line,
                        text: text.clone(),
                        to: Some(to.to_string()),
                    };
                    vec![Say::Bus(sender.host, event)]
                }
                None if self.remote.contains_key(to) => vec![Say::Hosts(message)],
                None => Vec::new(),
            },
            Host::Invite { ref from, ref to, channel } => match self.local_named(to) {
                Some(_) => {
                    let sender = self.sender(link, from);
                    let event = Event::Invited {
                        topic: Topic::Convers(channel),
                        from: seen(&sender),
                        to: to.to_string(),
                    };
                    vec![Say::Bus(sender.host, event)]
                }
                None if self.remote.contains_key(to) => vec![Say::Hosts(message)],
                None => Vec::new(),
            },
            Host::Data { ref user, ref host, ref text } => match self.remote.get_mut(user) {
                Some(known) => {
                    known.member.host = host.clone();
                    known.member.personal = text.clone();
                    let member = known.member.clone();
                    let event = Event::Changed {
                        topic: Topic::Convers(member.channel),
                        member: seen(&member),
                    };
                    vec![Say::Bus(member.host, event), Say::Hosts(message)]
                }
                None => Vec::new(),
            },
        }
    }

    /// A link went down: everyone at that host is gone with it.
    ///
    /// A member whose host we can no longer reach is not in the
    /// conference, whatever they are doing on their own node.
    pub(crate) fn unlinked(&mut self, link: Id) -> Vec<Say> {
        let Some(host) =
            self.linked.remove(&link).map(|known| known.name).filter(|n| !n.is_empty())
        else {
            // It never greeted us, so it brought nobody.
            return Vec::new();
        };
        if let Some((&spare, known)) = self.linked.iter_mut().find(|(_, known)| known.name == host)
        {
            known.mute = false;
            for heard in self.remote.values_mut().filter(|r| r.via == link) {
                heard.via = spare;
            }
            return Vec::new();
        }
        let at = self.at();
        let (gone, stay): (BTreeMap<Name, Remote>, _) =
            std::mem::take(&mut self.remote).into_iter().partition(|(_, r)| r.via == link);
        self.remote = stay;
        gone.into_values()
            .flat_map(|Remote { member: m, .. }| {
                [
                    Self::departed_member(&m, m.channel),
                    Say::Hosts(Host::User {
                        user: m.name,
                        host: m.host,
                        timestamp: at,
                        change: Change::Left(m.channel),
                    }),
                ]
            })
            .collect()
    }

    fn local_named(&self, name: &Name) -> Option<&Member> {
        self.local.values().find(|m| m.name == *name)
    }
}

#[cfg(test)]
mod tests;
