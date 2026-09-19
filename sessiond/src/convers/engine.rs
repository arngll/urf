// SPDX-License-Identifier: MIT

//! The conference: who is on which channel, here and elsewhere.
//!
//! Design: [convers](/docs/design/convers.md)
//!
//! Sans-IO.  Everything that happens is a method returning what to
//! say and to whom; delivering them is the caller's business.

use std::collections::BTreeMap;

use super::protocol::{Channel, Host, User, named};
use super::types::{DEFAULT, Id, Member, Say};

/// The conference this host holds.
pub struct Conference {
    /// This host's name, as it goes on the wire.
    host: String,
    /// Callers attached here, by the name the conference knows.
    local: BTreeMap<Id, Member>,
    /// Members at other hosts, keyed by name.
    remote: BTreeMap<String, Member>,
    /// The name each link greeted us with, which is what the wire
    /// calls that host and what its members are recorded under.
    linked: BTreeMap<Id, String>,
    /// Channel numbers a name is accepted for.
    names: BTreeMap<String, Channel>,
}

impl Conference {
    pub fn new(host: &str, names: BTreeMap<String, Channel>) -> Self {
        Self {
            host: named(host),
            local: BTreeMap::new(),
            remote: BTreeMap::new(),
            linked: BTreeMap::new(),
            names,
        }
    }

    /// A caller arrived, with no name yet.
    pub fn arrived(&mut self, id: Id) -> Vec<Say> {
        self.local.insert(
            id,
            Member {
                name: String::new(),
                host: self.host.clone(),
                channel: DEFAULT,
                personal: String::new(),
            },
        );
        vec![Say::To(
            id,
            "CONVERS.  Type /name <yours> before you speak, /? for help.\n".to_owned(),
        )]
    }

    /// A caller went away.
    pub fn left(&mut self, id: Id) -> Vec<Say> {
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
            user: gone.name.clone(),
            host: self.host.clone(),
            timestamp: 0,
            from: gone.channel,
            to: gone.channel,
        }));
        said
    }

    /// What a caller typed.
    pub fn typed(&mut self, id: Id, line: &str) -> Vec<Say> {
        let command = super::protocol::user(line);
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
            User::Version => vec![Say::To(id, format!("*** {} running convers 1.0.\n", self.host))],
            User::Channel(which) => self.channel(id, which.as_deref()),
            User::Personal(text) => {
                if let Some(member) = self.local.get_mut(&id) {
                    member.personal = text.clone();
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
        let name = named(name.trim());
        if name.is_empty() {
            return vec![Say::To(id, "*** /name <yours>.\n".to_owned())];
        }
        if self.member(&name).is_some() {
            return vec![Say::To(id, format!("*** {name} is taken here.  Choose another.\n"))];
        }
        let Some(member) = self.local.get_mut(&id) else {
            return Vec::new();
        };
        let first = member.name.is_empty();
        member.name = name.clone();
        let channel = member.channel;

        let mut said = vec![Say::To(id, format!("*** You are {name} on channel {channel}.\n"))];
        if first {
            said.push(Say::Channel(
                channel,
                Some(id),
                format!("*** {name} has joined channel {channel}.\n"),
            ));
            said.push(Say::Hosts(Host::User {
                user: name,
                host: self.host.clone(),
                timestamp: 0,
                from: channel,
                to: channel,
            }));
        }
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
            Say::Hosts(Host::User { user: name, host: self.host.clone(), timestamp: 0, from, to }),
        ]
    }

    fn said(&mut self, id: Id, text: &str) -> Vec<Say> {
        let Some(member) = self.local.get(&id) else {
            return Vec::new();
        };
        let (name, channel) = (member.name.clone(), member.channel);
        vec![
            Say::Channel(channel, Some(id), format!("<{name}> {text}\n")),
            Say::Hosts(Host::Channel { user: name, channel, text: text.to_owned() }),
        ]
    }

    fn personal(&mut self, id: Id, who: &str, text: &str) -> Vec<Say> {
        let Some(from) = self.local.get(&id).map(|m| m.name.clone()) else {
            return Vec::new();
        };
        let to = named(who);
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

    fn invite(&mut self, id: Id, who: &str, channel: Option<Channel>) -> Vec<Say> {
        let Some(member) = self.local.get(&id) else {
            return Vec::new();
        };
        let (from, channel) = (member.name.clone(), channel.unwrap_or(member.channel));
        let to = named(who);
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

    fn who(&mut self, id: Id) -> Vec<Say> {
        let mut lines = String::from("Channel  Name        Host        \n");
        let mut all: Vec<&Member> = self.local.values().filter(|m| !m.name.is_empty()).collect();
        all.extend(self.remote.values());
        all.sort_by_key(|m| (m.channel, m.name.clone()));
        for member in all {
            lines.push_str(&format!(
                "{:<8} {:<11} {:<11} {}\n",
                member.channel, member.name, member.host, member.personal
            ));
        }
        vec![Say::To(id, lines)]
    }

    /// What another host told us.
    pub fn told(&mut self, link: Id, message: Host) -> Vec<Say> {
        match message {
            Host::Hello { name, .. } if named(&name) == self.host => {
                // Our own name coming back is a cycle.
                vec![Say::Hosts(Host::Loop { host: self.host.clone() })]
            }
            Host::Hello { name, .. } => {
                self.linked.insert(link, named(&name));
                Vec::new()
            }
            Host::Pong => Vec::new(),
            Host::Ping => vec![Say::Hosts(Host::Pong)],
            Host::Loop { .. } => Vec::new(),
            Host::User { user, host, from, to, .. } => {
                let name = named(&user);
                if from == to && self.remote.contains_key(&name) {
                    // Said the same twice: they left.
                    self.remote.remove(&name);
                    return vec![Say::Channel(
                        to,
                        None,
                        format!("*** {name} has left channel {to}.\n"),
                    )];
                }
                let known = self.remote.insert(
                    name.clone(),
                    Member {
                        name: name.clone(),
                        host: named(&host),
                        channel: to,
                        personal: String::new(),
                    },
                );
                let mut said = Vec::new();
                if let Some(was) = known.filter(|m| m.channel != to) {
                    said.push(Say::Channel(
                        was.channel,
                        None,
                        format!("*** {name} has left channel {}.\n", was.channel),
                    ));
                }
                said.push(Say::Channel(to, None, format!("*** {name} has joined channel {to}.\n")));
                said
            }
            Host::Channel { user, channel, text } => {
                vec![Say::Channel(channel, None, format!("<{user}> {text}\n"))]
            }
            Host::Personal { from, to, text } => match self.local_id(&named(&to)) {
                Some(id) => vec![Say::To(id, format!("*{from}* {text}\n"))],
                None => Vec::new(),
            },
            Host::Invite { from, to, channel } => match self.local_id(&named(&to)) {
                Some(id) => {
                    vec![Say::To(id, format!("*** {from} invites you to channel {channel}.\n"))]
                }
                None => Vec::new(),
            },
            Host::Data { user, host, text } => {
                if let Some(member) = self.remote.get_mut(&named(&user)) {
                    member.host = named(&host);
                    member.personal = text;
                }
                Vec::new()
            }
        }
    }

    /// A link went down: everyone at that host is gone with it.
    ///
    /// A member whose host we can no longer reach is not in the
    /// conference, whatever they are doing on their own node.
    pub fn unlinked(&mut self, link: Id) -> Vec<Say> {
        let Some(host) = self.linked.remove(&link) else {
            // It never greeted us, so it brought nobody.
            return Vec::new();
        };
        let gone: Vec<Member> = self.remote.values().filter(|m| m.host == host).cloned().collect();
        self.remote.retain(|_, m| m.host != host);
        gone.into_iter()
            .map(|m| {
                Say::Channel(
                    m.channel,
                    None,
                    format!(
                        "*** {} has left channel {} ({host} is unreachable).\n",
                        m.name, m.channel
                    ),
                )
            })
            .collect()
    }

    /// Who is on a channel, of the callers we hold.
    pub fn on(&self, channel: Channel) -> Vec<Id> {
        self.local
            .iter()
            .filter(|(_, m)| m.channel == channel && !m.name.is_empty())
            .map(|(id, _)| *id)
            .collect()
    }

    fn member(&self, name: &str) -> Option<&Member> {
        self.local.values().find(|m| m.name == name).or_else(|| self.remote.get(name))
    }

    fn local_id(&self, name: &str) -> Option<Id> {
        self.local.iter().find(|(_, m)| m.name == name).map(|(id, _)| *id)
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
    const LINK: Id = 9;

    fn conference() -> Conference {
        Conference::new("kz2x", BTreeMap::from([("wx".to_owned(), 3)]))
    }

    /// The other host greets us, which is how we learn its name.
    fn greeted(c: &mut Conference, host: &str) {
        c.told(LINK, Host::Hello { name: host.to_owned(), revision: "1.0".to_owned() });
    }

    fn named_caller(c: &mut Conference, id: Id, name: &str) {
        c.arrived(id);
        c.typed(id, &format!("/name {name}"));
    }

    #[test]
    fn a_caller_is_asked_who_they_are_before_they_may_speak() {
        let mut c = conference();
        c.arrived(1);
        let said = c.typed(1, "hello everyone");
        assert_eq!(
            said,
            vec![Say::To(1, "*** Tell me who you are first: /name <yours>.\n".to_owned())]
        );
    }

    #[test]
    fn naming_yourself_joins_the_channel_and_tells_the_other_hosts() {
        let mut c = conference();
        c.arrived(1);
        let said = c.typed(1, "/name N7LEM");
        assert!(said.contains(&Say::To(1, "*** You are N7LEM on channel 0.\n".to_owned())));
        assert!(said.contains(&Say::Hosts(Host::User {
            user: "N7LEM".to_owned(),
            host: "kz2x".to_owned(),
            timestamp: 0,
            from: 0,
            to: 0,
        })));
    }

    #[test]
    fn a_name_someone_already_has_is_refused() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        c.arrived(2);
        let said = c.typed(2, "/name N7LEM");
        assert_eq!(
            said,
            vec![Say::To(2, "*** N7LEM is taken here.  Choose another.\n".to_owned())]
        );
    }

    #[test]
    fn what_a_caller_says_goes_to_their_channel_and_to_the_hosts() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        let said = c.typed(1, "how copy?");
        assert_eq!(
            said,
            vec![
                Say::Channel(0, Some(1), "<N7LEM> how copy?\n".to_owned()),
                Say::Hosts(Host::Channel {
                    user: "N7LEM".to_owned(),
                    channel: 0,
                    text: "how copy?".to_owned()
                })
            ]
        );
    }

    #[test]
    fn a_channel_may_be_joined_by_name_or_by_number() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");

        let said = c.typed(1, "/channel wx");
        assert!(said.contains(&Say::To(1, "*** Now on channel 3.\n".to_owned())));
        assert_eq!(c.on(3), vec![1]);

        c.typed(1, "/channel 5");
        assert_eq!(c.on(5), vec![1]);
        assert!(c.on(3).is_empty());
    }

    #[test]
    fn moving_to_the_channel_you_are_on_says_so() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        assert_eq!(
            c.typed(1, "/channel 0"),
            vec![Say::To(1, "*** Already on channel 0.\n".to_owned())]
        );
    }

    #[test]
    fn a_personal_message_reaches_a_caller_here_without_troubling_the_hosts() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        named_caller(&mut c, 2, "VK2DOT");

        let said = c.typed(1, "/msg VK2DOT are you there?");
        assert!(said.contains(&Say::To(2, "*N7LEM* are you there?\n".to_owned())));
        assert!(
            !said.iter().any(|s| matches!(s, Say::Hosts(_))),
            "both are here, so no host needs telling"
        );
    }

    #[test]
    fn a_personal_message_to_a_caller_elsewhere_goes_to_the_hosts() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        c.told(
            LINK,
            Host::User {
                user: "VK2DOT".to_owned(),
                host: "vk2dot".to_owned(),
                timestamp: 0,
                from: 0,
                to: 0,
            },
        );

        let said = c.typed(1, "/msg VK2DOT are you there?");
        assert!(said.contains(&Say::Hosts(Host::Personal {
            from: "N7LEM".to_owned(),
            to: "VK2DOT".to_owned(),
            text: "are you there?".to_owned()
        })));
    }

    #[test]
    fn a_message_to_nobody_says_so() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        assert_eq!(
            c.typed(1, "/msg W1AW hello"),
            vec![Say::To(1, "*** Nobody here is W1AW.\n".to_owned())]
        );
    }

    #[test]
    fn what_another_host_says_reaches_the_channel_it_was_said_on() {
        let mut c = conference();
        let said = c.told(
            LINK,
            Host::Channel { user: "VK2DOT".to_owned(), channel: 3, text: "hello".to_owned() },
        );
        assert_eq!(said, vec![Say::Channel(3, None, "<VK2DOT> hello\n".to_owned())]);
    }

    #[test]
    fn a_caller_elsewhere_moving_channel_is_told_on_both() {
        let mut c = conference();
        c.told(
            LINK,
            Host::User {
                user: "VK2DOT".to_owned(),
                host: "vk2dot".to_owned(),
                timestamp: 0,
                from: 0,
                to: 0,
            },
        );
        let said = c.told(
            LINK,
            Host::User {
                user: "VK2DOT".to_owned(),
                host: "vk2dot".to_owned(),
                timestamp: 0,
                from: 0,
                to: 3,
            },
        );
        assert_eq!(
            said,
            vec![
                Say::Channel(0, None, "*** VK2DOT has left channel 0.\n".to_owned()),
                Say::Channel(3, None, "*** VK2DOT has joined channel 3.\n".to_owned())
            ]
        );
    }

    #[test]
    fn a_host_going_unreachable_takes_its_members_with_it() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        greeted(&mut c, "vk2dot");
        c.told(
            LINK,
            Host::User {
                user: "VK2DOT".to_owned(),
                host: "vk2dot".to_owned(),
                timestamp: 0,
                from: 0,
                to: 0,
            },
        );

        let said = c.unlinked(LINK);
        assert_eq!(
            said,
            vec![Say::Channel(
                0,
                None,
                "*** VK2DOT has left channel 0 (vk2dot is unreachable).\n".to_owned()
            )]
        );

        // And they are out of the conference, not merely quiet.
        assert_eq!(
            c.typed(1, "/msg VK2DOT hello"),
            vec![Say::To(1, "*** Nobody here is VK2DOT.\n".to_owned())]
        );
    }

    #[test]
    fn a_link_going_down_leaves_our_own_callers_alone() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        assert!(c.unlinked(LINK).is_empty());
        assert_eq!(c.on(0), vec![1], "our caller is still here");
    }

    #[test]
    fn our_own_name_coming_back_is_a_cycle() {
        let mut c = conference();
        let said =
            c.told(LINK, Host::Hello { name: "kz2x".to_owned(), revision: "1.0".to_owned() });
        assert_eq!(said, vec![Say::Hosts(Host::Loop { host: "kz2x".to_owned() })]);
    }

    #[test]
    fn a_ping_is_answered() {
        let mut c = conference();
        assert_eq!(c.told(LINK, Host::Ping), vec![Say::Hosts(Host::Pong)]);
    }

    #[test]
    fn who_shows_the_conference_here_and_elsewhere() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        c.typed(1, "/personal Portland");
        c.told(
            LINK,
            Host::User {
                user: "VK2DOT".to_owned(),
                host: "vk2dot".to_owned(),
                timestamp: 0,
                from: 0,
                to: 3,
            },
        );

        let Some(Say::To(_, shown)) = c.typed(1, "/who").into_iter().next() else {
            panic!("who says something");
        };
        assert!(shown.contains("N7LEM"), "{shown}");
        assert!(shown.contains("Portland"), "{shown}");
        assert!(shown.contains("VK2DOT"), "a caller elsewhere is in the conference too");
        assert!(shown.contains("vk2dot"), "and the host they are on is shown");
    }

    #[test]
    fn leaving_tells_the_channel_and_the_hosts() {
        let mut c = conference();
        named_caller(&mut c, 1, "N7LEM");
        let said = c.left(1);
        assert!(said.contains(&Say::Channel(
            0,
            None,
            "*** N7LEM has left channel 0.\n".to_owned()
        )));
        assert!(said.iter().any(|s| matches!(s, Say::Hosts(Host::User { .. }))));
    }

    #[test]
    fn a_caller_who_never_gave_a_name_leaves_quietly() {
        let mut c = conference();
        c.arrived(1);
        assert!(c.left(1).is_empty(), "nobody was told they arrived");
    }
}
