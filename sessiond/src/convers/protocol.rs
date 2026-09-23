// SPDX-License-Identifier: MIT

//! What crosses between CONVERS hosts.
//!
//! Design: [convers](/docs/design/convers.md)
//!
//! A host command is a line beginning `/` then `0xFF 0x80` then a
//! four-letter verb.  Those two bytes are what separates a host
//! command from a user typing `/who`: no terminal sends them.

/// The two bytes that mark a line as a host's, not a user's.
use winnow::ascii::multispace0;
use winnow::combinator::{opt, preceded};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{one_of, rest, take_till};
pub(crate) const MARK: [u8; 2] = [0xFF, 0x80];

/// How long a name or a host may be on the wire.
pub(crate) const NAMELEN: usize = 10;

/// A channel, which is a number.
pub(crate) type Channel = u32;

/// What one host tells another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Host {
    /// The greeting: who the peer is.  Only the name is required.
    Hello {
        name: String,
        revision: String,
    },
    /// A user appeared, moved, or left.  `from` and `to` say which.
    User {
        user: String,
        host: String,
        timestamp: u64,
        from: Channel,
        to: Channel,
    },
    /// What a user said to everyone on a channel.
    Channel {
        user: String,
        channel: Channel,
        text: String,
    },
    /// What a user said to one other user.
    Personal {
        from: String,
        to: String,
        text: String,
    },
    /// A user's personal data, for `/who` elsewhere.
    Data {
        user: String,
        host: String,
        text: String,
    },
    /// An invitation to a channel.
    Invite {
        from: String,
        to: String,
        channel: Channel,
    },
    /// A host that sees its own name has found a cycle.
    Loop {
        host: String,
    },
    /// Asked, and answered with `Pong`.
    Ping,
    Pong,
}

/// What a caller typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum User {
    Help,
    Bye,
    /// `/channel` with nothing asks which; with a word, moves.
    Channel(Option<String>),
    Invite {
        who: String,
        channel: Option<Channel>,
    },
    /// `/msg <who> <text>`, which `/write` also spells.
    Message {
        who: String,
        text: String,
    },
    Name(String),
    Personal(String),
    Version,
    Who,
    /// Something beginning `/` that is no command of ours.
    Unknown(String),
    /// Anything else, which goes to the channel.
    Said(String),
}

/// How a command reads the rest of the line it was given.
type Reads = fn(Option<&str>) -> User;

/// The commands a user may type.  `exit` and `quit` are `bye`;
/// `write` is `msg`.
const COMMANDS: &[(&str, Reads)] = &[
    ("?", |_| User::Help),
    ("help", |_| User::Help),
    ("bye", |_| User::Bye),
    ("exit", |_| User::Bye),
    ("quit", |_| User::Bye),
    ("channel", |rest| User::Channel(rest.map(str::to_owned))),
    ("invite", parse_invite),
    ("msg", parse_message),
    ("write", parse_message),
    ("name", |rest| User::Name(rest.unwrap_or_default().to_owned())),
    ("personal", |rest| User::Personal(rest.unwrap_or_default().to_owned())),
    ("version", |_| User::Version),
    ("who", |_| User::Who),
];

fn parse_invite(rest: Option<&str>) -> User {
    let rest = rest.unwrap_or_default();
    let (who, channel) = split_first(rest);
    User::Invite { who: who.to_owned(), channel: channel.and_then(|c| c.trim().parse().ok()) }
}

fn parse_message(rest: Option<&str>) -> User {
    let rest = rest.unwrap_or_default();
    let (who, text) = split_first(rest);
    User::Message { who: who.to_owned(), text: text.unwrap_or_default().trim_start().to_owned() }
}

fn split_first(text: &str) -> (&str, Option<&str>) {
    let mut input = text;
    preceded(
        multispace0,
        (
            take_till::<_, _, ContextError>(0.., |c: char| c.is_whitespace()),
            opt(preceded(one_of(|c: char| c.is_whitespace()), rest)),
        ),
    )
    .parse_next(&mut input)
    .unwrap_or_else(|_| (text.trim(), None))
}

/// Read a line a caller sent.
///
/// A line beginning `/` is a command; anything else is what they
/// said, and goes to their channel.
pub(crate) fn user(line: &str) -> User {
    let line = line.trim_end_matches(['\r', '\n']);
    let Some(rest) = line.strip_prefix('/') else {
        return User::Said(line.to_owned());
    };
    let (word, tail) = split_first(rest);
    if word.is_empty() {
        return User::Said(String::new());
    }
    let word = word.to_ascii_lowercase();
    // `?` is itself, not a prefix of anything.
    if word == "?" {
        return User::Help;
    }
    let matched: Vec<_> =
        COMMANDS.iter().filter(|(name, _)| *name != "?" && name.starts_with(&word)).collect();
    // A prefix several commands share is no command, unless every one
    // it matches means the same thing.
    match matched.as_slice() {
        [(_, build)] => build(tail),
        [first, rest @ ..] => {
            let same = rest
                .iter()
                .all(|(_, f)| std::ptr::fn_addr_eq(*f as fn(Option<&str>) -> User, first.1));
            if same { (first.1)(tail) } else { User::Unknown(word) }
        }
        [] => User::Unknown(word),
    }
}

/// Read a line another host sent, if it is one.
pub(crate) fn host(line: &[u8]) -> Option<Host> {
    let rest = line.strip_prefix(b"/")?;
    let rest = rest.strip_prefix(&MARK[..])?;
    let text = String::from_utf8_lossy(rest);
    let text = text.trim_end_matches(['\r', '\n']);
    let (verb, tail) = split_first(text);
    let tail = tail.unwrap_or_default();
    let mut field = tail.split_whitespace();
    let word = |f: &mut std::str::SplitWhitespace<'_>| f.next().unwrap_or_default().to_owned();

    Some(match verb.to_ascii_lowercase().as_str() {
        "host" => Host::Hello { name: word(&mut field), revision: word(&mut field) },
        "user" => Host::User {
            user: word(&mut field),
            host: word(&mut field),
            timestamp: field.next().and_then(|t| t.parse().ok()).unwrap_or(0),
            from: field.next().and_then(|c| c.parse().ok()).unwrap_or(0),
            to: field.next().and_then(|c| c.parse().ok()).unwrap_or(0),
        },
        "cmsg" => {
            let user = word(&mut field);
            let channel = field.next().and_then(|c| c.parse().ok()).unwrap_or(0);
            Host::Channel { user, channel, text: after(tail, 2).to_owned() }
        }
        "umsg" => Host::Personal {
            from: word(&mut field),
            to: word(&mut field),
            text: after(tail, 2).to_owned(),
        },
        "udat" => Host::Data {
            user: word(&mut field),
            host: word(&mut field),
            text: after(tail, 2).to_owned(),
        },
        "invi" => Host::Invite {
            from: word(&mut field),
            to: word(&mut field),
            channel: field.next().and_then(|c| c.parse().ok()).unwrap_or(0),
        },
        "loop" => Host::Loop { host: word(&mut field) },
        "ping" => Host::Ping,
        "pong" => Host::Pong,
        _ => return None,
    })
}

/// What follows the first `fields` whitespace-separated words.
fn after(text: &str, fields: usize) -> &str {
    let mut rest = text.trim_start();
    for _ in 0..fields {
        rest = match rest.split_once(char::is_whitespace) {
            Some((_, tail)) => tail.trim_start(),
            None => "",
        };
    }
    rest
}

/// A name or host as the wire holds it: uppercase and truncated.
pub(crate) fn named(text: &str) -> String {
    text.chars().take(NAMELEN).collect::<String>()
}

impl Host {
    /// As it goes on the wire, terminator and all.
    ///
    /// Bytes, not text: the mark is 0xFF 0x80, which is no UTF-8, so
    /// a line cannot be built as a `String` and stay itself.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = b"/".to_vec();
        out.extend_from_slice(&MARK);
        out.extend_from_slice(self.body().as_bytes());
        // CR, which is how a line ends on the air and the only thing
        // a cooked TTY takes for the end of one.
        out.push(b'\r');
        out
    }

    fn body(&self) -> String {
        match self {
            Self::Hello { name, revision } => format!("HOST {} {revision}", named(name)),
            Self::User { user, host, timestamp, from, to } => {
                format!("USER {} {} {timestamp} {from} {to}", named(user), named(host))
            }
            Self::Channel { user, channel, text } => {
                format!("CMSG {} {channel} {text}", named(user))
            }
            Self::Personal { from, to, text } => {
                format!("UMSG {} {} {text}", named(from), named(to))
            }
            Self::Data { user, host, text } => {
                format!("UDAT {} {} {text}", named(user), named(host))
            }
            Self::Invite { from, to, channel } => {
                format!("INVI {} {} {channel}", named(from), named(to))
            }
            Self::Loop { host } => format!("LOOP {}", named(host)),
            Self::Ping => "PING".to_owned(),
            Self::Pong => "PONG -1".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Vec<u8> {
        let mut out = b"/".to_vec();
        out.extend_from_slice(&MARK);
        out.extend_from_slice(text.as_bytes());
        out
    }

    #[test]
    fn a_line_with_no_slash_is_what_the_caller_said() {
        assert_eq!(user("hello there"), User::Said("hello there".to_owned()));
        assert_eq!(user("hello\r\n"), User::Said("hello".to_owned()));
    }

    #[test]
    fn a_command_answers_to_a_unique_prefix() {
        assert_eq!(user("/who"), User::Who);
        assert_eq!(user("/wh"), User::Who);
        assert_eq!(user("/vers"), User::Version);
        assert_eq!(user("/?"), User::Help);
        assert_eq!(user("/help"), User::Help);
    }

    #[test]
    fn a_prefix_two_commands_share_is_no_command() {
        // /w is who and write, which do not mean the same thing.
        assert_eq!(user("/w"), User::Unknown("w".to_owned()));
    }

    #[test]
    fn a_prefix_whose_commands_all_mean_one_thing_is_that_thing() {
        // Both exit and ... no: /e is only exit.
        assert_eq!(user("/e"), User::Bye);
        assert_eq!(user("/quit"), User::Bye);
        assert_eq!(user("/bye"), User::Bye);
    }

    #[test]
    fn channel_with_nothing_asks_and_with_a_word_moves() {
        assert_eq!(user("/channel"), User::Channel(None));
        assert_eq!(user("/channel 3"), User::Channel(Some("3".to_owned())));
        assert_eq!(
            user("/chan wx"),
            User::Channel(Some("wx".to_owned())),
            "a channel may be named as well as numbered"
        );
    }

    #[test]
    fn a_message_is_a_name_and_the_rest_of_the_line() {
        assert_eq!(
            user("/msg N7LEM how copy?"),
            User::Message { who: "N7LEM".to_owned(), text: "how copy?".to_owned() }
        );
        assert_eq!(
            user("/write N7LEM how copy?"),
            User::Message { who: "N7LEM".to_owned(), text: "how copy?".to_owned() },
            "write is msg"
        );
    }

    #[test]
    fn a_host_line_needs_the_two_bytes_no_terminal_sends() {
        assert_eq!(
            host(&line("HOST kz2x 1.0")),
            Some(Host::Hello { name: "kz2x".to_owned(), revision: "1.0".to_owned() })
        );
        assert_eq!(host(b"/HOST kz2x 1.0"), None, "a user typing /HOST is not another host");
    }

    #[test]
    fn a_user_line_says_which_channel_they_left_and_joined() {
        assert_eq!(
            host(&line("USER n7lem kz2x 1700000000 0 3")),
            Some(Host::User {
                user: "n7lem".to_owned(),
                host: "kz2x".to_owned(),
                timestamp: 1_700_000_000,
                from: 0,
                to: 3
            })
        );
    }

    #[test]
    fn a_channel_message_keeps_the_whole_of_what_was_said() {
        assert_eq!(
            host(&line("CMSG n7lem 3 hello everyone, how copy?")),
            Some(Host::Channel {
                user: "n7lem".to_owned(),
                channel: 3,
                text: "hello everyone, how copy?".to_owned()
            })
        );
    }

    #[test]
    fn a_personal_message_keeps_the_whole_of_what_was_said() {
        assert_eq!(
            host(&line("UMSG n7lem vk2dot are you there?")),
            Some(Host::Personal {
                from: "n7lem".to_owned(),
                to: "vk2dot".to_owned(),
                text: "are you there?".to_owned()
            })
        );
    }

    #[test]
    fn a_ping_is_answered_with_a_pong() {
        assert_eq!(host(&line("PING")), Some(Host::Ping));
        assert_eq!(Host::Pong.encode(), line("PONG -1\r"), "the mark is bytes, not text");
    }

    #[test]
    fn what_is_written_is_what_is_read() {
        let sent = [
            Host::Hello { name: "kz2x".to_owned(), revision: "1.0".to_owned() },
            Host::User {
                user: "n7lem".to_owned(),
                host: "kz2x".to_owned(),
                timestamp: 17,
                from: 0,
                to: 3,
            },
            Host::Channel { user: "n7lem".to_owned(), channel: 3, text: "hello".to_owned() },
            Host::Personal { from: "a".to_owned(), to: "b".to_owned(), text: "hi".to_owned() },
            Host::Invite { from: "a".to_owned(), to: "b".to_owned(), channel: 9 },
            Host::Loop { host: "kz2x".to_owned() },
            Host::Ping,
        ];
        for message in sent {
            let written = message.encode();
            assert_eq!(host(&written), Some(message.clone()), "{written:?} did not read back");
        }
    }

    #[test]
    fn a_name_longer_than_the_wire_holds_is_cut() {
        assert_eq!(named("ABCDEFGHIJKLMNOP"), "ABCDEFGHIJ");
    }
}
