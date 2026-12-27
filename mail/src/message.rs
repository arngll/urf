// SPDX-License-Identifier: ISC

//! Message data types.
//!
//! Provides the fundamental message types shared across the workspace:
//!
//! - [`Id`] — unique message identifier.
//! - [`Type`] — message classification (Personal, Bulletin, Traffic).
//! - [`Status`] — display status computed from boolean attributes.
//! - [`Header`] — full message metadata (without body).
//! - [`Attachment`] — file attachment descriptor.

use bstr::{BStr, BString, ByteSlice};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2_11::{Digest, Sha256};
use std::fmt;
use urf::packet::wire::Malformed;
use urf::station;
use winnow::ascii::Caseless;
use winnow::error::ContextError;
use winnow::prelude::*;

use crate::attachment;
use crate::email;
use crate::octets;

mod area;
mod subject;

pub use area::{
    Area, Entry, MadeArea, Name, NotAName, NotAnArea, NotMakeable, Number, Numbered, Numbers, Span,
    TypedArea, areas_of, is_addressable, is_deliverable, numbers_of,
};
pub use subject::Subject;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Bbs,
    Didadit,
    Fbb,
    Isp,
    Nntp,
    Smtp,
}

impl Origin {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Bbs => "BBS_",
            Self::Didadit => "DIDA",
            Self::Fbb => "FBB_",
            Self::Isp => "ISP_",
            Self::Nntp => "NNTP",
            Self::Smtp => "SMTP",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Bid(BString);

impl fmt::Debug for Bid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl Bid {
    pub const MAX_LEN: usize = 12;
    const HASH_DIGITS: usize = 8;
    const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

    pub fn new(text: impl AsRef<[u8]>) -> Option<Self> {
        octets::word(text.as_ref())
            .filter(|word| word.len() <= Self::MAX_LEN)
            .map(|word| Self(word.into()))
    }

    pub fn assigned(id: Id, bbs: &station::Id) -> Self {
        let (id, bbs) = (id.to_string(), bbs.to_string());
        Self::new(format!("{id}_{bbs}"))
            .unwrap_or_else(|| Self::hashed(Origin::Bbs, &[id.as_bytes(), bbs.as_bytes()]))
    }

    pub fn hashed(origin: Origin, parts: &[&[u8]]) -> Self {
        let mut hash = Sha256::new();
        for part in parts {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part);
        }
        let hash = hash.finalize();
        let digits =
            hash.iter().take(Self::HASH_DIGITS).map(|byte| Self::DIGITS[usize::from(byte % 32)]);
        Self(origin.prefix().bytes().chain(digits).collect::<Vec<u8>>().into())
    }

    pub fn as_bstr(&self) -> &BStr {
        self
    }
}

impl std::ops::Deref for Bid {
    type Target = BStr;

    fn deref(&self) -> &BStr {
        self.0.as_ref()
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct At(BString);

impl fmt::Debug for At {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl At {
    pub fn new(text: impl AsRef<[u8]>) -> Option<Self> {
        octets::word(text.as_ref()).map(|word| Self(word.to_ascii_uppercase().into()))
    }

    pub fn from_wire(field: &str, text: impl AsRef<[u8]>) -> Result<Self, Malformed> {
        let text = BStr::new(text.as_ref());
        Self::new(text).ok_or_else(|| Malformed::new(field, format!("{text:?} is not a BBS")))
    }

    pub fn as_bstr(&self) -> &BStr {
        self
    }

    pub fn is_named(&self, name: impl AsRef<[u8]>) -> bool {
        self.0.eq_ignore_ascii_case(name.as_ref())
    }

    pub fn is_at_bbs(&self, bbs: &station::Callsign) -> bool {
        self.0
            .split(|octet| *octet == b'.')
            .next()
            .and_then(octets::parse::<station::Id>)
            .is_some_and(|id| id.operator() == bbs)
    }
}

impl std::ops::Deref for At {
    type Target = BStr;

    fn deref(&self) -> &BStr {
        self.0.as_ref()
    }
}

impl From<&station::Callsign> for At {
    fn from(call: &station::Callsign) -> Self {
        Self(call.to_string().into())
    }
}

impl Word for At {
    fn new(text: &[u8]) -> Option<Self> {
        Self::new(text)
    }

    fn as_bstr(&self) -> &BStr {
        Self::as_bstr(self)
    }
}

macro_rules! written_word {
    ($name:ident) => {
        #[derive(Clone, PartialEq, Eq, Hash)]
        pub struct $name(BString);

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Debug::fmt(&self.0, f)
            }
        }

        impl $name {
            pub fn new(text: impl AsRef<[u8]>) -> Option<Self> {
                octets::word(text.as_ref()).map(|word| Self(word.to_ascii_uppercase().into()))
            }

            pub fn as_bstr(&self) -> &BStr {
                self
            }

            pub fn is(&self, name: impl AsRef<[u8]>) -> bool {
                self.0.eq_ignore_ascii_case(name.as_ref())
            }
        }

        impl From<&station::Id> for $name {
            fn from(id: &station::Id) -> Self {
                Self(id.to_string().into())
            }
        }

        impl From<&station::Callsign> for $name {
            fn from(call: &station::Callsign) -> Self {
                Self(call.to_string().into())
            }
        }

        impl std::ops::Deref for $name {
            type Target = BStr;

            fn deref(&self) -> &BStr {
                self.0.as_ref()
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
    };
}

written_word!(Recipient);
written_word!(Sender);

impl Recipient {
    pub fn sysop() -> Self {
        Self("SYSOP".into())
    }
}

impl Sender {
    pub fn system() -> Self {
        Self("SYSTEM".into())
    }
}

impl Word for Recipient {
    fn new(text: &[u8]) -> Option<Self> {
        Self::new(text)
    }

    fn as_bstr(&self) -> &BStr {
        Self::as_bstr(self)
    }
}

fn after_smtp(text: &[u8]) -> Option<&[u8]> {
    let mut input = text;
    let smtp: Result<&[u8], ContextError> = Caseless("SMTP:").parse_next(&mut input);
    smtp.ok().map(|_| input)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Originator {
    Station(Sender),
    Email(email::Address),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a sender")]
pub struct NotAnOriginator(BString);

impl Originator {
    pub fn parse(text: impl AsRef<[u8]>) -> Result<Self, NotAnOriginator> {
        let text = text.as_ref();
        let email = after_smtp(text).and_then(octets::parse);
        email
            .map(Self::Email)
            .or_else(|| Sender::new(text).map(Self::Station))
            .ok_or_else(|| NotAnOriginator(text.into()))
    }

    pub fn is(&self, station: impl AsRef<[u8]>) -> bool {
        matches!(self, Self::Station(sender) if sender.is(station))
    }

    pub fn to_bstring(&self) -> BString {
        match self {
            Self::Station(sender) => sender.0.clone(),
            Self::Email(address) => format!("SMTP:{address}").into(),
        }
    }
}

impl TryFrom<String> for Originator {
    type Error = NotAnOriginator;

    fn try_from(text: String) -> Result<Self, NotAnOriginator> {
        Self::parse(text)
    }
}

impl From<&station::Id> for Originator {
    fn from(id: &station::Id) -> Self {
        Self::Station(id.into())
    }
}

impl From<&station::Callsign> for Originator {
    fn from(call: &station::Callsign) -> Self {
        Self::Station(call.into())
    }
}

impl From<Originator> for String {
    fn from(originator: Originator) -> Self {
        octets::lossy(&originator.to_bstring())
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
pub fn parse_to_at(to: impl AsRef<[u8]>) -> Option<(Recipient, Option<At>)> {
    let to = to.as_ref();
    let (call, at) = to.split_once_str("@").unwrap_or((to, b""));
    Some((Recipient::new(call)?, blank_or::parse(at).ok()?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    Station { to: Recipient, at: Option<At> },
    Email(email::Address),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotADestination {
    #[error(transparent)]
    Email(#[from] email::NotAnAddress),
    #[error("{0:?} is not an addressee")]
    Station(BString),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotSendable {
    #[error("Mail goes to a callsign, and {0:?} has an SSID")]
    NotACallsign(Recipient),
    #[error("Mail cannot go to {0:?}, because no area can have that name")]
    NoArea(Recipient),
}

impl Destination {
    pub fn parse(text: impl AsRef<[u8]>) -> Result<Self, NotADestination> {
        let text = text.as_ref();
        if let Some(address) = after_smtp(text) {
            return Ok(Self::Email(email::Address::parse(address)?));
        }
        let (to, at) = parse_to_at(text).ok_or_else(|| NotADestination::Station(text.into()))?;
        Ok(Self::Station { to, at })
    }

    pub fn may_be_sent(&self, kind: Type) -> Result<(), NotSendable> {
        let Self::Station { to, .. } = self else { return Ok(()) };
        if !is_addressable(self) {
            return Err(NotSendable::NoArea(to.clone()));
        }
        match octets::parse::<station::Id>(to) {
            Some(address) if kind == Type::Personal && !to.is(address.operator().as_str()) => {
                Err(NotSendable::NotACallsign(to.clone()))
            }
            _ => Ok(()),
        }
    }

    pub fn names(&self, station: impl AsRef<[u8]>) -> bool {
        matches!(self, Self::Station { to, .. } if to.is(station))
    }

    pub fn columns(&self) -> Columns {
        match self {
            Self::Station { to, at } => Columns {
                to: to.0.clone(),
                at: at.as_ref().map_or_else(BString::default, |at| at.0.clone()),
            },
            Self::Email(address) => {
                Columns { to: BString::default(), at: address.to_string().into() }
            }
        }
    }

    pub fn to_bstring(&self) -> BString {
        match self {
            Self::Station { to, .. } => to.0.clone(),
            Self::Email(address) => format!("SMTP:{address}").into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Columns {
    pub to: BString,
    pub at: BString,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DamagedColumns {
    #[error("{0:?} is not an addressee")]
    To(BString),
    #[error("{0:?} is not a BBS")]
    At(BString),
}

impl TryFrom<Columns> for Destination {
    type Error = DamagedColumns;

    fn try_from(Columns { to, at }: Columns) -> Result<Self, DamagedColumns> {
        let address = |text: &[u8]| octets::parse::<email::Address>(text);
        if let Some(address) = address(&at).or_else(|| address(&to)) {
            return Ok(Self::Email(address));
        }
        let at = blank_or::parse(&at).map_err(|_| DamagedColumns::At(at))?;
        let to = Recipient::new(&to).ok_or(DamagedColumns::To(to))?;
        Ok(Self::Station { to, at })
    }
}

pub trait Word: Sized {
    fn new(text: &[u8]) -> Option<Self>;
    fn as_bstr(&self) -> &BStr;
}

impl Word for Bid {
    fn new(text: &[u8]) -> Option<Self> {
        Self::new(text)
    }

    fn as_bstr(&self) -> &BStr {
        Self::as_bstr(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a word")]
pub struct NotAWord(BString);

pub mod blank_or {
    use super::{NotAWord, Word};
    use crate::octets;

    pub fn parse<W: Word>(text: impl AsRef<[u8]>) -> Result<Option<W>, NotAWord> {
        let text = text.as_ref();
        if text.trim_ascii().is_empty() {
            return Ok(None);
        }
        W::new(text).map(Some).ok_or_else(|| NotAWord(text.into()))
    }

    pub fn serialize<W: Word, S: serde::Serializer>(
        word: &Option<W>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let text = word.as_ref().map(|word| octets::lossy(word.as_bstr()));
        serializer.serialize_str(text.as_deref().unwrap_or_default())
    }

    pub fn deserialize<'de, W: Word, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<W>, D::Error> {
        let text: String = serde::Deserialize::deserialize(deserializer)?;
        parse(text).map_err(serde::de::Error::custom)
    }
}

pub mod word {
    use super::{NotAWord, Word};
    use crate::octets;

    pub fn serialize<W: Word, S: serde::Serializer>(
        word: &W,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&octets::lossy(word.as_bstr()))
    }

    pub fn deserialize<'de, W: Word, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<W, D::Error> {
        let text: String = serde::Deserialize::deserialize(deserializer)?;
        W::new(text.as_bytes()).ok_or_else(|| serde::de::Error::custom(NotAWord(text.into())))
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
    pub fn as_char(self) -> char {
        match self {
            Self::Personal => 'P',
            Self::Bulletin => 'B',
            Self::Traffic => 'T',
        }
    }

    /// Parse from a single character.
    pub fn from_char(c: char) -> Option<Self> {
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
pub enum Status {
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
    /// D — NTS traffic that a handler has marked done.
    Done,
}

impl Status {
    pub fn as_char(self) -> char {
        match self {
            Self::New => 'N',
            Self::Read => 'Y',
            Self::Forwarded => 'F',
            Self::Killed => 'K',
            Self::Held => 'H',
            Self::Done => 'D',
        }
    }

    pub fn from_char(c: char) -> Option<Self> {
        match c.to_ascii_uppercase() {
            'N' => Some(Self::New),
            'Y' => Some(Self::Read),
            'F' => Some(Self::Forwarded),
            'K' => Some(Self::Killed),
            'H' => Some(Self::Held),
            'D' => Some(Self::Done),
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// File name.
    pub name: attachment::Name,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub id: Id,
    pub msg_type: Type,
    pub from: Originator,
    pub dst: Destination,
    /// Bulletin ID for dup detection.
    pub bid: Bid,
    pub subject: Subject,
    pub body_length: usize,
    /// When the message was created.
    pub created: Timestamp,
    /// When the addressee read this message.
    pub read_at: Option<Timestamp>,
    /// When all forward queue entries were cleared.
    pub forwarded_at: Option<Timestamp>,
    pub readable_at: Option<Timestamp>,
    /// File attachments (empty for plain messages).
    pub attachments: Vec<Attachment>,

    // -- Independent boolean attributes --
    /// Marked for deletion (reversible via unkill).
    pub killed: bool,
    /// NTS traffic that a handler has marked done.
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct New {
    pub msg_type: Type,
    pub from: Originator,
    pub dst: Destination,
    pub bid: Option<Bid>,
    pub subject: Subject,
    pub created: Timestamp,
    pub attachments: Vec<crate::Attachment>,
    pub held: bool,
}

impl Header {
    pub fn category(&self) -> Option<&Recipient> {
        match &self.dst {
            Destination::Station { to, .. } if self.msg_type == Type::Bulletin => Some(to),
            _ => None,
        }
    }

    pub fn read(&self) -> bool {
        self.read_at.is_some()
    }

    pub fn held(&self) -> bool {
        self.readable_at.is_none()
    }

    /// Compute the display status from the independent boolean attributes.
    ///
    /// Priority order (highest to lowest): K > H > D > F > Y > N.
    pub fn status(&self) -> Status {
        if self.killed {
            Status::Killed
        } else if self.held() {
            Status::Held
        } else if self.done {
            Status::Done
        } else if self.forwarded_at.is_some() {
            Status::Forwarded
        } else if self.read_at.is_some() {
            Status::Read
        } else {
            Status::New
        }
    }
}

/// Which messages a command acts on.  Most variants are queries that the
/// store answers when the command needs the messages, so they compose
/// (`[and [mine] [older 30]]`) and stay correct as the store changes.
/// [`Listed`](Self::Listed) is instead the messages a listing showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Every message the user may see.
    All,
    /// Not yet seen by the user.
    New,
    Sequence(sequence::Name),
    /// Addressed to the user.
    Mine,
    /// By number: `1`, `1-5`, `1,3,7-9`.
    Numbered(Vec<Numbered>),
    Serial(Id),
    Area(Area),
    From(Sender),
    To(Recipient),
    At(At),
    /// Of one kind: personal, bulletin or traffic.
    Kind(Type),
    /// In one status, by LinBPQ's letter: N unread, Y read, F
    /// forwarded, H held, K killed, D done.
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
    Listed(Vec<Entry>),
}

impl Selection {
    pub fn killed(&self) -> bool {
        match self {
            Self::Status(Status::Killed) => true,
            Self::And(a, b) | Self::Or(a, b) => a.killed() || b.killed(),
            Self::Last(_, of) | Self::Reversed(of) => of.killed(),
            Self::Listed(entries) => entries.iter().any(|entry| entry.header.killed),
            Self::All
            | Self::New
            | Self::Sequence(_)
            | Self::Mine
            | Self::Numbered(_)
            | Self::Serial(_)
            | Self::Area(_)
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
#[error("{0:?} is not a message list")]
pub struct NotAList(pub BString);

impl Selection {
    pub fn to_bstring(&self) -> BString {
        let of = |name: &str, text: &[u8]| octets::between(&format!("[{name} "), text, "]");
        let both = |name: &str, a: &Self, b: &Self| {
            of(name, &bstr::join(" ", [a.to_bstring(), b.to_bstring()]))
        };
        match self {
            Self::All => "[all]".into(),
            Self::New => "[new]".into(),
            Self::Sequence(name) => of("sequence", name.as_str().as_bytes()),
            Self::Mine => "[mine]".into(),
            Self::Numbered(areas) => area::numbered(areas),
            Self::Serial(id) => format!("#{id}").into(),
            Self::Area(area) => of("within", &area.path()),
            Self::From(call) => of("from", call),
            Self::To(call) => of("to", call),
            Self::At(bbs) => of("at", bbs),
            Self::Kind(kind) => format!("[kind {kind}]").into(),
            Self::Status(status) => format!("[status {status}]").into(),
            Self::Bulletins(None) => "[bulletins]".into(),
            Self::Bulletins(Some(category)) => of("bulletins", category),
            Self::OlderThan(days) => format!("[older {days}]").into(),
            Self::Since(date) => format!("[since {}]", date.strftime("%Y%m%d")).into(),
            Self::Last(n, last) => of(&format!("last {n}"), &last.to_bstring()),
            Self::And(a, b) => both("and", a, b),
            Self::Or(a, b) => both("or", a, b),
            Self::Not(a) => of("not", &a.to_bstring()),
            Self::Reversed(a) => of("reverse", &a.to_bstring()),
            Self::Listed(entries) => area::numbered(&numbers_of(entries)),
        }
    }
}

#[cfg(test)]
mod properties;

pub mod sequence;

#[cfg(any(test, feature = "test-util"))]
pub mod testing;

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    #[test]
    fn a_log_line_writes_mails_text_as_its_quoted_octets() {
        assert_eq!(format!("{:?}", Bid::new(b"1_M\xDCLLER").unwrap()), r#""1_M\xdcLLER""#);
        assert_eq!(format!("{:?}", At::new(b"M\xDCNCHEN").unwrap()), r#""M\xdcNCHEN""#);
        assert_eq!(format!("{:?}", Recipient::new(b"J\xD6RG").unwrap()), r#""J\xd6RG""#);
        assert_eq!(format!("{:?}", Sender::new("dl1abc").unwrap()), r#""DL1ABC""#);
        assert_eq!(format!("{:?}", Subject::from(b"Tr\xE8s \"bien\"")), r#""Tr\xe8s \"bien\"""#);
        assert_eq!(format!("{:?}", attachment::Name::from("Grüße.txt")), r#""Grüße.txt""#);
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
            Status::Done,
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
    fn status_priority_order() {
        let mut hdr = testing::header(1, Type::Personal, "A", "B", "", Timestamp::UNIX_EPOCH);
        assert_eq!(hdr.status(), Status::New);
        hdr.read_at = Some(ts(1_735_689_600));
        assert_eq!(hdr.status(), Status::Read);
        hdr.forwarded_at = Some(ts(1_767_225_600));
        assert_eq!(hdr.status(), Status::Forwarded);
        hdr.done = true;
        assert_eq!(hdr.status(), Status::Done);
        hdr.readable_at = None;
        assert_eq!(hdr.status(), Status::Held);
        hdr.killed = true;
        assert_eq!(hdr.status(), Status::Killed);
    }

    #[test]
    fn header_read_and_forwarded() {
        let mut hdr = testing::header(1, Type::Personal, "A", "B", "", Timestamp::UNIX_EPOCH);
        hdr.read_at = Some(ts(1_735_689_600));
        hdr.forwarded_at = Some(ts(1_735_689_600));
        assert!(hdr.read());
        assert!(hdr.forwarded_at.is_some());
        assert_eq!(hdr.status(), Status::Forwarded);
    }
}

#[cfg(test)]
mod selection_tests {
    use super::testing::{originator, recipient, sender};
    use super::*;

    #[test]
    fn a_selection_is_written_as_it_would_be_typed() {
        assert_eq!(Selection::Mine.to_bstring(), "[mine]");
        assert_eq!(
            Selection::And(Box::new(Selection::Mine), Box::new(Selection::OlderThan(30)))
                .to_bstring(),
            "[and [mine] [older 30]]"
        );
        assert_eq!(Selection::Last(20, Box::new(Selection::All)).to_bstring(), "[last 20 [all]]");
        assert_eq!(Selection::Bulletins(Some(recipient("WX"))).to_bstring(), "[bulletins WX]");
        assert_eq!(Selection::Kind(Type::Traffic).to_bstring(), "[kind T]");
        assert_eq!(Selection::Status(Status::New).to_bstring(), "[status N]");
        assert_eq!(
            Selection::Since(jiff::civil::Date::new(2026, 9, 1).unwrap()).to_bstring(),
            "[since 20260901]"
        );
    }
    #[test]
    fn a_bid_is_the_partners_word_trimmed_or_nothing() {
        assert_eq!(Bid::new(" 12345_N7LEM ").as_deref(), Some("12345_N7LEM".into()));
        assert_eq!(Bid::new(""), None);
        assert_eq!(Bid::new("   "), None);
        assert_eq!(Bid::new("12 345"), None);
        assert_eq!(Bid::new("12345_N7LEM").unwrap().as_bstr(), "12345_N7LEM");
    }
    #[test]
    fn a_bid_is_at_most_twelve_octets() {
        assert_eq!(Bid::new("123456_N7LEM").as_deref(), Some("123456_N7LEM".into()));
        assert_eq!(Bid::new("1234567_N7LEM"), None);
        assert_eq!(Bid::new("ÅÅÅÅÅÅ").as_deref(), Some("ÅÅÅÅÅÅ".into()));
        assert_eq!(Bid::new("ÅÅÅÅÅÅ1"), None);
    }
    #[test]
    fn an_assigned_bid_is_the_number_and_the_bbs_or_a_hash_of_them_when_that_is_too_long() {
        let bbs = |text: &str| text.parse::<station::Id>().unwrap();
        assert_eq!(Bid::assigned(Id(1234), &bbs("N7LEM-1")).as_bstr(), "1234_N7LEM-1");
        assert_eq!(Bid::assigned(Id(12345), &bbs("N7LEM-1")).as_bstr(), "BBS_ENFG8KVZ");
        assert_eq!(Bid::assigned(Id(u32::MAX), &bbs("N7LEM")).as_bstr(), "BBS_2TD6Y0AS");
    }
    #[test]
    fn a_hashed_bid_is_twelve_characters_that_depend_on_where_each_part_ends() {
        assert_eq!(Bid::hashed(Origin::Smtp, &[b"ab", b"c"]).as_bstr(), "SMTP0XMP2CYC");
        assert_eq!(Bid::hashed(Origin::Nntp, &[b"a", b"bc"]).as_bstr(), "NNTPZF1FFS71");
        assert_eq!(Bid::hashed(Origin::Isp, &[]).as_bstr(), "ISP_3G42RWWM");
    }
    #[test]
    fn an_at_is_the_bbs_named_after_the_sign_or_nothing() {
        assert_eq!(
            At::new(" VK2RZA.#SYD.NSW.AUS.OC ").as_deref(),
            Some("VK2RZA.#SYD.NSW.AUS.OC".into())
        );
        assert_eq!(At::new(""), None);
        assert_eq!(At::new("a b"), None);
        assert_eq!(
            At::new("vk2rza").as_deref(),
            Some("VK2RZA".into()),
            "upper case, as the wire has it"
        );
        assert!(At::new("vk2rza").unwrap().is_named("VK2RZA"));
    }
    #[test]
    fn a_recipient_is_the_word_written_in_upper_case_and_answers_to_any_case() {
        let to = recipient(" vk2dot ");
        assert_eq!(to, "VK2DOT");
        assert!(to.is("vk2dot"));
        assert!(!to.is("VK2DO"));
        assert_eq!(to.as_bstr(), "VK2DOT");
    }
    #[test]
    fn text_with_whitespace_or_a_control_character_in_it_is_no_word_of_any_kind() {
        for text in [
            "",
            "  ",
            "ALL\rK 1",
            "K1ABC W1AW",
            "K1\tABC",
            "K1\0ABC",
            "K1\u{1b}ABC",
            "K1\u{7}ABC",
            "K1ABC\u{7f}",
        ] {
            assert_eq!(Recipient::new(text), None, "{text:?}");
            assert_eq!(Sender::new(text), None, "{text:?}");
            assert_eq!(At::new(text), None, "{text:?}");
            assert_eq!(Bid::new(text), None, "{text:?}");
        }
    }
    #[test]
    fn a_word_keeps_an_octet_that_is_not_ascii_and_folds_only_ascii_letters() {
        assert_eq!(recipient(b"m\xFCller").as_bstr(), b"M\xFCLLER");
        assert_eq!(sender(b"m\xFCller").as_bstr(), b"M\xFCLLER");
        assert_eq!(At::new(b"m\xFCnchen").unwrap().as_bstr(), b"M\xFCNCHEN");
        assert_eq!(Bid::new(b"1_m\xFCller").unwrap().as_bstr(), b"1_m\xFCller");
        assert!(recipient(b"M\xFCLLER").is(b"m\xFCller"));
        assert!(!recipient(b"M\xFCLLER").is(b"M\xDCLLER"));
        assert_ne!(recipient(b"M\xFCLLER"), recipient(b"M\xDCLLER"));
        assert_eq!(recipient(b"\x85\xA0").as_bstr(), b"\x85\xA0");
    }
    #[test]
    fn a_destination_and_its_columns_keep_the_octets_of_their_words() {
        let dst = Destination::parse(b"m\xFCller@m\xFCnchen").unwrap();
        assert_eq!(dst, testing::station(b"M\xFCLLER", b"M\xFCNCHEN"));
        let columns = dst.columns();
        assert_eq!(columns, Columns { to: b"M\xFCLLER".into(), at: b"M\xFCNCHEN".into() });
        assert_eq!(Destination::try_from(columns), Ok(dst));
    }
    #[test]
    fn an_octet_that_is_not_utf8_is_shown_as_its_hexadecimal_digits_in_an_error() {
        assert_eq!(
            Originator::parse(b"M\xFCLLER 1").unwrap_err().to_string(),
            r#""M\xfcLLER 1" is not a sender"#
        );
    }
    #[test]
    fn a_sender_that_is_not_one_is_refused_and_not_repaired() {
        assert_eq!(
            Originator::parse("N7LEM\rK 1").unwrap_err().to_string(),
            r#""N7LEM\rK 1" is not a sender"#
        );
        assert!(Originator::parse("SMTP:john doe@example.com").is_err());
        assert_eq!(Originator::parse("").unwrap_err().to_string(), r#""" is not a sender"#);
        let read = serde_json::from_str::<Originator>(r#""N7LEM\rK 1""#);
        assert_eq!(read.unwrap_err().to_string(), r#""N7LEM\rK 1" is not a sender"#);
    }
    #[test]
    fn a_destination_with_an_addressee_that_is_not_one_is_refused_and_not_repaired() {
        for text in [
            "",
            "@W1AW",
            "ALL\rK 1",
            "K1ABC W1AW",
            "ALL\rK 1@W1AW",
            "K1ABC@W1\u{1b}AW",
            "K1ABC@W1 AW",
        ] {
            assert_eq!(
                Destination::parse(text).unwrap_err().to_string(),
                format!("{:?} is not an addressee", BStr::new(text))
            );
        }
    }
    #[test]
    fn a_sender_is_the_word_written_in_upper_case_and_answers_to_any_case() {
        let from = sender("n7lem");
        assert_eq!(from, "N7LEM");
        assert!(from.is("n7lem"));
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
            Ok(testing::station("USER", "EXAMPLE.COM"))
        );
        assert_eq!(
            Destination::parse("SMTP:nobody"),
            Err("nobody".parse::<email::Address>().unwrap_err().into())
        );
    }

    #[test]
    fn the_to_field_is_a_recipient_and_the_bbs_after_the_sign() {
        let at = |text: &str| At::new(text);
        let parsed = |text: &str| {
            let (call, at) = parse_to_at(text)?;
            Some((call, at))
        };
        assert_eq!(parsed("VK2DOT"), Some((recipient("VK2DOT"), None)));
        assert_eq!(
            parsed("VK2DOT@VK2RZA.#SYD.NSW.AUS.OC"),
            Some((recipient("VK2DOT"), at("VK2RZA.#SYD.NSW.AUS.OC")))
        );
        assert_eq!(
            parsed("n7lem@w1aw"),
            Some((recipient("N7LEM"), at("W1AW"))),
            "upper case, as the words are"
        );
        assert_eq!(parsed(""), None);
        assert_eq!(parsed("@BBS"), None);
    }

    #[test]
    fn nothing_after_the_sign_is_no_bbs_and_what_is_not_a_bbs_is_refused() {
        let k1abc = Some((recipient("K1ABC"), None));
        assert_eq!(parse_to_at("K1ABC"), k1abc);
        assert_eq!(parse_to_at("K1ABC@"), k1abc);
        assert_eq!(parse_to_at("K1ABC@ "), k1abc);
        assert_eq!(parse_to_at("K1ABC@W1\u{1b}AW"), None);
        assert_eq!(parse_to_at("K1ABC@W1 AW"), None);
    }

    #[test]
    fn a_bulletin_to_a_station_is_of_the_category_it_is_addressed_to() {
        let header = |msg_type, dst| Header {
            msg_type,
            dst,
            ..testing::header(1, Type::Personal, "N7LEM", "K1ABC", "", Timestamp::UNIX_EPOCH)
        };
        let wx = testing::station("WX", "ALLUS");
        let email = Destination::parse("SMTP:a@b").unwrap();
        assert_eq!(header(Type::Bulletin, wx.clone()).category(), Some(&recipient("WX")));
        assert_eq!(header(Type::Personal, wx).category(), None);
        assert_eq!(header(Type::Bulletin, email).category(), None);
    }

    #[test]
    fn a_message_is_read_once_its_addressee_has_read_it() {
        let mut header =
            testing::header(1, Type::Personal, "N7LEM", "W1AW", "", Timestamp::UNIX_EPOCH);
        assert!(!header.read());
        header.read_at = Some(Timestamp::UNIX_EPOCH);
        assert!(header.read());
    }

    #[test]
    fn an_at_from_the_wire_is_a_bbs_or_is_refused_with_its_field() {
        assert_eq!(At::from_wire("homebbs", "vk2rza"), Ok(At::new("VK2RZA").unwrap()));
        assert_eq!(
            At::from_wire("homebbs", " ").unwrap_err().to_string(),
            "homebbs: \" \" is not a BBS"
        );
    }

    #[test]
    fn an_at_is_named_by_its_bbs_in_any_case_and_by_no_other() {
        let at = At::new("vk2rza").unwrap();
        assert_eq!(at.as_bstr(), "VK2RZA");
        assert!(at.is_named("vk2rza"));
        assert!(!at.is_named("W1AW"));
    }

    #[test]
    fn an_at_is_at_the_bbs_whose_callsign_it_starts_with_whatever_ssid_or_area_follows() {
        let is_at_n7lem =
            |text| At::new(text).unwrap().is_at_bbs(&"N7LEM".parse::<station::Callsign>().unwrap());
        assert!(is_at_n7lem("N7LEM"));
        assert!(is_at_n7lem("n7lem-7"));
        assert!(is_at_n7lem("N7LEM.CT.USA.NOAM"));
        assert!(is_at_n7lem("N7LEM-1.NSW.AUS.OC"));
        assert!(!is_at_n7lem("N7LE"));
        assert!(!is_at_n7lem("N7LEMX"));
        assert!(!is_at_n7lem("W1AW.N7LEM.USA"));
        assert!(!is_at_n7lem("#DEUTSCH"));
        assert!(!is_at_n7lem("."));
    }

    #[test]
    fn a_selection_kills_when_some_part_of_it_names_killed_messages() {
        let killed = || Box::new(Selection::Status(Status::Killed));
        let all = || Box::new(Selection::All);
        let mut gone =
            testing::header(1, Type::Personal, "N7LEM", "W1AW", "", Timestamp::UNIX_EPOCH);
        gone.killed = true;
        let kills = [
            Selection::Status(Status::Killed),
            Selection::And(killed(), all()),
            Selection::Or(all(), killed()),
            Selection::Last(5, killed()),
            Selection::Reversed(killed()),
            Selection::Listed(vec![testing::entry("K1ABC/1", gone)]),
            Selection::All,
            Selection::Status(Status::New),
            Selection::And(all(), all()),
            Selection::Not(killed()),
            Selection::New,
            Selection::Sequence(sequence::Name::seen()),
        ]
        .map(|selection| selection.killed());
        assert_eq!(
            kills,
            [true, true, true, true, true, true, false, false, false, false, false, false]
        );
    }

    #[test]
    fn an_originator_is_written_as_a_station_or_as_smtp_and_an_address() {
        let station = Originator::from(&"N7LEM-1".parse::<station::Id>().unwrap());
        assert_eq!(station, Originator::Station(sender("N7LEM-1")));
        assert_eq!(station.to_bstring(), "N7LEM-1");
        assert_eq!(serde_json::to_string(&station).unwrap(), "\"N7LEM-1\"");
        let email: Originator = serde_json::from_str("\"smtp:John.Doe@Example.com\"").unwrap();
        assert_eq!(email, Originator::Email("John.Doe@Example.com".parse().unwrap()));
        assert_eq!(email.to_bstring(), "SMTP:John.Doe@Example.com");
        assert_eq!(serde_json::to_string(&email).unwrap(), "\"SMTP:John.Doe@Example.com\"");
    }

    #[test]
    fn a_reply_goes_to_whoever_sent_the_message() {
        assert_eq!(Recipient::from(&sender("n7lem")), "N7LEM");
        assert_eq!(Destination::from(&originator("n7lem")), testing::station("N7LEM", ""));
        assert_eq!(
            Destination::from(&originator("SMTP:a@b")),
            Destination::Email("a@b".parse().unwrap())
        );
    }

    #[test]
    fn a_destination_is_written_as_its_station_or_as_smtp_and_an_address() {
        assert_eq!(testing::station("WX", "ALLUS").to_bstring(), "WX");
        assert_eq!(Destination::parse("SMTP:a@b").unwrap().to_bstring(), "SMTP:a@b");
    }

    #[test]
    fn a_destination_is_an_address_in_either_column_or_a_station_at_a_bbs() {
        let columns =
            |to: &str, at: &str| Destination::try_from(Columns { to: to.into(), at: at.into() });
        assert_eq!(columns("WX", "ALLUS"), Ok(testing::station("WX", "ALLUS")));
        assert_eq!(columns("WX", ""), Ok(testing::station("WX", "")));
        assert_eq!(columns("", "a@b"), Ok(Destination::Email("a@b".parse().unwrap())));
        assert_eq!(columns("a@b", ""), Ok(Destination::Email("a@b".parse().unwrap())));
    }

    #[test]
    fn columns_that_are_no_destination_say_which_of_them_is_damaged() {
        let damaged = |to: &str, at: &str| {
            Destination::try_from(Columns { to: to.into(), at: at.into() }).unwrap_err()
        };
        let to = damaged("ALL\rK 1", "W1AW");
        assert_eq!(to, DamagedColumns::To("ALL\rK 1".into()));
        assert_eq!(to.to_string(), r#""ALL\rK 1" is not an addressee"#);
        let at = damaged("K1ABC", "W1\u{1b}AW");
        assert_eq!(at, DamagedColumns::At("W1\u{1b}AW".into()));
        assert_eq!(at.to_string(), r#""W1\x1bAW" is not a BBS"#);
        assert_eq!(damaged("", "a\u{1b}@b"), DamagedColumns::At("a\u{1b}@b".into()));
        assert_eq!(damaged("", ""), DamagedColumns::To(BString::default()));
    }

    #[test]
    fn a_word_that_may_be_absent_is_blank_or_a_word_and_nothing_else() {
        assert_eq!(blank_or::parse::<At>(""), Ok(None));
        assert_eq!(blank_or::parse::<At>(" "), Ok(None));
        assert_eq!(blank_or::parse("W1AW"), Ok(Some(At::new("W1AW").unwrap())));
        assert_eq!(
            blank_or::parse::<At>("W1\u{1b}AW").unwrap_err().to_string(),
            r#""W1\x1bAW" is not a word"#
        );
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Words {
        #[serde(with = "blank_or")]
        at: Option<At>,
        #[serde(with = "blank_or")]
        bid: Option<Bid>,
    }

    #[test]
    fn a_word_that_may_be_absent_is_written_blank_when_it_is() {
        let words = Words { at: At::new("VK2RZA"), bid: Bid::new("12345_N7LEM") };
        let json = r#"{"at":"VK2RZA","bid":"12345_N7LEM"}"#;
        assert_eq!(serde_json::to_string(&words).unwrap(), json);
        assert_eq!(serde_json::from_str::<Words>(json).unwrap(), words);
        let blank = r#"{"at":"","bid":""}"#;
        assert_eq!(serde_json::to_string(&Words { at: None, bid: None }).unwrap(), blank);
        assert_eq!(serde_json::from_str::<Words>(blank).unwrap(), Words { at: None, bid: None });
    }

    #[test]
    fn a_destination_has_a_to_and_an_at_column() {
        assert_eq!(
            Destination::parse("WX@ALLUS").unwrap().columns(),
            Columns { to: "WX".into(), at: "ALLUS".into() }
        );
        assert_eq!(
            Destination::parse("K1ABC").unwrap().columns(),
            Columns { to: "K1ABC".into(), at: BString::default() }
        );
        assert_eq!(
            Destination::parse("SMTP:a@b").unwrap().columns(),
            Columns { to: BString::default(), at: "a@b".into() }
        );
    }

    #[test]
    fn a_word_reads_as_its_text() {
        let to = recipient("k1abc");
        assert_eq!(&*to, "K1ABC");
        assert!(to == *"K1ABC");
        let from = sender("w1aw");
        assert_eq!(&*from, "W1AW");
        assert!(from == *"W1AW");
        let call = "N7LEM".parse::<station::Callsign>().unwrap();
        assert_eq!(At::from(&call).as_bstr(), "N7LEM");
    }

    #[test]
    fn every_selection_is_written_as_it_would_be_typed() {
        let call = "W1AW".parse::<station::Id>().unwrap();
        assert_eq!(Selection::All.to_bstring(), "[all]");
        assert_eq!(Selection::New.to_bstring(), "[new]");
        let todo = "todo".parse().unwrap();
        assert_eq!(Selection::Sequence(todo).to_bstring(), "[sequence todo]");
        assert_eq!(Selection::From(Sender::from(&call)).to_bstring(), "[from W1AW]");
        assert_eq!(Selection::To(Recipient::from(&call)).to_bstring(), "[to W1AW]");
        assert_eq!(Selection::At(At::new("ALLUS").unwrap()).to_bstring(), "[at ALLUS]");
        assert_eq!(Selection::Serial(Id(1234)).to_bstring(), "#1234");
        assert_eq!(Selection::Bulletins(None).to_bstring(), "[bulletins]");
        assert_eq!(
            Selection::Or(Box::new(Selection::New), Box::new(Selection::Mine)).to_bstring(),
            "[or [new] [mine]]"
        );
        assert_eq!(Selection::Not(Box::new(Selection::New)).to_bstring(), "[not [new]]");
        assert_eq!(Selection::Reversed(Box::new(Selection::All)).to_bstring(), "[reverse [all]]");
        assert_eq!(
            Selection::Listed(vec![testing::entry(
                "/W1AW/SENT/1",
                testing::header(1, Type::Personal, "W1AW", "K1ABC", "", Timestamp::UNIX_EPOCH)
            )])
            .to_bstring(),
            "/W1AW/SENT/1"
        );
        assert_eq!(Selection::Listed(vec![]).to_bstring(), "");
    }
}
