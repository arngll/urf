// SPDX-License-Identifier: ISC

//! The conference: who is on which channel, here and elsewhere.
//!
//! Design: [convers](/docs/ubbnode/design/convers.md)
//!
//! Sans-IO.  Everything that happens is a method returning what to
//! say and to whom; delivering them is the caller's business.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use urf::types::time::Clock;

use super::types::{DEFAULT, Id, Member, Say};
use urf::convers::protocol::{Change, Channel, Host, Name, User};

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

/// The conference this host holds.
pub(crate) struct Conference {
    /// This host's name, as it goes on the wire.
    host: Name,
    /// Callers attached here, by the name the conference knows.
    local: BTreeMap<Id, Member>,
    /// Members at other hosts, keyed by name.
    remote: BTreeMap<Name, Remote>,
    /// The hosts we are linked to, by the circuit each stands on.
    linked: BTreeMap<Id, Greeting>,
    /// Channel numbers a name is accepted for.
    names: BTreeMap<String, Channel>,
    clock: Clock,
}

impl Conference {
    pub(crate) fn new(host: &str, names: BTreeMap<String, Channel>, clock: Clock) -> Self {
        Self {
            host: Name::new(host),
            local: BTreeMap::new(),
            remote: BTreeMap::new(),
            linked: BTreeMap::new(),
            names,
            clock,
        }
    }

    /// The time as the wire counts it: seconds since the Unix epoch.
    fn at(&self) -> u64 {
        u64::try_from(self.clock.now().as_second()).unwrap_or(0)
    }

    /// A caller arrived, with no name yet.
    pub(crate) fn arrived(&mut self, id: Id) -> Vec<Say> {
        self.seat(id);
        vec![Say::To(
            id,
            "CONVERS.  Type /name <yours> before you speak, /? for help.\n".to_owned(),
        )]
    }

    pub(crate) fn signed_on(&mut self, id: Id, name: &str) -> Vec<Say> {
        self.seat(id);
        let mut said = vec![Say::To(id, "CONVERS.  /? for help.\n".to_owned())];
        said.extend(self.name(id, name));
        said
    }

    fn seat(&mut self, id: Id) {
        self.local.insert(
            id,
            Member {
                name: Name::default(),
                host: self.host.clone(),
                channel: DEFAULT,
                personal: String::new(),
            },
        );
    }

    /// A caller went away.
    pub(crate) fn left(&mut self, id: Id) -> Vec<Say> {
        if self.linked.contains_key(&id) {
            return self.unlinked(id);
        }
        let Some(gone) = self.local.remove(&id) else {
            return Vec::new();
        };
        if gone.name.is_empty() {
            return Vec::new();
        }
        let mut said = vec![Say::Channel(
            gone.channel,
            None,
            format!("*** {} has left channel {}.\n", gone.name, gone.channel),
        )];
        // A user leaving is a channel change to nowhere, which is how
        // the wire says it.
        said.push(Say::Hosts(Host::User {
            user: gone.name,
            host: self.host.clone(),
            timestamp: self.at(),
            change: Change::Left(gone.channel),
        }));
        said
    }

    /// What came in on a circuit.
    ///
    /// A line carrying the mark is another host's, and a circuit that
    /// sends one is a host from then on, wherever it stood before: no
    /// terminal sends those two bytes, so nothing else can claim it.
    pub(crate) fn arrived_on(&mut self, id: Id, line: &[u8]) -> Vec<Say> {
        match urf::convers::protocol::host(line) {
            Some(message) => {
                self.local.remove(&id);
                // A host before it has greeted us is a host with no
                // name yet, which is still one to tell things to.
                self.linked.entry(id).or_default();
                self.told(id, message)
            }
            None if self.linked.contains_key(&id) => {
                // A host says nothing a person would; whatever this
                // was, it is not for the conference.
                Vec::new()
            }
            None => {
                let text = String::from_utf8_lossy(line).into_owned();
                self.typed(id, &text)
            }
        }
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
            .filter(|m| !m.name.is_empty())
            .chain(self.remote.values().filter(move |r| r.via != link).map(|r| &r.member))
            .map(move |m| Host::User {
                user: m.name.clone(),
                host: m.host.clone(),
                timestamp: at,
                change: Change::Joined(m.channel),
            })
    }

    /// What a caller typed.
    pub(crate) fn typed(&mut self, id: Id, line: &str) -> Vec<Say> {
        let command = urf::convers::protocol::user(line);
        let named_yet = self.local.get(&id).is_some_and(|m| !m.name.is_empty());

        // The conference asks who you are before it lets you speak.
        if !named_yet && !matches!(command, User::Name(_) | User::Help | User::Bye) {
            return vec![Say::To(id, "*** Tell me who you are first: /name <yours>.\n".to_owned())];
        }

        match command {
            User::Name(name) => self.name(id, &name),
            User::Help => vec![Say::To(id, HELP.to_owned())],
            User::Bye => vec![Say::Close(id)],
            User::Who => self.who(id),
            User::Version => {
                vec![Say::To(id, format!("*** {} running convers {REVISION}.\n", self.host))]
            }
            User::Channel(which) => self.channel(id, which.as_deref()),
            User::Personal(text) => {
                if let Some(member) = self.local.get_mut(&id) {
                    member.personal = text;
                }
                vec![Say::To(id, "*** Noted.\n".to_owned())]
            }
            User::Message { who, text } => self.personal(id, &who, &text),
            User::Invite { who, channel } => self.invite(id, &who, channel),
            User::Unknown(word) => {
                vec![Say::To(id, format!("*** {word} is no command here.  /? for help.\n"))]
            }
            User::Said(text) if text.is_empty() => Vec::new(),
            User::Said(text) => self.said(id, &text),
        }
    }

    fn name(&mut self, id: Id, name: &str) -> Vec<Say> {
        let name = Name::new(name.trim());
        if name.is_empty() {
            return vec![Say::To(id, "*** /name <yours>.\n".to_owned())];
        }
        let theirs = self.local.get(&id).is_some_and(|member| member.name == name);
        if !theirs && self.member(&name).is_some() {
            return vec![Say::To(id, format!("*** {name} is taken here.  Choose another.\n"))];
        }
        let Some(member) = self.local.get_mut(&id) else {
            return Vec::new();
        };
        let was = std::mem::replace(&mut member.name, name.clone());
        let channel = member.channel;
        if theirs {
            return vec![Say::To(id, format!("*** You are {name} on channel {channel}.\n"))];
        }

        let mut said = vec![Say::To(id, format!("*** You are {name} on channel {channel}.\n"))];
        if !was.is_empty() {
            said.push(Say::Channel(
                channel,
                Some(id),
                format!("*** {was} has left channel {channel}.\n"),
            ));
            said.push(Say::Hosts(Host::User {
                user: was,
                host: self.host.clone(),
                timestamp: self.at(),
                change: Change::Left(channel),
            }));
        }
        said.push(Say::Channel(
            channel,
            Some(id),
            format!("*** {name} has joined channel {channel}.\n"),
        ));
        said.push(Say::Hosts(Host::User {
            user: name,
            host: self.host.clone(),
            timestamp: self.at(),
            change: Change::Joined(channel),
        }));
        said
    }

    fn channel(&mut self, id: Id, which: Option<&str>) -> Vec<Say> {
        let Some(member) = self.local.get(&id) else {
            return Vec::new();
        };
        let Some(which) = which else {
            return vec![Say::To(id, format!("*** You are on channel {}.\n", member.channel))];
        };
        // A name first, then a number, as the implementation does.
        let Some(to) =
            self.names.get(&which.to_ascii_lowercase()).copied().or_else(|| which.parse().ok())
        else {
            return vec![Say::To(id, format!("*** {which} is no channel here.\n"))];
        };
        let from = member.channel;
        if to == from {
            return vec![Say::To(id, format!("*** Already on channel {to}.\n"))];
        }
        let name = member.name.clone();
        self.local.get_mut(&id).expect("just had it").channel = to;

        vec![
            Say::Channel(from, Some(id), format!("*** {name} has left channel {from}.\n")),
            Say::To(id, format!("*** Now on channel {to}.\n")),
            Say::Channel(to, Some(id), format!("*** {name} has joined channel {to}.\n")),
            Say::Hosts(Host::User {
                user: name,
                host: self.host.clone(),
                timestamp: self.at(),
                change: Change::Moved { from, to },
            }),
        ]
    }

    fn said(&self, id: Id, text: &str) -> Vec<Say> {
        let Some(member) = self.local.get(&id) else {
            return Vec::new();
        };
        let (name, channel) = (member.name.clone(), member.channel);
        vec![
            Say::Channel(channel, Some(id), format!("<{name}> {text}\n")),
            Say::Hosts(Host::Channel { user: name, channel, text: text.to_owned() }),
        ]
    }

    fn personal(&self, id: Id, who: &str, text: &str) -> Vec<Say> {
        let Some(from) = self.local.get(&id).map(|m| m.name.clone()) else {
            return Vec::new();
        };
        let to = Name::new(who);
        let mut said = vec![Say::To(id, format!("*** To {to}: {text}\n"))];
        if let Some(there) = self.local_id(&to) {
            said.push(Say::To(there, format!("*{from}* {text}\n")));
        } else if self.remote.contains_key(&to) {
            said.push(Say::Hosts(Host::Personal { from, to, text: text.to_owned() }));
        } else {
            return vec![Say::To(id, format!("*** Nobody here is {to}.\n"))];
        }
        said
    }

    fn invite(&self, id: Id, who: &str, channel: Option<Channel>) -> Vec<Say> {
        let Some(member) = self.local.get(&id) else {
            return Vec::new();
        };
        let (from, channel) = (member.name.clone(), channel.unwrap_or(member.channel));
        let to = Name::new(who);
        if let Some(there) = self.local_id(&to) {
            vec![
                Say::To(id, format!("*** Invited {to} to channel {channel}.\n")),
                Say::To(there, format!("*** {from} invites you to channel {channel}.\n")),
            ]
        } else if self.remote.contains_key(&to) {
            vec![
                Say::To(id, format!("*** Invited {to} to channel {channel}.\n")),
                Say::Hosts(Host::Invite { from, to, channel }),
            ]
        } else {
            vec![Say::To(id, format!("*** Nobody here is {to}.\n"))]
        }
    }

    fn who(&self, id: Id) -> Vec<Say> {
        let mut lines = String::from("Channel  Name        Host        \n");
        let mut all: Vec<&Member> = self.local.values().filter(|m| !m.name.is_empty()).collect();
        all.extend(self.remote.values().map(|r| &r.member));
        all.sort_by_key(|m| (m.channel, m.name.clone()));
        for member in all {
            let _ = writeln!(
                lines,
                "{:<8} {:<11} {:<11} {}",
                member.channel, member.name, member.host, member.personal
            );
        }
        vec![Say::To(id, lines)]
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
                    Some(Remote { member: gone, .. }) => vec![
                        Say::Channel(
                            gone.channel,
                            None,
                            format!("*** {name} has left channel {}.\n", gone.channel),
                        ),
                        Say::Hosts(message),
                    ],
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
                let known = self.remote.insert(name.clone(), Remote { member, via: link });
                let mut said = Vec::new();
                match known {
                    Some(was) if was.member.channel == to => return said,
                    Some(was) => said.push(Say::Channel(
                        was.member.channel,
                        None,
                        format!("*** {name} has left channel {}.\n", was.member.channel),
                    )),
                    None => {}
                }
                said.push(Say::Channel(to, None, format!("*** {name} has joined channel {to}.\n")));
                said.push(Say::Hosts(message));
                said
            }
            Host::Channel { ref user, channel, ref text } => {
                vec![Say::Channel(channel, None, format!("<{user}> {text}\n")), Say::Hosts(message)]
            }
            Host::Personal { ref from, ref to, ref text } => match self.local_id(to) {
                Some(id) => vec![Say::To(id, format!("*{from}* {text}\n"))],
                None if self.remote.contains_key(to) => vec![Say::Hosts(message)],
                None => Vec::new(),
            },
            Host::Invite { ref from, ref to, channel } => match self.local_id(to) {
                Some(id) => {
                    vec![Say::To(id, format!("*** {from} invites you to channel {channel}.\n"))]
                }
                None if self.remote.contains_key(to) => vec![Say::Hosts(message)],
                None => Vec::new(),
            },
            Host::Data { ref user, ref host, ref text } => match self.remote.get_mut(user) {
                Some(known) => {
                    known.member.host = host.clone();
                    known.member.personal = text.clone();
                    vec![Say::Hosts(message)]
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
                    Say::Channel(
                        m.channel,
                        None,
                        format!(
                            "*** {} has left channel {} ({} is unreachable).\n",
                            m.name, m.channel, m.host
                        ),
                    ),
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

    /// Who is on a channel, of the callers we hold.
    pub(crate) fn on(&self, channel: Channel) -> Vec<Id> {
        self.local
            .iter()
            .filter(|(_, m)| m.channel == channel && !m.name.is_empty())
            .map(|(id, _)| *id)
            .collect()
    }

    fn member(&self, name: &Name) -> Option<&Member> {
        self.local
            .values()
            .find(|m| m.name == *name)
            .or_else(|| self.remote.get(name).map(|r| &r.member))
    }

    fn local_id(&self, name: &Name) -> Option<Id> {
        self.local.iter().find(|(_, m)| m.name == *name).map(|(id, _)| *id)
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    /// The link the tests' other host is on.
    const LINK: Id = Id(9);

    const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_700_000_000, 0);

    fn conference() -> Conference {
        Conference::new("kz2x", BTreeMap::from([("wx".to_owned(), Channel(3))]), Clock::fixed(NOW))
    }

    /// The other host greets us, which is how we learn its name.
    fn greeted(c: &mut Conference, host: &str) {
        c.told(LINK, Host::Hello { name: Name::new(host), revision: "1.0".to_owned() });
    }

    fn named_caller(c: &mut Conference, id: Id, name: &str) {
        c.arrived(id);
        c.typed(id, &format!("/name {name}"));
    }

    #[test]
    fn a_caller_is_asked_who_they_are_before_they_may_speak() {
        let mut c = conference();
        c.arrived(Id(1));
        let said = c.typed(Id(1), "hello everyone");
        assert_eq!(
            said,
            vec![Say::To(Id(1), "*** Tell me who you are first: /name <yours>.\n".to_owned())]
        );
    }

    #[test]
    fn naming_yourself_joins_the_channel_and_tells_the_other_hosts() {
        let mut c = conference();
        c.arrived(Id(1));
        let said = c.typed(Id(1), "/name N7LEM");
        assert!(said.contains(&Say::To(Id(1), "*** You are N7LEM on channel 0.\n".to_owned())));
        assert!(said.contains(&Say::Hosts(Host::User {
            user: Name::new("N7LEM"),
            host: Name::new("kz2x"),
            timestamp: 1_700_000_000,
            change: Change::Joined(Channel(0)),
        })));
    }

    #[test]
    fn a_name_someone_already_has_is_refused() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        c.arrived(Id(2));
        let said = c.typed(Id(2), "/name N7LEM");
        assert_eq!(
            said,
            vec![Say::To(Id(2), "*** N7LEM is taken here.  Choose another.\n".to_owned())]
        );
    }

    #[test]
    fn what_a_caller_says_goes_to_their_channel_and_to_the_hosts() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        let said = c.typed(Id(1), "how copy?");
        assert_eq!(
            said,
            vec![
                Say::Channel(Channel(0), Some(Id(1)), "<N7LEM> how copy?\n".to_owned()),
                Say::Hosts(Host::Channel {
                    user: Name::new("N7LEM"),
                    channel: Channel(0),
                    text: "how copy?".to_owned()
                })
            ]
        );
    }

    #[test]
    fn a_channel_may_be_joined_by_name_or_by_number() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");

        let said = c.typed(Id(1), "/channel wx");
        assert!(said.contains(&Say::To(Id(1), "*** Now on channel 3.\n".to_owned())));
        assert_eq!(c.on(Channel(3)), vec![Id(1)]);

        c.typed(Id(1), "/channel 5");
        assert_eq!(c.on(Channel(5)), vec![Id(1)]);
        assert!(c.on(Channel(3)).is_empty());
    }

    #[test]
    fn moving_to_the_channel_you_are_on_says_so() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        assert_eq!(
            c.typed(Id(1), "/channel 0"),
            vec![Say::To(Id(1), "*** Already on channel 0.\n".to_owned())]
        );
    }

    #[test]
    fn a_personal_message_reaches_a_caller_here_without_troubling_the_hosts() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        named_caller(&mut c, Id(2), "VK2DOT");

        let said = c.typed(Id(1), "/msg VK2DOT are you there?");
        assert!(said.contains(&Say::To(Id(2), "*N7LEM* are you there?\n".to_owned())));
        assert!(
            !said.iter().any(|s| matches!(s, Say::Hosts(_))),
            "both are here, so no host needs telling"
        );
    }

    #[test]
    fn a_caller_is_found_whatever_case_the_name_is_typed_in() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "n7lem");
        named_caller(&mut c, Id(2), "VK2DOT");

        let said = c.typed(Id(1), "/msg vk2dot are you there?");
        assert_eq!(
            said,
            vec![
                Say::To(Id(1), "*** To vk2dot: are you there?\n".to_owned()),
                Say::To(Id(2), "*n7lem* are you there?\n".to_owned()),
            ],
            "found, and each name shown as it was given"
        );
    }

    #[test]
    fn a_personal_message_to_a_caller_elsewhere_goes_to_the_hosts() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        c.told(
            LINK,
            Host::User {
                user: Name::new("VK2DOT"),
                host: Name::new("vk2dot"),
                timestamp: 0,
                change: Change::Joined(Channel(0)),
            },
        );

        let said = c.typed(Id(1), "/msg VK2DOT are you there?");
        assert!(said.contains(&Say::Hosts(Host::Personal {
            from: Name::new("N7LEM"),
            to: Name::new("VK2DOT"),
            text: "are you there?".to_owned()
        })));
    }

    #[test]
    fn a_message_to_nobody_says_so() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        assert_eq!(
            c.typed(Id(1), "/msg W1AW hello"),
            vec![Say::To(Id(1), "*** Nobody here is W1AW.\n".to_owned())]
        );
    }

    #[test]
    fn what_another_host_says_reaches_the_channel_it_was_said_on() {
        let mut c = conference();
        let said = c.told(
            LINK,
            Host::Channel {
                user: Name::new("VK2DOT"),
                channel: Channel(3),
                text: "hello".to_owned(),
            },
        );
        assert_eq!(
            said,
            vec![
                Say::Channel(Channel(3), None, "<VK2DOT> hello\n".to_owned()),
                Say::Hosts(Host::Channel {
                    user: Name::new("VK2DOT"),
                    channel: Channel(3),
                    text: "hello".to_owned()
                }),
            ]
        );
    }

    #[test]
    fn a_caller_elsewhere_moving_channel_is_told_on_both() {
        let mut c = conference();
        c.told(
            LINK,
            Host::User {
                user: Name::new("VK2DOT"),
                host: Name::new("vk2dot"),
                timestamp: 0,
                change: Change::Joined(Channel(0)),
            },
        );
        let said = c.told(
            LINK,
            Host::User {
                user: Name::new("VK2DOT"),
                host: Name::new("vk2dot"),
                timestamp: 0,
                change: Change::Moved { from: Channel(0), to: Channel(3) },
            },
        );
        assert_eq!(
            said,
            vec![
                Say::Channel(Channel(0), None, "*** VK2DOT has left channel 0.\n".to_owned()),
                Say::Channel(Channel(3), None, "*** VK2DOT has joined channel 3.\n".to_owned()),
                Say::Hosts(user(
                    "VK2DOT",
                    "vk2dot",
                    Change::Moved { from: Channel(0), to: Channel(3) }
                )),
            ]
        );
    }

    #[test]
    fn a_host_going_unreachable_takes_its_members_with_it() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        greeted(&mut c, "vk2dot");
        c.told(
            LINK,
            Host::User {
                user: Name::new("VK2DOT"),
                host: Name::new("vk2dot"),
                timestamp: 0,
                change: Change::Joined(Channel(0)),
            },
        );

        let said = c.unlinked(LINK);
        assert_eq!(
            said,
            vec![
                Say::Channel(
                    Channel(0),
                    None,
                    "*** VK2DOT has left channel 0 (vk2dot is unreachable).\n".to_owned()
                ),
                Say::Hosts(user_now("VK2DOT", "vk2dot", Change::Left(Channel(0)))),
            ]
        );

        // And they are out of the conference, not merely quiet.
        assert_eq!(
            c.typed(Id(1), "/msg VK2DOT hello"),
            vec![Say::To(Id(1), "*** Nobody here is VK2DOT.\n".to_owned())]
        );
    }

    fn to_host(said: &[Say], link: Id) -> Vec<Vec<u8>> {
        said.iter()
            .filter_map(|say| match say {
                Say::ToHost(id, host) if *id == link => Some(host.encode()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_host_that_greets_us_is_told_who_is_here() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        let said = c.arrived_on(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
        assert_eq!(
            to_host(&said, LINK),
            vec![
                b"/\xff\x80HOST kz2x 1.0\r".to_vec(),
                b"/\xff\x80USER N7LEM kz2x 1700000000 -1 0\r".to_vec(),
            ]
        );
    }

    #[test]
    fn a_link_going_down_while_its_spare_stands_keeps_that_host_and_speaks_on_the_spare() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        c.linked(Id(2));
        c.arrived_on(Id(2), b"/\xff\x80HOST vk2dot 1.0\r");
        c.arrived_on(Id(3), b"/\xff\x80HOST vk2dot 1.0\r");
        c.arrived_on(Id(2), b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
        assert_eq!(c.hosts(), vec![Id(2)]);

        assert_eq!(c.unlinked(Id(2)), Vec::new(), "vk2dot is still reachable");
        assert_eq!(c.hosts(), vec![Id(3)], "and the spare speaks now");
        assert!(c.typed(Id(1), "/msg VK2DOT still there?").contains(&Say::Hosts(Host::Personal {
            from: Name::new("N7LEM"),
            to: Name::new("VK2DOT"),
            text: "still there?".to_owned()
        })));
    }

    #[test]
    fn a_caller_from_the_node_is_signed_on_under_their_callsign() {
        let mut c = conference();
        assert_eq!(
            c.signed_on(Id(1), "kd8qqq"),
            vec![
                Say::To(Id(1), "CONVERS.  /? for help.\n".to_owned()),
                Say::To(Id(1), "*** You are kd8qqq on channel 0.\n".to_owned()),
                Say::Channel(
                    Channel(0),
                    Some(Id(1)),
                    "*** kd8qqq has joined channel 0.\n".to_owned()
                ),
                Say::Hosts(Host::User {
                    user: Name::new("kd8qqq"),
                    host: Name::new("kz2x"),
                    timestamp: 1_700_000_000,
                    change: Change::Joined(Channel(0)),
                }),
            ]
        );
        assert_eq!(
            c.typed(Id(1), "hello"),
            vec![
                Say::Channel(Channel(0), Some(Id(1)), "<kd8qqq> hello\n".to_owned()),
                Say::Hosts(Host::Channel {
                    user: Name::new("kd8qqq"),
                    channel: Channel(0),
                    text: "hello".to_owned()
                }),
            ],
            "and may speak at once"
        );
    }

    #[test]
    fn a_caller_who_names_themselves_as_they_are_is_only_told_so() {
        let mut c = conference();
        c.signed_on(Id(1), "kd8eee");
        assert_eq!(
            c.typed(Id(1), "/name KD8EEE"),
            vec![Say::To(Id(1), "*** You are KD8EEE on channel 0.\n".to_owned())]
        );
        c.arrived(Id(2));
        assert_eq!(
            c.typed(Id(2), "/name kd8eee"),
            vec![Say::To(Id(2), "*** kd8eee is taken here.  Choose another.\n".to_owned())],
            "while anyone else is still refused it"
        );
    }

    #[test]
    fn a_caller_whose_callsign_is_taken_is_asked_for_a_name() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "kd8qqq");
        assert_eq!(
            c.signed_on(Id(2), "kd8qqq"),
            vec![
                Say::To(Id(2), "CONVERS.  /? for help.\n".to_owned()),
                Say::To(Id(2), "*** kd8qqq is taken here.  Choose another.\n".to_owned()),
            ]
        );
        assert_eq!(
            c.typed(Id(2), "hello"),
            vec![Say::To(Id(2), "*** Tell me who you are first: /name <yours>.\n".to_owned())]
        );
    }

    const FAR: Id = Id(8);

    fn user(user: &str, host: &str, change: Change) -> Host {
        Host::User { user: Name::new(user), host: Name::new(host), timestamp: 0, change }
    }

    fn user_now(user: &str, host: &str, change: Change) -> Host {
        Host::User {
            user: Name::new(user),
            host: Name::new(host),
            timestamp: 1_700_000_000,
            change,
        }
    }

    fn between() -> Conference {
        let mut c = conference();
        c.arrived_on(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
        c.arrived_on(FAR, b"/\xff\x80HOST w1aw 1.0\r");
        c
    }

    #[test]
    fn a_member_one_host_announces_is_told_to_the_others() {
        let mut c = between();
        assert_eq!(
            c.arrived_on(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r"),
            vec![
                Say::Channel(Channel(0), None, "*** VK2DOT has joined channel 0.\n".to_owned()),
                Say::Hosts(user("VK2DOT", "vk2dot", Change::Joined(Channel(0)))),
            ]
        );
        assert_eq!(
            c.arrived_on(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r"),
            Vec::new(),
            "what is no news here goes no further"
        );
        assert_eq!(
            c.arrived_on(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 0 -1\r"),
            vec![
                Say::Channel(Channel(0), None, "*** VK2DOT has left channel 0.\n".to_owned()),
                Say::Hosts(user("VK2DOT", "vk2dot", Change::Left(Channel(0)))),
            ]
        );
    }

    #[test]
    fn what_one_host_says_is_told_to_the_others() {
        let mut c = between();
        c.arrived_on(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
        c.arrived_on(FAR, b"/\xff\x80USER W1AW w1aw 0 -1 0\r");
        assert_eq!(
            c.arrived_on(LINK, b"/\xff\x80CMSG VK2DOT 0 hello from afar\r"),
            vec![
                Say::Channel(Channel(0), None, "<VK2DOT> hello from afar\n".to_owned()),
                Say::Hosts(Host::Channel {
                    user: Name::new("VK2DOT"),
                    channel: Channel(0),
                    text: "hello from afar".to_owned()
                }),
            ]
        );
        assert_eq!(
            c.arrived_on(LINK, b"/\xff\x80UMSG VK2DOT W1AW just you\r"),
            vec![Say::Hosts(Host::Personal {
                from: Name::new("VK2DOT"),
                to: Name::new("W1AW"),
                text: "just you".to_owned()
            })]
        );
        assert_eq!(
            c.arrived_on(LINK, b"/\xff\x80INVI VK2DOT W1AW 3\r"),
            vec![Say::Hosts(Host::Invite {
                from: Name::new("VK2DOT"),
                to: Name::new("W1AW"),
                channel: Channel(3)
            })]
        );
        assert_eq!(
            c.arrived_on(LINK, b"/\xff\x80UDAT VK2DOT vk2dot Sydney\r"),
            vec![Say::Hosts(Host::Data {
                user: Name::new("VK2DOT"),
                host: Name::new("vk2dot"),
                text: "Sydney".to_owned()
            })]
        );
    }

    #[test]
    fn a_link_going_down_takes_everyone_heard_through_it_and_the_others_are_told() {
        let mut c = between();
        c.arrived_on(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
        c.arrived_on(LINK, b"/\xff\x80USER N0CALL k0far 0 -1 3\r");
        c.arrived_on(FAR, b"/\xff\x80USER W1AW w1aw 0 -1 0\r");
        assert_eq!(
            c.unlinked(LINK),
            vec![
                Say::Channel(
                    Channel(3),
                    None,
                    "*** N0CALL has left channel 3 (k0far is unreachable).\n".to_owned()
                ),
                Say::Hosts(user_now("N0CALL", "k0far", Change::Left(Channel(3)))),
                Say::Channel(
                    Channel(0),
                    None,
                    "*** VK2DOT has left channel 0 (vk2dot is unreachable).\n".to_owned()
                ),
                Say::Hosts(user_now("VK2DOT", "vk2dot", Change::Left(Channel(0)))),
            ]
        );
    }

    #[test]
    fn a_host_is_not_told_of_members_heard_through_it() {
        let mut c = conference();
        c.linked(LINK);
        c.arrived_on(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
        c.arrived_on(LINK, b"/\xff\x80USER N0CALL k0far 0 -1 3\r");
        c.linked(FAR);
        let said = c.arrived_on(FAR, b"/\xff\x80HOST w1aw 1.0\r");
        assert_eq!(
            to_host(&said, FAR),
            vec![b"/\xff\x80USER N0CALL k0far 1700000000 -1 3\r".to_vec()]
        );
        c.unlinked(LINK);
        c.linked(LINK);
        let said = c.arrived_on(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
        assert_eq!(to_host(&said, LINK), Vec::<Vec<u8>>::new(), "N0CALL went with the link");
    }

    #[test]
    fn a_caller_who_renames_is_told_to_everyone_as_leaving_and_joining() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        assert_eq!(
            c.typed(Id(1), "/name KD8QQQ"),
            vec![
                Say::To(Id(1), "*** You are KD8QQQ on channel 0.\n".to_owned()),
                Say::Channel(Channel(0), Some(Id(1)), "*** N7LEM has left channel 0.\n".to_owned()),
                Say::Hosts(Host::User {
                    user: Name::new("N7LEM"),
                    host: Name::new("kz2x"),
                    timestamp: 1_700_000_000,
                    change: Change::Left(Channel(0)),
                }),
                Say::Channel(
                    Channel(0),
                    Some(Id(1)),
                    "*** KD8QQQ has joined channel 0.\n".to_owned()
                ),
                Say::Hosts(Host::User {
                    user: Name::new("KD8QQQ"),
                    host: Name::new("kz2x"),
                    timestamp: 1_700_000_000,
                    change: Change::Joined(Channel(0)),
                }),
            ]
        );
    }

    #[test]
    fn a_host_heard_through_a_second_neighbor_is_a_loop_and_that_link_is_closed() {
        let mut c = between();
        c.arrived_on(LINK, b"/\xff\x80USER N0CALL k0far 0 -1 0\r");
        let said = c.arrived_on(FAR, b"/\xff\x80USER N0CALL k0far 0 -1 0\r");
        assert_eq!(to_host(&said, FAR), vec![b"/\xff\x80LOOP kz2x k0far vk2dot\r".to_vec()]);
        assert_eq!(
            said.last(),
            Some(&Say::Close(FAR)),
            "as JNOS closes the link the loop came in on"
        );
        assert_eq!(said.len(), 2, "and nobody here is told anything");
        assert_eq!(
            c.arrived_on(LINK, b"/\xff\x80USER N0CALL k0far 0 0 -1\r").len(),
            2,
            "N0CALL is still heard through vk2dot"
        );
    }

    #[test]
    fn the_same_member_heard_on_two_links_to_one_neighbor_is_no_loop() {
        let mut c = conference();
        c.linked(LINK);
        c.arrived_on(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
        c.arrived_on(Id(3), b"/\xff\x80HOST vk2dot 1.0\r");
        c.arrived_on(LINK, b"/\xff\x80USER N0CALL k0far 0 -1 0\r");
        assert_eq!(c.arrived_on(Id(3), b"/\xff\x80USER N0CALL k0far 0 -1 0\r"), Vec::new());
    }

    #[test]
    fn a_host_that_reports_a_loop_has_its_link_closed() {
        let mut c = between();
        assert_eq!(c.arrived_on(FAR, b"/\xff\x80LOOP w1aw k0far vk2dot\r"), vec![Say::Close(FAR)]);
    }

    #[test]
    fn a_link_going_down_leaves_our_own_callers_alone() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        assert!(c.unlinked(LINK).is_empty());
        assert_eq!(c.on(Channel(0)), vec![Id(1)], "our caller is still here");
    }

    #[test]
    fn a_circuit_that_sends_the_mark_is_a_host_and_no_longer_a_caller() {
        let mut c = conference();
        c.arrived(LINK);
        assert_eq!(c.hosts(), Vec::<Id>::new(), "a circuit is a person until it says otherwise");

        let hello = Host::Hello { name: Name::new("vk2dot"), revision: "1.0".to_owned() };
        let said = c.arrived_on(LINK, &hello.encode());

        assert_eq!(c.hosts(), vec![LINK]);
        assert_eq!(
            said,
            vec![Say::ToHost(
                LINK,
                Host::Hello { name: Name::new("kz2x"), revision: "1.0".to_owned() }
            )],
            "they called us, so they are told our name in answer"
        );
        // And a second greeting is not answered again.
        assert_eq!(c.arrived_on(LINK, &hello.encode()), Vec::new());
    }

    #[test]
    fn a_link_we_open_greets_the_far_end_and_is_a_host_at_once() {
        let mut c = conference();
        assert_eq!(
            c.linked(LINK),
            vec![Say::ToHost(
                LINK,
                Host::Hello { name: Name::new("kz2x"), revision: "1.0".to_owned() }
            )]
        );
        assert_eq!(c.hosts(), vec![LINK], "what happens here goes to it from now on");

        // Their greeting back names them, and is not answered.
        let theirs = Host::Hello { name: Name::new("vk2dot"), revision: "1.0".to_owned() };
        assert_eq!(c.arrived_on(LINK, &theirs.encode()), Vec::new());
    }

    /// Two stations that each link to the other have two circuits
    /// between them.  Everything said would cross both and arrive
    /// twice, so one of the pair says nothing — and both ends have to
    /// choose the same one without asking each other.
    #[test]
    fn the_spare_of_two_links_to_one_host_falls_silent_at_both_ends() {
        let hello = |name: &str| Host::Hello { name: Name::new(name), revision: "1.0".to_owned() };

        // Here at kz2x: we opened link 1, and vk2dot called us on 2.
        let mut here = conference();
        here.linked(Id(1));
        here.arrived_on(Id(1), &hello("vk2dot").encode());
        here.arrived_on(Id(2), &hello("vk2dot").encode());

        // There at vk2dot, the same two circuits the other way about.
        let mut there = Conference::new("vk2dot", BTreeMap::new(), Clock::fixed(NOW));
        there.linked(Id(2));
        there.arrived_on(Id(2), &hello("kz2x").encode());
        there.arrived_on(Id(1), &hello("kz2x").encode());

        assert_eq!(
            here.hosts(),
            vec![Id(1)],
            "kz2x is the lower name, so the link it opened speaks"
        );
        assert_eq!(there.hosts(), vec![Id(1)], "and the far end says the same of the same circuit");
    }

    #[test]
    fn the_far_end_names_the_same_spare_whichever_greeting_comes_first() {
        let hello = |name: &str| Host::Hello { name: Name::new(name), revision: "1.0".to_owned() };

        let mut there = Conference::new("vk2dot", BTreeMap::new(), Clock::fixed(NOW));
        there.linked(Id(2));
        there.arrived_on(Id(1), &hello("kz2x").encode());
        there.arrived_on(Id(2), &hello("kz2x").encode());

        assert_eq!(
            there.hosts(),
            vec![Id(1)],
            "kz2x is the lower name, so the link it opened speaks"
        );
    }

    #[test]
    fn a_host_that_called_us_hanging_up_is_a_link_gone() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        c.arrived(Id(5));
        c.arrived_on(Id(5), b"/\xff\x80HOST vk2dot 1.0\r");
        c.arrived_on(Id(5), b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");

        assert_eq!(
            c.left(Id(5)),
            vec![
                Say::Channel(
                    Channel(0),
                    None,
                    "*** VK2DOT has left channel 0 (vk2dot is unreachable).\n".to_owned()
                ),
                Say::Hosts(user_now("VK2DOT", "vk2dot", Change::Left(Channel(0)))),
            ]
        );
        assert_eq!(c.hosts(), Vec::new());
    }

    #[test]
    fn what_a_caller_types_reaches_the_conference_through_the_same_door() {
        let (mut door, mut direct) = (conference(), conference());
        door.arrived(Id(1));
        direct.arrived(Id(1));
        assert_eq!(
            door.arrived_on(Id(1), b"/name N7LEM"),
            direct.typed(Id(1), "/name N7LEM"),
            "a line with no mark is what someone typed"
        );
    }

    #[test]
    fn our_own_name_coming_back_is_a_cycle() {
        let mut c = conference();
        let said =
            c.told(LINK, Host::Hello { name: Name::new("kz2x"), revision: "1.0".to_owned() });
        assert_eq!(
            said,
            vec![
                Say::ToHost(
                    LINK,
                    Host::Loop {
                        host: Name::new("kz2x"),
                        looped: Name::new("kz2x"),
                        via: Name::new("kz2x")
                    }
                ),
                Say::Close(LINK),
            ],
            "on that link alone, since a LOOP closes the link it comes on"
        );
    }

    #[test]
    fn a_ping_is_answered() {
        let mut c = conference();
        assert_eq!(c.told(LINK, Host::Ping), vec![Say::Hosts(Host::Pong)]);
    }

    #[test]
    fn who_shows_the_conference_here_and_elsewhere() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        c.typed(Id(1), "/personal Portland");
        c.told(
            LINK,
            Host::User {
                user: Name::new("VK2DOT"),
                host: Name::new("vk2dot"),
                timestamp: 0,
                change: Change::Moved { from: Channel(0), to: Channel(3) },
            },
        );

        let Some(Say::To(_, shown)) = c.typed(Id(1), "/who").into_iter().next() else {
            panic!("who says something");
        };
        assert_eq!(
            shown,
            "Channel  Name        Host        \n0        N7LEM       kz2x        Portland\n3        VK2DOT      vk2dot      \n",
            "the caller, the caller elsewhere, and the host each is on"
        );
    }

    #[test]
    fn leaving_tells_the_channel_and_the_hosts() {
        let mut c = conference();
        named_caller(&mut c, Id(1), "N7LEM");
        let said = c.left(Id(1));
        assert!(said.contains(&Say::Channel(
            Channel(0),
            None,
            "*** N7LEM has left channel 0.\n".to_owned()
        )));
        assert!(said.iter().any(|s| matches!(s, Say::Hosts(Host::User { .. }))));
    }

    #[test]
    fn a_caller_who_never_gave_a_name_leaves_quietly() {
        let mut c = conference();
        c.arrived(Id(1));
        assert!(c.left(Id(1)).is_empty(), "nobody was told they arrived");
    }
}
