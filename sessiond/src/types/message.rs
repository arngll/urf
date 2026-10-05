// SPDX-License-Identifier: MIT

//! Message data types.
//!
//! Provides the fundamental message types shared across the workspace:
//!
//! - [`Id`] — unique message identifier.
//! - [`Type`] — message classification (Personal, Bulletin, Traffic).
//! - [`Status`] — display status computed from boolean attributes.
//! - [`Header`] — full message metadata (without body).
//! - [`Attachment`] — file attachment descriptor.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::fmt;
use winnow::ascii::Caseless;
use winnow::error::ContextError;
use winnow::prelude::*;

use crate::types::email;
use crate::types::station;

/// Unique identifier for a message in the store.
///
/// An opaque, ordered identifier assigned sequentially by the message
/// store.  Provides ordering for pagination and equality for lookup,
/// but no arithmetic — IDs are identifiers, not numbers.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(transparent)]
pub struct Id(pub u32);

impl From<u32> for Id {
    fn from(v: u32) -> Self {
        Self(v)
    }
}

impl From<Id> for u32 {
    fn from(id: Id) -> Self {
        id.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl std::str::FromStr for Id {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u32>().map(Self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bid(String);

impl Bid {
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty() && !text.contains(char::is_whitespace)).then(|| Self(text.to_owned()))
    }

    pub(crate) fn assigned(id: Id, bbs: &station::Id) -> Self {
        Self(format!("{id}_{bbs}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for Bid {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Bid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct At(String);

impl At {
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty() && !text.contains(char::is_whitespace))
            .then(|| Self(text.to_ascii_uppercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_named(&self, name: &str) -> bool {
        self.0.eq_ignore_ascii_case(name)
    }
}

impl std::ops::Deref for At {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl From<&station::Callsign> for At {
    fn from(call: &station::Callsign) -> Self {
        Self(call.to_string())
    }
}

impl TryFrom<String> for At {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::new(&text).ok_or("invalid BBS address")
    }
}

impl From<At> for String {
    fn from(at: At) -> Self {
        at.0
    }
}

impl fmt::Display for At {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

impl Word for At {
    fn new(text: &str) -> Option<Self> {
        Self::new(text)
    }

    fn as_str(&self) -> &str {
        Self::as_str(self)
    }
}

macro_rules! written_word {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn is(&self, name: &str) -> bool {
                self.0.eq_ignore_ascii_case(name)
            }
        }

        impl From<&str> for $name {
            fn from(text: &str) -> Self {
                Self(text.trim().to_ascii_uppercase())
            }
        }

        impl From<String> for $name {
            fn from(text: String) -> Self {
                Self::from(text.as_str())
            }
        }

        impl From<&station::Id> for $name {
            fn from(id: &station::Id) -> Self {
                Self(id.to_string())
            }
        }

        impl std::ops::Deref for $name {
            type Target = str;

            fn deref(&self) -> &str {
                &self.0
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.pad(&self.0)
            }
        }
    };
}

written_word!(Recipient);
written_word!(Sender);

fn after_smtp(text: &str) -> Option<&str> {
    let mut input = text;
    let smtp: Result<&str, ContextError> = Caseless("SMTP:").parse_next(&mut input);
    smtp.ok().map(|_| input)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Originator {
    Station(Sender),
    Email(email::Address),
}

impl Default for Originator {
    fn default() -> Self {
        Self::Station(Sender::default())
    }
}

impl Originator {
    pub(crate) fn is(&self, station: &str) -> bool {
        matches!(self, Self::Station(sender) if sender.is(station))
    }
}

impl From<&str> for Originator {
    fn from(text: &str) -> Self {
        match after_smtp(text).map(str::parse) {
            Some(Ok(address)) => Self::Email(address),
            _ => Self::Station(text.into()),
        }
    }
}

impl From<String> for Originator {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<&station::Id> for Originator {
    fn from(id: &station::Id) -> Self {
        Self::Station(id.into())
    }
}

impl From<Originator> for String {
    fn from(originator: Originator) -> Self {
        originator.to_string()
    }
}

impl fmt::Display for Originator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Station(sender) => fmt::Display::fmt(sender, f),
            Self::Email(address) => f.pad(&format!("SMTP:{address}")),
        }
    }
}

impl From<&Originator> for Destination {
    fn from(originator: &Originator) -> Self {
        match originator {
            Originator::Station(sender) => Self::Station { to: sender.into(), at: None },
            Originator::Email(address) => Self::Email(address.clone()),
        }
    }
}

/// A reply goes to whoever sent the message.
impl From<&Sender> for Recipient {
    fn from(sender: &Sender) -> Self {
        Self(sender.0.clone())
    }
}

/// Parse the `@bbs` part from a "CALL@BBS" To field.
/// Returns (call, at_bbs).
pub(crate) fn parse_to_at(to: &str) -> (Recipient, Option<At>) {
    let (call, at) = to.split_once('@').unwrap_or((to, ""));
    (call.into(), At::new(at))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Columns", into = "Columns")]
pub(crate) enum Destination {
    Station { to: Recipient, at: Option<At> },
    Email(email::Address),
}

impl Default for Destination {
    fn default() -> Self {
        Self::Station { to: Recipient::default(), at: None }
    }
}

impl Destination {
    pub(crate) fn parse(text: &str) -> Result<Self, email::NotAnAddress> {
        if let Some(address) = after_smtp(text) {
            return Ok(Self::Email(address.parse()?));
        }
        let (to, at) = parse_to_at(text);
        Ok(Self::Station { to, at })
    }

    pub(crate) fn names(&self, station: &str) -> bool {
        matches!(self, Self::Station { to, .. } if to.is(station))
    }

    pub(crate) fn columns(&self) -> Columns {
        match self {
            Self::Station { to, at } => Columns {
                to: to.to_string(),
                at: at.as_ref().map_or_else(String::new, ToString::to_string),
            },
            Self::Email(address) => Columns { to: String::new(), at: address.to_string() },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Columns {
    pub to: String,
    pub at: String,
}

impl From<Columns> for Destination {
    fn from(Columns { to, at }: Columns) -> Self {
        let address = |text: &str| text.parse::<email::Address>().ok();
        match address(&at).or_else(|| address(&to)) {
            Some(address) => Self::Email(address),
            None => Self::Station { to: to.into(), at: At::new(&at) },
        }
    }
}

impl fmt::Display for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Station { to, .. } => fmt::Display::fmt(to, f),
            Self::Email(address) => write!(f, "SMTP:{address}"),
        }
    }
}

impl From<Destination> for Columns {
    fn from(dst: Destination) -> Self {
        dst.columns()
    }
}

pub trait Word: Sized {
    fn new(text: &str) -> Option<Self>;
    fn as_str(&self) -> &str;
}

impl Word for Bid {
    fn new(text: &str) -> Option<Self> {
        Self::new(text)
    }

    fn as_str(&self) -> &str {
        Self::as_str(self)
    }
}

pub mod blank_or {
    use super::Word;

    pub fn serialize<W: Word, S: serde::Serializer>(
        word: &Option<W>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(word.as_ref().map_or("", W::as_str))
    }

    pub fn deserialize<'de, W: Word, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<W>, D::Error> {
        let text: String = serde::Deserialize::deserialize(deserializer)?;
        Ok(W::new(&text))
    }
}

/// Message type: Personal, Bulletin, or Traffic.
///
/// The strum names are the B2 header spellings, where a personal
/// message is "Private".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, strum::EnumString, strum::IntoStaticStr)]
pub enum Type {
    #[default]
    #[strum(serialize = "Private")]
    Personal,
    Bulletin,
    Traffic,
}

impl Type {
    /// Single-character representation for protocol use.
    pub(crate) fn as_char(self) -> char {
        match self {
            Self::Personal => 'P',
            Self::Bulletin => 'B',
            Self::Traffic => 'T',
        }
    }

    /// Parse from a single character.
    pub(crate) fn from_char(c: char) -> Option<Self> {
        match c.to_ascii_uppercase() {
            'P' => Some(Self::Personal),
            'B' => Some(Self::Bulletin),
            'T' => Some(Self::Traffic),
            _ => None,
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.as_char(), f)
    }
}

impl Serialize for Type {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_char(self.as_char())
    }
}

impl<'de> Deserialize<'de> for Type {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let c = char::deserialize(deserializer)?;
        Self::from_char(c).ok_or_else(|| serde::de::Error::custom("invalid message type"))
    }
}

/// Message status (computed from boolean attributes, not stored).
///
/// Used for BBS protocol display and compatibility.  Priority order
/// (highest to lowest): K > H > D > F > Y > N.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    /// N — unread
    New,
    /// Y — read by recipient
    Read,
    /// F — forwarded to all destinations
    Forwarded,
    /// K — marked for deletion
    Killed,
    /// H — held by sysop
    Held,
    /// D — NTS traffic confirmed delivered to final recipient.
    Delivered,
}

impl Status {
    pub(crate) fn as_char(self) -> char {
        match self {
            Self::New => 'N',
            Self::Read => 'Y',
            Self::Forwarded => 'F',
            Self::Killed => 'K',
            Self::Held => 'H',
            Self::Delivered => 'D',
        }
    }

    pub(crate) fn from_char(c: char) -> Option<Self> {
        match c.to_ascii_uppercase() {
            'N' => Some(Self::New),
            'Y' => Some(Self::Read),
            'F' => Some(Self::Forwarded),
            'K' => Some(Self::Killed),
            'H' => Some(Self::Held),
            'D' => Some(Self::Delivered),
            _ => None,
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.as_char(), f)
    }
}

impl Serialize for Status {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_char(self.as_char())
    }
}

impl<'de> Deserialize<'de> for Status {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let c = char::deserialize(deserializer)?;
        Self::from_char(c).ok_or_else(|| serde::de::Error::custom("invalid message status"))
    }
}

/// A file attachment descriptor stored in the message header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Attachment {
    /// File name.
    pub name: String,
    /// MIME content type (e.g. "application/octet-stream").
    pub content_type: String,
    /// File size in bytes.
    pub size: usize,
}

/// A message header (metadata without body).
///
/// Message status is represented as independent boolean attributes rather
/// than a single overloaded character.  The display status (for BBS protocol
/// compatibility) is computed by [`Header::status()`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Header {
    pub id: Id,
    pub msg_type: Type,
    pub from: Originator,
    #[serde(flatten)]
    pub dst: Destination,
    /// Bulletin ID for dup detection; a message has one once it is
    /// proposed to a partner.
    #[serde(with = "blank_or")]
    pub bid: Option<Bid>,
    pub subject: String,
    pub body_length: usize,
    /// When the message was created.
    pub created: Timestamp,
    /// When the addressee read this message.
    pub read_at: Option<Timestamp>,
    /// When all forward queue entries were cleared.
    pub forwarded_at: Option<Timestamp>,
    /// File attachments (empty for plain messages).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,

    // -- Independent boolean attributes --
    /// Marked for deletion (reversible via unkill).
    #[serde(default)]
    pub killed: bool,
    /// Sysop hold (reversible via unhold).
    #[serde(default)]
    pub held: bool,
    /// NTS traffic confirmed delivered to final recipient.
    #[serde(default)]
    pub delivered: bool,
}

impl Header {
    pub(crate) fn category(&self) -> Option<&Recipient> {
        match &self.dst {
            Destination::Station { to, .. } if self.msg_type == Type::Bulletin => Some(to),
            _ => None,
        }
    }

    pub(crate) fn read(&self) -> bool {
        self.read_at.is_some()
    }

    pub(crate) fn readable_by(&self, operator: &station::Callsign, sysop: bool) -> bool {
        sysop
            || self.msg_type == Type::Bulletin
            || self.from.is(operator.as_str())
            || self.dst.names(operator.as_str())
    }

    /// Compute the display status from the independent boolean attributes.
    ///
    /// Priority order (highest to lowest): K > H > D > F > Y > N.
    pub(crate) fn status(&self) -> Status {
        if self.killed {
            Status::Killed
        } else if self.held {
            Status::Held
        } else if self.delivered {
            Status::Delivered
        } else if self.forwarded_at.is_some() {
            Status::Forwarded
        } else if self.read_at.is_some() {
            Status::Read
        } else {
            Status::New
        }
    }
}

/// Which messages a command means: a query the store answers when
/// the command needs the messages, so `[and [mine] [older 30]]`
/// composes and stays true as the store changes; or, once a listing
/// has been shown, those messages themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Selection {
    /// Every message the user may see.
    All,
    /// Since the last listing.
    New,
    /// Addressed to the user.
    Mine,
    /// By number: `1`, `1-5`, `1,3,7-9`.
    Ids(Vec<Id>),
    From(Sender),
    To(Recipient),
    At(At),
    /// Of one kind: personal, bulletin or traffic.
    Kind(Type),
    /// In one status, by LinBPQ's letter: N unread, Y read, F
    /// forwarded, H held, K killed, D delivered.
    Status(Status),
    /// Bulletins, of one category when given.
    Bulletins(Option<Recipient>),
    /// Older than this many days.
    OlderThan(u32),
    /// Created on or after this day.
    Since(jiff::civil::Date),
    /// The last so many of a selection.
    Last(usize, Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
    Reversed(Box<Self>),
    /// Messages a listing showed, headers and all.
    Listed(Vec<Header>),
}

impl Selection {
    pub(crate) fn killed(&self) -> bool {
        match self {
            Self::Status(Status::Killed) => true,
            Self::And(a, b) | Self::Or(a, b) => a.killed() || b.killed(),
            Self::Last(_, of) | Self::Reversed(of) => of.killed(),
            Self::Listed(headers) => headers.iter().any(|h| h.killed),
            Self::All
            | Self::New
            | Self::Mine
            | Self::Ids(_)
            | Self::From(_)
            | Self::To(_)
            | Self::At(_)
            | Self::Kind(_)
            | Self::Status(_)
            | Self::Bulletins(_)
            | Self::OlderThan(_)
            | Self::Since(_)
            | Self::Not(_) => false,
        }
    }
}

/// Why a message list literal is not one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0} is not a message list")]
pub(crate) struct NotAList(pub String);

impl std::str::FromStr for Selection {
    type Err = NotAList;

    /// Numbers and ranges, separated by commas: `1`, `1-5`, `1,3,7-9`.
    fn from_str(text: &str) -> Result<Self, NotAList> {
        let bad = || NotAList(text.to_owned());
        let mut ids = Vec::new();
        for piece in text.split(',') {
            let piece = piece.trim();
            let (lo, hi) = match piece.split_once('-') {
                Some((lo, hi)) => (lo, hi),
                None => (piece, piece),
            };
            let lo: u32 = lo.trim().parse().map_err(|_| bad())?;
            let hi: u32 = hi.trim().parse().map_err(|_| bad())?;
            if lo == 0 || hi < lo {
                return Err(bad());
            }
            ids.extend((lo..=hi).map(Id));
        }
        if ids.is_empty() {
            return Err(bad());
        }
        Ok(Self::Ids(ids))
    }
}

impl fmt::Display for Selection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => f.write_str("[all]"),
            Self::New => f.write_str("[new]"),
            Self::Mine => f.write_str("[mine]"),
            Self::Ids(ids) => f.write_str(&ranges(ids)),
            Self::From(call) => write!(f, "[from {call}]"),
            Self::To(call) => write!(f, "[to {call}]"),
            Self::At(bbs) => write!(f, "[at {bbs}]"),
            Self::Kind(kind) => write!(f, "[kind {kind}]"),
            Self::Status(status) => write!(f, "[status {status}]"),
            Self::Bulletins(None) => f.write_str("[bulletins]"),
            Self::Bulletins(Some(category)) => write!(f, "[bulletins {category}]"),
            Self::OlderThan(days) => write!(f, "[older {days}]"),
            Self::Since(date) => write!(f, "[since {}]", date.strftime("%Y%m%d")),
            Self::Last(n, of) => write!(f, "[last {n} {of}]"),
            Self::And(a, b) => write!(f, "[and {a} {b}]"),
            Self::Or(a, b) => write!(f, "[or {a} {b}]"),
            Self::Not(a) => write!(f, "[not {a}]"),
            Self::Reversed(a) => write!(f, "[reverse {a}]"),
            Self::Listed(headers) => {
                f.write_str(&ranges(&headers.iter().map(|h| h.id).collect::<Vec<_>>()))
            }
        }
    }
}

/// Ids as ranges: `1-3, 7`.
fn ranges(ids: &[Id]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut run: Option<(u32, u32)> = None;
    for id in ids {
        run = match run {
            Some((lo, hi)) if id.0 == hi + 1 => Some((lo, id.0)),
            Some((lo, hi)) => {
                out.push(if lo == hi { lo.to_string() } else { format!("{lo}-{hi}") });
                Some((id.0, id.0))
            }
            None => Some((id.0, id.0)),
        };
    }
    if let Some((lo, hi)) = run {
        out.push(if lo == hi { lo.to_string() } else { format!("{lo}-{hi}") });
    }
    out.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::who;

    fn personal(from: &str, to: &str) -> Header {
        Header {
            id: Id(1),
            msg_type: Type::Personal,
            from: from.into(),
            dst: Destination::Station { to: to.into(), at: None },
            bid: None,
            subject: String::new(),
            body_length: 0,
            created: Timestamp::UNIX_EPOCH,
            ..Default::default()
        }
    }

    #[test]
    fn a_personal_message_is_readable_by_its_sender_its_recipient_and_the_sysop() {
        let msg = personal("W1AW", "K1ABC");
        assert!(msg.readable_by(&who("w1aw"), false));
        assert!(msg.readable_by(&who("K1ABC"), false));
        assert!(msg.readable_by(&who("N7LEM"), true));
        assert!(!msg.readable_by(&who("N7LEM"), false));
    }

    #[test]
    fn a_bulletin_is_readable_by_anyone() {
        let msg = Header { msg_type: Type::Bulletin, ..personal("W1AW", "WX") };
        assert!(msg.readable_by(&who("N7LEM"), false));
    }

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    #[test]
    fn id_from_u32() {
        let id: Id = 42.into();
        assert_eq!(id.0, 42);
        assert_eq!(u32::from(id), 42);
    }

    #[test]
    fn id_display() {
        assert_eq!(Id(123).to_string(), "123");
    }

    #[test]
    fn id_parse() {
        let id: Id = "456".parse().unwrap();
        assert_eq!(id.0, 456);
        assert!("abc".parse::<Id>().is_err());
    }

    #[test]
    fn id_ordering() {
        assert!(Id(1) < Id(2));
        assert_eq!(Id(5), Id(5));
    }

    #[test]
    fn type_char_roundtrip() {
        for ty in [Type::Personal, Type::Bulletin, Type::Traffic] {
            assert_eq!(Type::from_char(ty.as_char()), Some(ty));
        }
    }

    #[test]
    fn type_from_char_case_insensitive() {
        assert_eq!(Type::from_char('p'), Some(Type::Personal));
        assert_eq!(Type::from_char('b'), Some(Type::Bulletin));
        assert_eq!(Type::from_char('t'), Some(Type::Traffic));
        assert_eq!(Type::from_char('x'), None);
    }

    #[test]
    fn type_display() {
        assert_eq!(Type::Personal.to_string(), "P");
        assert_eq!(Type::Bulletin.to_string(), "B");
        assert_eq!(Type::Traffic.to_string(), "T");
    }

    #[test]
    fn type_serde_roundtrip() {
        for ty in [Type::Personal, Type::Bulletin, Type::Traffic] {
            let json = serde_json::to_string(&ty).unwrap();
            let parsed: Type = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, ty);
        }
    }

    #[test]
    fn status_char_roundtrip() {
        for s in [
            Status::New,
            Status::Read,
            Status::Forwarded,
            Status::Killed,
            Status::Held,
            Status::Delivered,
        ] {
            assert_eq!(Status::from_char(s.as_char()), Some(s));
        }
    }

    #[test]
    fn status_from_lowercase() {
        assert_eq!(Status::from_char('n'), Some(Status::New));
        assert_eq!(Status::from_char('k'), Some(Status::Killed));
    }

    #[test]
    fn status_invalid() {
        assert_eq!(Status::from_char('Z'), None);
    }

    #[test]
    fn status_display() {
        assert_eq!(Status::New.to_string(), "N");
        assert_eq!(Status::Killed.to_string(), "K");
    }

    #[test]
    fn status_serde_roundtrip() {
        let s = Status::Forwarded;
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, "\"F\"");
        let back: Status = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn header_serde_roundtrip() {
        let hdr = Header {
            id: Id(42),
            msg_type: Type::Personal,
            from: "N7LEM".into(),
            dst: Destination::Station { to: "VK2DOT".into(), at: None },
            bid: None,
            subject: "Hello".into(),
            body_length: 12,
            created: ts(1_700_000_000),
            ..Default::default()
        };
        let json = serde_json::to_string(&hdr).unwrap();
        assert_eq!(serde_json::from_str::<Header>(&json).unwrap(), hdr);
    }

    #[test]
    fn status_priority_order() {
        let mut hdr = Header {
            id: Id(1),
            msg_type: Type::Personal,
            from: "A".into(),
            dst: Destination::Station { to: "B".into(), at: None },
            bid: None,
            subject: String::new(),
            body_length: 0,
            created: Timestamp::UNIX_EPOCH,
            ..Default::default()
        };
        assert_eq!(hdr.status(), Status::New);
        hdr.read_at = Some(ts(1_735_689_600));
        assert_eq!(hdr.status(), Status::Read);
        hdr.forwarded_at = Some(ts(1_767_225_600));
        assert_eq!(hdr.status(), Status::Forwarded);
        hdr.delivered = true;
        assert_eq!(hdr.status(), Status::Delivered);
        hdr.held = true;
        assert_eq!(hdr.status(), Status::Held);
        hdr.killed = true;
        assert_eq!(hdr.status(), Status::Killed);
    }

    #[test]
    fn attachment_serde_roundtrip() {
        let att =
            Attachment { name: "photo.jpg".into(), content_type: "image/jpeg".into(), size: 1024 };
        let json = serde_json::to_string(&att).unwrap();
        assert_eq!(serde_json::from_str::<Attachment>(&json).unwrap(), att);
    }

    #[test]
    fn header_with_attachments() {
        let hdr = Header {
            id: Id(10),
            msg_type: Type::Personal,
            from: "N7LEM".into(),
            dst: Destination::Station { to: "VK2DOT".into(), at: None },
            bid: None,
            subject: "With files".into(),
            body_length: 50,
            created: ts(1_700_000_000),
            read_at: None,
            forwarded_at: None,
            attachments: vec![
                Attachment { name: "doc.txt".into(), content_type: "text/plain".into(), size: 100 },
                Attachment { name: "pic.png".into(), content_type: "image/png".into(), size: 2048 },
            ],
            killed: false,
            held: false,
            delivered: false,
        };
        let json = serde_json::to_string(&hdr).unwrap();
        assert_eq!(serde_json::from_str::<Header>(&json).unwrap(), hdr);
    }

    #[test]
    fn header_read_and_forwarded() {
        let hdr = Header {
            id: Id(1),
            msg_type: Type::Personal,
            from: "A".into(),
            dst: Destination::Station { to: "B".into(), at: None },
            bid: None,
            subject: String::new(),
            body_length: 0,
            created: Timestamp::UNIX_EPOCH,
            read_at: Some(ts(1_735_689_600)),
            forwarded_at: Some(ts(1_735_689_600)),
            attachments: Vec::new(),
            killed: false,
            held: false,
            delivered: false,
        };
        assert!(hdr.read());
        assert!(hdr.forwarded_at.is_some());
        assert_eq!(hdr.status(), Status::Forwarded);
    }

    #[test]
    fn header_boolean_defaults() {
        let json = r#"{"id":1,"msg_type":"P","from":"N7LEM","to":"VK2DOT","at":"","bid":"","subject":"Old","body_length":5,"created":"1970-01-01T00:00:00Z","read_at":null,"forwarded_at":null}"#;
        let hdr: Header = serde_json::from_str(json).unwrap();
        assert!(hdr.attachments.is_empty());
        assert!(!hdr.read());
        assert!(!hdr.killed);
        assert!(!hdr.held);
        assert!(!hdr.delivered);
        assert_eq!(hdr.id, Id(1));
        assert_eq!(hdr.status(), Status::New);
    }

    #[test]
    fn empty_attachments_omitted() {
        let hdr = Header {
            id: Id(1),
            msg_type: Type::Personal,
            from: "A".into(),
            dst: Destination::Station { to: "B".into(), at: None },
            bid: None,
            subject: String::new(),
            body_length: 0,
            created: Timestamp::UNIX_EPOCH,
            ..Default::default()
        };
        let json = serde_json::to_string(&hdr).unwrap();
        assert!(!json.contains("attachments"));
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    #[test]
    fn a_literal_is_numbers_and_ranges() {
        let ids = |v: &[u32]| Selection::Ids(v.iter().map(|n| Id(*n)).collect());
        assert_eq!("42".parse::<Selection>().unwrap(), ids(&[42]));
        assert_eq!("1-3".parse::<Selection>().unwrap(), ids(&[1, 2, 3]));
        assert_eq!("1,3, 7-9".parse::<Selection>().unwrap(), ids(&[1, 3, 7, 8, 9]));
        for bad in ["", "0", "x", "5-2", "1-", "[new]"] {
            assert_eq!(
                bad.parse::<Selection>().unwrap_err().to_string(),
                format!("{bad} is not a message list")
            );
        }
    }

    #[test]
    fn a_selection_is_written_as_it_would_be_typed() {
        let ids = |v: &[u32]| Selection::Ids(v.iter().map(|n| Id(*n)).collect());
        assert_eq!(ids(&[1, 2, 3, 7, 9, 10]).to_string(), "1-3, 7, 9-10");
        assert_eq!(ids(&[42]).to_string(), "42");
        assert_eq!(Selection::Mine.to_string(), "[mine]");
        assert_eq!(
            Selection::And(Box::new(Selection::Mine), Box::new(Selection::OlderThan(30)))
                .to_string(),
            "[and [mine] [older 30]]"
        );
        assert_eq!(Selection::Last(20, Box::new(Selection::All)).to_string(), "[last 20 [all]]");
        assert_eq!(Selection::Bulletins(Some("WX".into())).to_string(), "[bulletins WX]");
        assert_eq!(Selection::Kind(Type::Traffic).to_string(), "[kind T]");
        assert_eq!(Selection::Status(Status::New).to_string(), "[status N]");
        assert_eq!(
            Selection::Since(jiff::civil::Date::new(2026, 9, 1).unwrap()).to_string(),
            "[since 20260901]"
        );
    }
    #[test]
    fn a_default_header_is_a_personal_message_with_nothing_filled_in() {
        let header = Header::default();
        assert_eq!(header.msg_type, Type::Personal);
        assert_eq!(header.created, Timestamp::UNIX_EPOCH);
        assert_eq!(header, Header { id: Id(0), ..Default::default() });
    }
    #[test]
    fn a_bid_is_the_partners_word_trimmed_or_nothing() {
        assert_eq!(Bid::new(" 12345_N7LEM ").as_deref(), Some("12345_N7LEM"));
        assert_eq!(Bid::new(""), None);
        assert_eq!(Bid::new("   "), None);
        assert_eq!(Bid::new("12 345"), None);
        assert_eq!(Bid::new("12345_N7LEM").unwrap().to_string(), "12345_N7LEM");
    }
    #[test]
    fn an_at_is_the_bbs_named_after_the_sign_or_nothing() {
        assert_eq!(At::new(" VK2RZA.#SYD.NSW.AUS.OC ").as_deref(), Some("VK2RZA.#SYD.NSW.AUS.OC"));
        assert_eq!(At::new(""), None);
        assert_eq!(At::new("a b"), None);
        assert_eq!(At::new("vk2rza").as_deref(), Some("VK2RZA"), "upper case, as the wire has it");
        assert!(At::new("vk2rza").unwrap().is_named("VK2RZA"));
    }
    #[test]
    fn deserializing_an_at_normalizes_the_bbs_address() {
        let at: At = serde_json::from_value(serde_json::json!(" w1aw.ct.usa.noam ")).unwrap();
        assert_eq!(at.as_str(), "W1AW.CT.USA.NOAM");
        assert_eq!(serde_json::to_value(at).unwrap(), serde_json::json!("W1AW.CT.USA.NOAM"));
    }

    #[test]
    fn deserializing_an_at_refuses_absent_or_multiword_addresses() {
        for text in ["", " ", "W1AW CT", "W1AW\tCT", "W1AW\nCT"] {
            assert_eq!(
                serde_json::from_value::<At>(serde_json::json!(text)).map_err(|e| e.to_string()),
                Err("invalid BBS address".to_owned()),
                "{text:?}"
            );
        }
    }

    proptest::proptest! {
        #[test]
        fn at_deserialization_agrees_with_construction(text in ".{0,80}") {
            let decoded = serde_json::from_value::<At>(serde_json::json!(&text)).ok();
            proptest::prop_assert_eq!(decoded, At::new(&text));
        }
    }

    #[test]
    fn a_recipient_is_the_word_written_in_upper_case_and_answers_to_any_case() {
        let to = Recipient::from(" vk2dot ");
        assert_eq!(to, "VK2DOT");
        assert!(to.is("vk2dot"));
        assert!(!to.is("VK2DO"));
        assert_eq!(to.to_string(), "VK2DOT");
    }
    #[test]
    fn a_written_word_keeps_the_width_a_column_gives_it() {
        assert_eq!(format!("{:<6}|", Recipient::from("WX")), "WX    |");
        assert_eq!(format!("{:<6}|", At::new("WW").unwrap()), "WW    |");
    }
    #[test]
    fn a_sender_is_the_word_written_in_upper_case_and_answers_to_any_case() {
        let from = Sender::from("n7lem");
        assert!(from.is("n7lem"));
        assert_eq!(format!("{from:<6}|"), "N7LEM |");
    }

    #[test]
    fn a_destination_is_an_email_address_after_smtp_and_to_at_bbs_otherwise() {
        let email = |text: &str| Destination::Email(text.parse().unwrap());
        assert_eq!(
            Destination::parse("SMTP:John.Doe@Example.com"),
            Ok(email("John.Doe@Example.com"))
        );
        assert_eq!(Destination::parse("smtp:a@b"), Ok(email("a@b")));
        assert_eq!(
            Destination::parse("user@example.com"),
            Ok(crate::test_util::station("USER", "EXAMPLE.COM"))
        );
        assert_eq!(
            Destination::parse("SMTP:nobody"),
            Err("nobody".parse::<email::Address>().unwrap_err())
        );
    }

    #[test]
    fn the_to_field_is_a_recipient_and_the_bbs_after_the_sign() {
        let at = |text: &str| At::new(text);
        let parsed = |text: &str| {
            let (call, at) = parse_to_at(text);
            (call.to_string(), at)
        };
        assert_eq!(parsed("VK2DOT"), ("VK2DOT".to_owned(), None));
        assert_eq!(
            parsed("VK2DOT@VK2RZA.#SYD.NSW.AUS.OC"),
            ("VK2DOT".to_owned(), at("VK2RZA.#SYD.NSW.AUS.OC"))
        );
        assert_eq!(
            parsed("n7lem@w1aw"),
            ("N7LEM".to_owned(), at("W1AW")),
            "upper case, as the words are"
        );
        assert_eq!(parsed(""), (String::new(), None));
        assert_eq!(parsed("@BBS"), (String::new(), at("BBS")));
    }
}
