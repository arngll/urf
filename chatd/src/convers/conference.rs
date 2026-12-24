// SPDX-License-Identifier: ISC

//! The conference: who is on which channel, here and elsewhere.
//!
//! Design: [convers](/docs/chatd/design/convers.md)
//!
//! This module does no I/O.  Each event is a method call that returns
//! what to say and to whom, and the caller delivers it.

use std::collections::BTreeMap;

use super::protocol::{Change, Host};
use crate::hub::ClientId;
use chatd_client::conference::{Attributes, Event, Kind, Member as Seen, Node as Where, Topic};
use chatd_client::convers::Channel;
use urf::types::convers::Name;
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

impl Member {
    fn data(&self) -> Host {
        Host::Data { user: self.name.clone(), host: self.host.clone(), text: self.personal.clone() }
    }

    fn data_if_any(&self) -> Option<Host> {
        if self.personal.is_empty() { None } else { Some(self.data()) }
    }
}

struct Caller {
    name: Option<Name>,
    channel: Channel,
    personal: String,
}

impl Caller {
    fn new(attributes: &Attributes, channel: Channel) -> Self {
        Self { name: Name::parse(&attributes.name), channel, personal: attributes.personal.clone() }
    }

    fn with(&self, attributes: &Attributes) -> Self {
        let name = Name::parse(&attributes.name).filter(|given| self.name.as_ref() != Some(given));
        Self {
            name: name.or_else(|| self.name.clone()),
            channel: self.channel,
            personal: attributes.personal.clone(),
        }
    }

    fn member(&self, host: &Name) -> Option<Member> {
        let name = self.name.clone()?;
        let (channel, personal) = (self.channel, self.personal.clone());
        Some(Member { name, host: host.clone(), channel, personal })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Say {
    Bus(Name, Event),
    Hosts(Host),
    ToHost(Id, Host),
    Close(Id),
}

/// What this station knows about a linked host.
///
/// The name is the one the host gives itself on the wire, and its members
/// are recorded under it.  It is `None` until the host greets us.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Greeting {
    name: Option<Name>,
    opened: bool,
    /// Whether we have sent the host our greeting.  We greet a host as
    /// soon as a link we opened comes up.  We greet a host that called us
    /// once, in answer to its own greeting, so that each end learns the
    /// other's name.
    greeted: bool,
    /// Whether this is the spare of two links to the same host.  We send
    /// nothing on the spare, so that nothing is said twice.
    mute: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Remote {
    member: Member,
    via: Id,
}

/// The revision given in our greeting.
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

/// The conference as this host knows it.
pub(crate) struct Conference {
    /// This host's name, as it goes on the wire.
    host: Name,
    /// Members at this host, keyed by session.
    local: BTreeMap<ClientId, Caller>,
    /// Members at other hosts, keyed by name.
    remote: BTreeMap<Name, Remote>,
    /// The hosts we are linked to, keyed by link.
    linked: BTreeMap<Id, Greeting>,
    clock: Clock,
}

impl Conference {
    pub(crate) fn new(host: Name, clock: Clock) -> Self {
        Self {
            host,
            local: BTreeMap::new(),
            remote: BTreeMap::new(),
            linked: BTreeMap::new(),
            clock,
        }
    }

    /// The current time as the protocol gives it, in seconds since the
    /// Unix epoch.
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

    fn local_member(&self, client: ClientId) -> Option<Member> {
        self.local.get(&client)?.member(&self.host)
    }

    fn local_members(&self) -> impl Iterator<Item = Member> + '_ {
        self.local.values().filter_map(|caller| caller.member(&self.host))
    }

    fn announced(&self, member: &Member) -> Vec<Say> {
        std::iter::once(self.user(member, Change::Joined(member.channel)))
            .chain(member.data_if_any().map(Say::Hosts))
            .collect()
    }

    pub(crate) fn joined(
        &mut self,
        client: ClientId,
        attributes: &Attributes,
        to: Channel,
    ) -> Vec<Say> {
        self.local.insert(client, Caller::new(attributes, to));
        self.local_member(client).map(|member| self.announced(&member)).unwrap_or_default()
    }

    pub(crate) fn left(&mut self, client: ClientId, from: Channel) -> Vec<Say> {
        if self.local.get(&client).is_none_or(|caller| caller.channel != from) {
            return Vec::new();
        }
        let gone = self.local.remove(&client).and_then(|caller| caller.member(&self.host));
        gone.map(|member| self.user(&member, Change::Left(from))).into_iter().collect()
    }

    pub(crate) fn moved(&mut self, client: ClientId, to: Channel) -> Vec<Say> {
        let Some(caller) = self.local.get_mut(&client) else { return Vec::new() };
        let from = std::mem::replace(&mut caller.channel, to);
        let member = self.local_member(client);
        member.map(|member| self.user(&member, Change::Moved { from, to })).into_iter().collect()
    }

    pub(crate) fn changed(&mut self, client: ClientId, attributes: &Attributes) -> Vec<Say> {
        let was = self.local_member(client);
        let Some(caller) = self.local.get_mut(&client) else { return Vec::new() };
        *caller = caller.with(attributes);
        let Some(now) = self.local_member(client) else { return Vec::new() };
        match was {
            Some(was) if was.name == now.name => {
                if now.personal == was.personal {
                    Vec::new()
                } else {
                    vec![Say::Hosts(now.data())]
                }
            }
            Some(was) => {
                let mut said = vec![self.user(&was, Change::Left(was.channel))];
                said.extend(self.announced(&now));
                said
            }
            None => self.announced(&now),
        }
    }

    pub(crate) fn said(
        &self,
        client: ClientId,
        kind: Kind,
        text: &str,
        to: Option<&str>,
    ) -> Vec<Say> {
        let Some(member) = self.local_member(client) else { return Vec::new() };
        if kind == Kind::Notice {
            return Vec::new();
        }
        match to {
            None => vec![Say::Hosts(Host::Channel {
                user: member.name,
                channel: member.channel,
                text: text.to_owned(),
            })],
            Some(to) => self
                .elsewhere(to)
                .map(|to| {
                    Say::Hosts(Host::Personal { from: member.name, to, text: text.to_owned() })
                })
                .into_iter()
                .collect(),
        }
    }

    pub(crate) fn invited(&self, client: ClientId, to: &str, channel: Channel) -> Vec<Say> {
        let Some(member) = self.local_member(client) else { return Vec::new() };
        let Some(to) = self.elsewhere(to) else { return Vec::new() };
        vec![Say::Hosts(Host::Invite { from: member.name, to, channel })]
    }

    fn elsewhere(&self, who: &str) -> Option<Name> {
        Name::parse(who).filter(|name| self.remote.contains_key(name))
    }

    /// The links on which the conference reports what happens here, which
    /// are all of them except the spares.
    pub(crate) fn hosts(&self) -> Vec<Id> {
        self.linked.iter().filter(|(_, known)| !known.mute).map(|(id, _)| *id).collect()
    }

    /// Record that a link this station opened came up, and greet the
    /// host.
    ///
    /// The greeting goes first because it tells the far end that we are a
    /// host and not a person.  The far end learns our name from it, and
    /// we learn theirs from the greeting they send back.
    pub(crate) fn linked(&mut self, link: Id) -> Vec<Say> {
        self.linked.insert(link, Greeting { name: None, opened: true, greeted: true, mute: false });
        vec![Say::ToHost(link, self.greeting())]
    }

    pub(crate) fn answered(&mut self, link: Id) {
        self.linked.entry(link).or_default();
    }

    pub(crate) fn heard(&mut self, link: Id, line: &[u8]) -> Vec<Say> {
        let Some(message) = super::protocol::host(line) else { return Vec::new() };
        self.answered(link);
        self.told(link, message)
    }

    /// The spare link, if this greeting gives us two links to the same
    /// host.
    ///
    /// The spare is the link opened by the host whose name sorts higher.
    /// Both hosts choose the same spare and stop sending on it, which
    /// leaves one link in use between them.
    fn duplicate(&self, link: Id, name: &Name) -> Option<Id> {
        let opened = self.linked.get(&link).is_some_and(|known| known.opened);
        let (other, older) = self
            .linked
            .iter()
            .find(|(id, known)| **id != link && known.name.as_ref() == Some(name))?;
        let opened_this = if opened { &self.host } else { name };
        let opened_other = if older.opened { &self.host } else { name };
        Some(if opened_this > opened_other { link } else { *other })
    }

    fn heard_elsewhere(&self, link: Id, host: &Name) -> Option<Name> {
        if *host == self.host {
            return Some(self.host.clone());
        }
        let arriving = self.linked.get(&link)?.name.as_ref()?;
        self.remote
            .values()
            .filter(|heard| heard.member.host == *host && heard.via != link)
            .filter_map(|heard| self.linked.get(&heard.via)?.name.as_ref())
            .find(|via| *via != arriving)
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
        let elsewhere = self.remote.values().filter(move |r| r.via != link);
        self.local_members().chain(elsewhere.map(|r| r.member.clone())).flat_map(move |m| {
            let joined = Host::User {
                user: m.name.clone(),
                host: m.host.clone(),
                timestamp: at,
                change: Change::Joined(m.channel),
            };
            std::iter::once(joined).chain(m.data_if_any())
        })
    }

    fn sender(&self, link: Id, name: &Name) -> Option<Member> {
        if let Some(known) = self.remote.get(name) {
            return Some(known.member.clone());
        }
        let host = self.linked.get(&link)?.name.clone()?;
        Some(Member { name: name.clone(), host, channel: Channel(0), personal: String::new() })
    }

    fn line_from(
        &self,
        link: Id,
        from: &Name,
        channel: Channel,
        text: &str,
        to: Option<&Name>,
    ) -> Option<Say> {
        let sender = self.sender(link, from)?;
        let event = Event::Said {
            topic: Topic::Convers(channel),
            from: seen(&sender),
            kind: Kind::Line,
            text: text.to_owned(),
            to: to.map(Name::to_string),
        };
        Some(Say::Bus(sender.host, event))
    }

    fn invitation_from(&self, link: Id, from: &Name, to: &Name, channel: Channel) -> Option<Say> {
        let sender = self.sender(link, from)?;
        let event = Event::Invited {
            topic: Topic::Convers(channel),
            from: seen(&sender),
            to: to.to_string(),
        };
        Some(Say::Bus(sender.host, event))
    }

    fn personal_of(&self, name: &Name, host: &Name) -> String {
        self.remote
            .get(name)
            .filter(|known| known.member.host == *host)
            .map(|known| known.member.personal.clone())
            .unwrap_or_default()
    }

    fn arrived_member(member: &Member) -> Say {
        let event = Event::Arrived { topic: Topic::Convers(member.channel), member: seen(member) };
        Say::Bus(member.host.clone(), event)
    }

    fn departed_member(member: &Member, from: Channel) -> Say {
        let event = Event::Departed { topic: Topic::Convers(from), member: seen(member) };
        Say::Bus(member.host.clone(), event)
    }

    /// Process a message from another host.
    pub(crate) fn told(&mut self, link: Id, message: Host) -> Vec<Say> {
        match message {
            Host::Hello { name, .. } if name == self.host => {
                // Our own name has come back to us, so the links form a
                // cycle.
                self.looped(link, self.host.clone(), self.host.clone())
            }
            Host::Hello { name, .. } => {
                // Two stations that each link to the other end up with two
                // circuits between them, and everything said would cross
                // both.  We keep the link that the lower-named host opened,
                // because both ends can work that out without asking each
                // other.
                let spare = self.duplicate(link, &name);
                let known = self.linked.entry(link).or_default();
                known.name = Some(name.clone());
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
                    said.extend(self.members_for(link).map(|host| Say::ToHost(link, host)));
                }
                said
            }
            Host::Loop { .. } => vec![Say::Close(link)],
            Host::Pong => Vec::new(),
            Host::Ping => vec![Say::ToHost(link, Host::Pong)],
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
                    personal: self.personal_of(name, host),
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
            Host::Channel { ref user, channel, ref text } => self
                .line_from(link, user, channel, text, None)
                .map(|line| vec![line, Say::Hosts(message)])
                .unwrap_or_default(),
            Host::Personal { ref from, ref to, ref text } => match self.local_named(to) {
                Some(here) => {
                    self.line_from(link, from, here.channel, text, Some(to)).into_iter().collect()
                }
                None if self.remote.contains_key(to) => vec![Say::Hosts(message)],
                None => Vec::new(),
            },
            Host::Invite { ref from, ref to, channel } => match self.local_named(to) {
                Some(_) => self.invitation_from(link, from, to, channel).into_iter().collect(),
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

    /// Record that a link went down, and remove everyone at that host
    /// unless a spare link to it can take over.
    ///
    /// A member whose host we can no longer reach is not in the
    /// conference, whatever they are doing on their own node.
    pub(crate) fn unlinked(&mut self, link: Id) -> Vec<Say> {
        let Some(host) = self.linked.remove(&link).and_then(|known| known.name) else {
            // It never greeted us, so it brought nobody.
            return Vec::new();
        };
        if let Some((&spare, known)) =
            self.linked.iter_mut().find(|(_, known)| known.name.as_ref() == Some(&host))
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

    fn local_named(&self, name: &Name) -> Option<Member> {
        self.local_members().find(|member| member.name == *name)
    }
}

#[cfg(test)]
mod tests;
