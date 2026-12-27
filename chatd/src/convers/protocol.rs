// SPDX-License-Identifier: ISC

//! The commands that CONVERS hosts send each other.
//!
//! Design: [convers](/docs/chatd/design/convers.md)
//!
//! A host command is a line beginning with `/`, then `0xFF 0x80`, then a
//! four-letter verb.  Those two bytes distinguish a host command from a
//! user typing `/who`, because no terminal sends them.

use winnow::ascii::multispace0;
use winnow::combinator::{opt, preceded};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{one_of, rest, take_till};

use chatd_client::convers::{Channel, Name};

/// The two bytes that mark a line as a host's, not a user's.
pub(crate) const MARK: [u8; 2] = [0xFF, 0x80];

const NO_DATA: &str = "@";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Joined(Channel),
    Left(Channel),
    Moved { from: Channel, to: Channel },
}

impl Change {
    fn read(from: Option<Channel>, to: Option<Channel>) -> Option<Self> {
        match (from, to) {
            (None, Some(to)) => Some(Self::Joined(to)),
            (Some(from), None) => Some(Self::Left(from)),
            (Some(from), Some(to)) => Some(Self::Moved { from, to }),
            (None, None) => None,
        }
    }
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Joined(to) => write!(f, "-1 {to}"),
            Self::Left(from) => write!(f, "{from} -1"),
            Self::Moved { from, to } => write!(f, "{from} {to}"),
        }
    }
}

/// A command that one host sends another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// The greeting: who the peer is.  Only the name is required.
    Hello {
        name: Name,
        revision: String,
    },
    /// A user appeared, moved, or left.  `change` says which.
    User {
        user: Name,
        host: Name,
        timestamp: u64,
        change: Change,
    },
    /// What a user said to everyone on a channel.
    Channel {
        user: Name,
        channel: Channel,
        text: String,
    },
    /// What a user said to one other user.
    Personal {
        from: Name,
        to: Name,
        text: String,
    },
    /// A user's personal data, for `/who` elsewhere.
    Data {
        user: Name,
        host: Name,
        text: String,
    },
    /// An invitation to a channel.
    Invite {
        from: Name,
        to: Name,
        channel: Channel,
    },
    /// A host that sees its own name in one has found a cycle.
    Loop {
        host: Name,
        looped: Name,
        via: Name,
    },
    /// Asked, and answered with `Pong`.
    Ping,
    Pong,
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

fn after_mark(line: &[u8]) -> Option<&[u8]> {
    line.strip_prefix(b"/")?.strip_prefix(&MARK[..])
}

/// Parse a line another host sent, if it is a host command.
pub fn host(line: &[u8]) -> Option<Host> {
    let rest = after_mark(line)?;
    let text = String::from_utf8_lossy(rest);
    let text = text.trim_end_matches(['\r', '\n']);
    let (verb, tail) = split_first(text);
    let tail = tail.unwrap_or_default();
    let mut field = tail.split_whitespace();
    let word = |f: &mut std::str::SplitWhitespace<'_>| f.next().unwrap_or_default().to_owned();

    Some(match verb.to_ascii_lowercase().as_str() {
        "host" => Host::Hello { name: next_name(&mut field)?, revision: word(&mut field) },
        "user" => {
            let user = next_name(&mut field)?;
            let host = next_name(&mut field)?;
            let timestamp = field.next().and_then(|t| t.parse().ok()).unwrap_or(0);
            let mut channel = || field.next().and_then(|c| c.parse().ok());
            let (from, to) = (channel(), channel());
            Host::User { user, host, timestamp, change: Change::read(from, to)? }
        }
        "cmsg" => {
            let user = next_name(&mut field)?;
            let channel = field.next().and_then(|c| c.parse().ok()).unwrap_or_default();
            Host::Channel { user, channel, text: after(tail, 2).to_owned() }
        }
        "umsg" => Host::Personal {
            from: next_name(&mut field)?,
            to: next_name(&mut field)?,
            text: after(tail, 2).to_owned(),
        },
        "udat" => Host::Data {
            user: next_name(&mut field)?,
            host: next_name(&mut field)?,
            text: data_from_wire(after(tail, 2)).to_owned(),
        },
        "invi" => Host::Invite {
            from: next_name(&mut field)?,
            to: next_name(&mut field)?,
            channel: field.next().and_then(|c| c.parse().ok()).unwrap_or_default(),
        },
        "loop" => Host::Loop {
            host: next_name(&mut field)?,
            looped: next_name(&mut field)?,
            via: next_name(&mut field)?,
        },
        "ping" => Host::Ping,
        "pong" => Host::Pong,
        _ => return None,
    })
}

fn next_name(field: &mut std::str::SplitWhitespace<'_>) -> Option<Name> {
    field.next().and_then(Name::parse)
}

fn data_from_wire(text: &str) -> &str {
    if text == NO_DATA { "" } else { text }
}

fn data_to_wire(text: &str) -> &str {
    if text.is_empty() { NO_DATA } else { text }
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

impl Host {
    /// Encode the command for the wire, including its terminator.
    ///
    /// The result is bytes because the mark, 0xFF 0x80, is not valid UTF-8
    /// and so cannot be held in a `String`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = b"/".to_vec();
        out.extend_from_slice(&MARK);
        out.extend_from_slice(self.body().as_bytes());
        // CR ends a line on the air, and it is the only terminator a
        // cooked TTY recognizes.
        out.push(b'\r');
        out
    }

    fn body(&self) -> String {
        match self {
            Self::Hello { name, revision } => format!("HOST {name} {revision}"),
            Self::User { user, host, timestamp, change } => {
                format!("USER {user} {host} {timestamp} {change}")
            }
            Self::Channel { user, channel, text } => format!("CMSG {user} {channel} {text}"),
            Self::Personal { from, to, text } => format!("UMSG {from} {to} {text}"),
            Self::Data { user, host, text } => {
                format!("UDAT {user} {host} {}", data_to_wire(text))
            }
            Self::Invite { from, to, channel } => format!("INVI {from} {to} {channel}"),
            Self::Loop { host, looped, via } => format!("LOOP {host} {looped} {via}"),
            Self::Ping => "PING".to_owned(),
            Self::Pong => "PONG -1".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod properties;

    fn called(name: &str) -> Name {
        Name::parse(name).unwrap()
    }

    fn line(text: impl AsRef<[u8]>) -> Vec<u8> {
        let mut out = b"/".to_vec();
        out.extend_from_slice(&MARK);
        out.extend_from_slice(text.as_ref());
        out
    }

    #[test]
    fn a_host_line_needs_the_two_bytes_no_terminal_sends() {
        assert_eq!(
            host(&line("HOST kz2x 1.0")),
            Some(Host::Hello { name: called("kz2x"), revision: "1.0".into() })
        );
        assert_eq!(host(b"/HOST kz2x 1.0"), None, "a user typing /HOST is not another host");
    }

    #[test]
    fn a_user_line_says_which_channel_they_left_and_joined() {
        assert_eq!(
            host(&line("USER n7lem kz2x 1700000000 0 3")),
            Some(Host::User {
                user: called("n7lem"),
                host: called("kz2x"),
                timestamp: 1_700_000_000,
                change: Change::Moved { from: Channel(0), to: Channel(3) },
            })
        );
        assert_eq!(
            host(&line("USER n7lem kz2x 1700000000 -1 3")).map(|h| h.encode()),
            Some(line("USER n7lem kz2x 1700000000 -1 3\r")),
            "joined from nowhere"
        );
        assert_eq!(
            host(&line("USER n7lem kz2x 1700000000 -1 -1")),
            None,
            "went nowhere from nowhere"
        );
    }

    #[test]
    fn a_channel_message_keeps_the_whole_of_what_was_said() {
        assert_eq!(
            host(&line("CMSG n7lem 3 hello everyone, how copy?")),
            Some(Host::Channel {
                user: called("n7lem"),
                channel: Channel(3),
                text: "hello everyone, how copy?".into()
            })
        );
    }

    #[test]
    fn a_personal_message_keeps_the_whole_of_what_was_said() {
        assert_eq!(
            host(&line("UMSG n7lem vk2dot are you there?")),
            Some(Host::Personal {
                from: called("n7lem"),
                to: called("vk2dot"),
                text: "are you there?".into()
            })
        );
    }

    #[test]
    fn a_name_and_what_is_said_are_read_and_written_as_their_octets() {
        let sent = line(b"CMSG Andr\xE9 3 Tr\xE8s  bien\x85\r");
        let read = Host::Channel {
            user: Name::parse(b"Andr\xE9").unwrap(),
            channel: Channel(3),
            text: b"Tr\xE8s  bien\x85".into(),
        };
        assert_eq!(host(&sent), Some(read.clone()));
        assert_eq!(read.encode(), sent);
    }

    #[test]
    fn personal_data_of_nothing_is_an_at_sign() {
        let none =
            Host::Data { user: called("n7lem"), host: called("kz2x"), text: BString::default() };
        assert_eq!(none.encode(), line("UDAT n7lem kz2x @\r"));
        assert_eq!(host(&line("UDAT n7lem kz2x @\r")), Some(none));
    }

    #[test]
    fn a_ping_is_answered_with_a_pong() {
        assert_eq!(host(&line("PING")), Some(Host::Ping));
        assert_eq!(Host::Pong.encode(), line("PONG -1\r"), "the mark is bytes, not text");
    }

    #[test]
    fn what_is_written_is_what_is_read() {
        let sent = [
            Host::Hello { name: called("kz2x"), revision: "1.0".into() },
            Host::User {
                user: called("n7lem"),
                host: called("kz2x"),
                timestamp: 17,
                change: Change::Moved { from: Channel(0), to: Channel(3) },
            },
            Host::User {
                user: called("n7lem"),
                host: called("kz2x"),
                timestamp: 17,
                change: Change::Joined(Channel(0)),
            },
            Host::User {
                user: called("n7lem"),
                host: called("kz2x"),
                timestamp: 17,
                change: Change::Left(Channel(3)),
            },
            Host::Channel { user: called("n7lem"), channel: Channel(3), text: "hello".into() },
            Host::Personal { from: called("a"), to: called("b"), text: "hi".into() },
            Host::Invite { from: called("a"), to: called("b"), channel: Channel(9) },
            Host::Loop { host: called("kz2x"), looped: called("k0far"), via: called("vk2dot") },
            Host::Ping,
        ];
        for message in sent {
            let written = message.encode();
            assert_eq!(host(&written), Some(message.clone()), "{written:?} did not read back");
        }
    }

    #[test]
    fn a_host_line_without_a_name_it_needs_is_not_a_command() {
        assert_eq!(host(&line("HOST")), None);
        assert_eq!(host(&line("USER n7lem")), None);
        assert_eq!(host(&line("CMSG")), None);
        assert_eq!(host(&line("UMSG n7lem")), None);
        assert_eq!(host(&line("UDAT n7lem")), None);
        assert_eq!(host(&line("INVI n7lem")), None);
    }
}
