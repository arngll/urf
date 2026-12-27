// SPDX-License-Identifier: ISC

use std::fmt;
use std::num::{NonZeroU32, ParseIntError};
use std::str::FromStr;

use bstr::{BStr, BString, ByteSlice};
use serde::{Deserialize, Serialize};
use urf::station::Callsign;

use super::{Destination, Header, NotAList, Originator, Recipient};
use crate::octets;

mod made;

pub use made::{MadeArea, NotMakeable};

const SENT: &str = "SENT";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Number(NonZeroU32);

impl Number {
    pub const FIRST: Self = Self(NonZeroU32::MIN);

    pub fn new(number: u32) -> Option<Self> {
        NonZeroU32::new(number).map(Self)
    }

    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

impl From<Number> for NonZeroU32 {
    fn from(number: Number) -> Self {
        number.0
    }
}

impl From<NonZeroU32> for Number {
    fn from(number: NonZeroU32) -> Self {
        Self(number)
    }
}

impl FromStr for Number {
    type Err = ParseIntError;

    fn from_str(text: &str) -> Result<Self, ParseIntError> {
        text.parse().map(Self)
    }
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    first: Number,
    last: Number,
}

impl Span {
    pub fn new(first: Number, last: Number) -> Option<Self> {
        (first <= last).then_some(Self { first, last })
    }

    pub const fn first(self) -> Number {
        self.first
    }

    pub const fn last(self) -> Number {
        self.last
    }

    pub fn contains(self, number: Number) -> bool {
        (self.first..=self.last).contains(&number)
    }

    fn follows(self, number: Number) -> bool {
        self.last.0.checked_add(1) == Some(number.0)
    }
}

impl From<Number> for Span {
    fn from(number: Number) -> Self {
        Self { first: number, last: number }
    }
}

impl FromStr for Span {
    type Err = NotAList;

    fn from_str(text: &str) -> Result<Self, NotAList> {
        let (first, last) = text.split_once('-').unwrap_or((text, text));
        let number = |text: &str| text.trim().parse::<Number>().ok();
        number(first)
            .zip(number(last))
            .and_then(|(first, last)| Self::new(first, last))
            .ok_or_else(|| NotAList(text.to_owned()))
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.first == self.last {
            write!(f, "{}", self.first)
        } else {
            write!(f, "{}-{}", self.first, self.last)
        }
    }
}

fn write_spans(f: &mut fmt::Formatter<'_>, spans: &[Span]) -> fmt::Result {
    for (i, span) in spans.iter().enumerate() {
        if i > 0 {
            f.write_str(",")?;
        }
        write!(f, "{span}")?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not the name of an area")]
pub struct NotAnArea(pub BString);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Level(BString);

impl Level {
    fn new(text: &[u8]) -> Option<Self> {
        let text = text.trim_ascii();
        let named = !text.is_empty() && !text.contains(&b'/');
        named.then(|| Self(text.to_ascii_uppercase().into()))
    }

    fn of(user: &Callsign) -> Self {
        Self(user.as_str().into())
    }

    fn sent() -> Self {
        Self(SENT.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Area {
    top: Level,
    under: Vec<Level>,
}

impl Area {
    pub fn parse(text: impl AsRef<[u8]>) -> Result<Self, NotAnArea> {
        let text = text.as_ref();
        let path = text.trim_ascii();
        let mut levels =
            path.strip_prefix(b"/").unwrap_or(path).split(|octet| *octet == b'/').map(Level::new);
        let top = levels.next().flatten();
        let under = levels.collect::<Option<Vec<Level>>>();
        match (top, under) {
            (Some(top), Some(under)) => Ok(Self { top, under }),
            _ => Err(NotAnArea(text.into())),
        }
    }

    pub fn path(&self) -> BString {
        self.levels().flat_map(|name| [&b"/"[..], &**name]).collect::<Vec<_>>().concat().into()
    }

    pub fn of_user(user: &Callsign) -> Self {
        Self { top: Level::of(user), under: Vec::new() }
    }

    pub fn sent_by(user: &Callsign) -> Self {
        Self { top: Level::of(user), under: vec![Level::sent()] }
    }

    pub fn addressed_to(to: &Recipient) -> Option<Self> {
        Some(Self { top: Level::new(to)?, under: Vec::new() })
    }

    pub fn levels(&self) -> impl Iterator<Item = &BStr> {
        std::iter::once(&self.top).chain(&self.under).map(|Level(name)| name.as_bstr())
    }

    pub fn owner(&self) -> Option<&BStr> {
        (!self.under.is_empty()).then_some(self.top.0.as_bstr())
    }

    pub fn user(&self) -> Option<Callsign> {
        octets::parse(&self.top.0)
    }

    pub fn above(&self) -> Option<Self> {
        let (_, under) = self.under.split_last()?;
        Some(Self { top: self.top.clone(), under: under.to_vec() })
    }

    pub fn is_of(&self, user: &Callsign) -> bool {
        self.top.0 == user.as_str()
    }

    pub fn open_to(&self, user: Option<&Callsign>) -> bool {
        match self.owner() {
            Some(owner) => user.is_some_and(|user| owner == user.as_str()),
            None => true,
        }
    }
}

impl FromStr for Area {
    type Err = NotAnArea;

    fn from_str(text: &str) -> Result<Self, NotAnArea> {
        Self::parse(text)
    }
}

impl fmt::Display for Area {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&octets::lossy(&self.path()))
    }
}

pub fn areas_of(from: &Originator, dst: &Destination) -> Vec<Area> {
    let addressed = match dst {
        Destination::Station { to, .. } => Area::addressed_to(to),
        Destination::Email(_) => None,
    };
    let sent = Level::new(&from.to_bstring()).map(|top| Area { top, under: vec![Level::sent()] });
    addressed.into_iter().chain(sent).collect()
}

pub fn is_addressable(dst: &Destination) -> bool {
    match dst {
        Destination::Station { to, .. } => !to.is(SENT) && Area::addressed_to(to).is_some(),
        Destination::Email(_) => true,
    }
}

pub fn is_deliverable(from: &Originator, dst: &Destination) -> bool {
    let is_a_sender = match from {
        Originator::Station(sender) => Level::new(sender).is_some(),
        Originator::Email(_) => true,
    };
    is_a_sender && is_addressable(dst) && !areas_of(from, dst).is_empty()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypedArea {
    OwnSent,
    Named(Area),
}

impl TypedArea {
    pub fn of(&self, user: &Callsign) -> Area {
        match self {
            Self::OwnSent => Area::sent_by(user),
            Self::Named(area) => area.clone(),
        }
    }
}

impl FromStr for TypedArea {
    type Err = NotAnArea;

    fn from_str(text: &str) -> Result<Self, NotAnArea> {
        if text.trim().eq_ignore_ascii_case(SENT) {
            Ok(Self::OwnSent)
        } else {
            text.parse().map(Self::Named)
        }
    }
}

impl fmt::Display for TypedArea {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OwnSent => f.pad(SENT),
            Self::Named(area) => fmt::Display::fmt(area, f),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not the name of a message")]
pub struct NotAName(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct Name {
    pub area: Area,
    pub number: Number,
}

impl Name {
    pub fn to_bstring(&self) -> BString {
        [&self.area.path()[..], b"/", self.number.to_string().as_bytes()].concat().into()
    }
}

impl FromStr for Name {
    type Err = NotAName;

    fn from_str(text: &str) -> Result<Self, NotAName> {
        let read = || {
            let (area, number) = text.rsplit_once('/')?;
            Some(Self { area: area.parse().ok()?, number: number.parse().ok()? })
        };
        read().ok_or_else(|| NotAName(text.to_owned()))
    }
}

impl TryFrom<String> for Name {
    type Error = NotAName;

    fn try_from(text: String) -> Result<Self, NotAName> {
        text.parse()
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.area, self.number)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: Name,
    pub header: Header,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Numbered {
    pub area: Area,
    pub spans: Vec<Span>,
}

impl From<Name> for Numbered {
    fn from(Name { area, number }: Name) -> Self {
        Self { area, spans: vec![number.into()] }
    }
}

impl fmt::Display for Numbered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/", self.area)?;
        write_spans(f, &self.spans)
    }
}

pub fn numbers_of(entries: &[Entry]) -> Vec<Numbered> {
    let mut areas: Vec<Numbered> = Vec::new();
    for Name { area, number } in entries.iter().map(|entry| entry.name.clone()) {
        let Some(numbered) = areas.iter_mut().find(|numbered| numbered.area == area) else {
            areas.push(Name { area, number }.into());
            continue;
        };
        match numbered.spans.last_mut() {
            Some(span) if span.follows(number) => span.last = number,
            _ => numbered.spans.push(number.into()),
        }
    }
    areas
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Numbers {
    area: Option<TypedArea>,
    spans: Vec<Span>,
}

impl Numbers {
    pub fn placed(&self, current: &Area, user: &Callsign) -> Numbered {
        let area = match &self.area {
            Some(area) => area.of(user),
            None => current.clone(),
        };
        Numbered { area, spans: self.spans.clone() }
    }
}

impl From<Number> for Numbers {
    fn from(number: Number) -> Self {
        Self { area: None, spans: vec![number.into()] }
    }
}

impl FromStr for Numbers {
    type Err = NotAList;

    fn from_str(text: &str) -> Result<Self, NotAList> {
        let bad = || NotAList(text.to_owned());
        let not_a_word = |c: char| c.is_whitespace() || c == ',';
        let (area, spans) = match text.rsplit_once('/') {
            Some((area, _)) if area.trim().contains(not_a_word) => return Err(bad()),
            Some((area, spans)) => (Some(area.parse().map_err(|_| bad())?), spans),
            None => (None, text),
        };
        let spans = spans
            .split(',')
            .map(str::parse::<Span>)
            .collect::<Result<_, _>>()
            .map_err(|_| bad())?;
        Ok(Self { area, spans })
    }
}

impl fmt::Display for Numbers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(area) = &self.area {
            write!(f, "{area}/")?;
        }
        write_spans(f, &self.spans)
    }
}

pub(super) fn write_numbered(f: &mut fmt::Formatter<'_>, areas: &[Numbered]) -> fmt::Result {
    for (i, numbered) in areas.iter().enumerate() {
        if i > 0 {
            f.write_str(" ")?;
        }
        write!(f, "{numbered}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::message::testing::{NOW, area, entry, header, name, originator, recipient, station};
    use crate::message::{Destination, Selection, Type};
    use urf::station::testing::who;

    fn number(n: u32) -> Number {
        Number::new(n).unwrap()
    }

    fn span(first: u32, last: u32) -> Span {
        Span::new(number(first), number(last)).unwrap()
    }

    fn numbered(name: &str, spans: &[(u32, u32)]) -> Numbered {
        Numbered {
            area: area(name),
            spans: spans.iter().map(|&(first, last)| span(first, last)).collect(),
        }
    }

    fn placed(text: &str, current: &str) -> Selection {
        let numbers = Numbers::parse(text).unwrap();
        Selection::Numbered(vec![numbers.placed(&area(current), &who("N7LEM"))])
    }

    #[test]
    fn a_number_starts_at_one() {
        assert_eq!(Number::new(0), None);
        assert_eq!(number(1), Number::FIRST);
        assert_eq!(number(42).get(), 42);
        assert_eq!(number(42).to_string(), "42");
        assert_eq!("42".parse(), Ok(number(42)));
        assert!("0".parse::<Number>().is_err());
    }

    #[test]
    fn a_range_runs_from_its_first_number_to_one_no_lower() {
        assert_eq!(Span::new(number(5), number(2)), None);
        assert_eq!(Span::new(number(2), number(2)), Some(Span::from(number(2))));
        assert_eq!((span(2, 5).first(), span(2, 5).last()), (number(2), number(5)));
        assert!(!span(2, 5).contains(number(1)));
        assert!(span(2, 5).contains(number(2)));
        assert!(span(2, 5).contains(number(5)));
        assert!(!span(2, 5).contains(number(6)));
    }

    #[test]
    fn an_area_is_named_by_its_path_from_the_root() {
        for (text, path) in [
            ("wx", "/WX"),
            ("/wx", "/WX"),
            ("n7lem/Sent", "/N7LEM/SENT"),
            ("/N7LEM/SENT", "/N7LEM/SENT"),
            (" /wx/ne/ma ", "/WX/NE/MA"),
            ("N7LEM.SENT", "/N7LEM.SENT"),
        ] {
            assert_eq!(text.parse::<Area>().unwrap().to_string(), path, "{text}");
        }
        assert_eq!("wx".parse::<Area>(), "/WX".parse::<Area>());
        assert_eq!(format!("{:<6}|", area("WX")), "/WX   |");
    }

    #[test]
    fn an_area_has_at_least_one_level_and_none_that_is_empty() {
        for bad in ["", " ", "/", "//", "//WX", "WX/", "/WX/", "N7LEM//SENT", "N7LEM/ /SENT"] {
            assert_eq!(bad.parse::<Area>(), Err(NotAnArea(bad.into())), "{bad:?}");
        }
        let refused = "WX/".parse::<Area>().unwrap_err();
        assert_eq!(refused.to_string(), "\"WX/\" is not the name of an area");
    }

    #[test]
    fn an_areas_levels_are_the_names_in_its_path_from_the_root_down() {
        let levels = |name: &str| area(name).levels().map(BStr::to_owned).collect::<Vec<_>>();
        assert_eq!(levels("/wx"), ["WX"]);
        assert_eq!(levels("/N7LEM/SENT"), ["N7LEM", "SENT"]);
        assert_eq!(levels("/WX/NE/MA"), ["WX", "NE", "MA"]);
    }

    #[test]
    fn a_users_own_area_is_their_callsign_and_their_sent_area_is_under_it() {
        assert_eq!(Area::of_user(&who("n7lem")).to_string(), "/N7LEM");
        assert_eq!(Area::sent_by(&who("n7lem")).to_string(), "/N7LEM/SENT");
        assert_eq!(Area::of_user(&who("N7LEM")), area("/N7LEM"));
        assert_eq!(Area::sent_by(&who("N7LEM")), area("/N7LEM/SENT"));
    }

    #[test]
    fn an_addressees_area_is_the_one_level_that_names_them() {
        assert_eq!(Area::addressed_to(&recipient("wx")), Some(area("/WX")));
        assert_eq!(Area::addressed_to(&recipient("N7LEM/SENT")), None);
        assert_eq!(Area::addressed_to(&recipient("/WX")), None);
    }

    #[test]
    fn an_area_keeps_an_octet_that_is_not_ascii_and_folds_only_ascii_letters() {
        let area = Area::addressed_to(&recipient(b"m\xFCller")).unwrap();
        assert_eq!(area.path(), b"/M\xFCLLER");
        assert_eq!(Area::parse(b"m\xFCller"), Ok(area.clone()));
        assert_ne!(Area::parse(b"m\xDCller"), Ok(area.clone()));
        assert_eq!(area.levels().collect::<Vec<_>>(), [BStr::new(b"M\xFCLLER")]);
        assert_eq!(area.user(), None);
        assert_eq!(area.to_string(), "/M\u{fffd}LLER");
    }

    #[test]
    fn sent_alone_is_the_typing_users_sent_area_and_any_other_name_is_from_the_root() {
        for (text, path) in [
            ("sent", "/N7LEM/SENT"),
            (" SENT ", "/N7LEM/SENT"),
            ("/SENT", "/SENT"),
            ("SENT/SENT", "/SENT/SENT"),
            ("KZ2X/SENT", "/KZ2X/SENT"),
            ("/kz2x/sent", "/KZ2X/SENT"),
            ("wx", "/WX"),
            ("/wx", "/WX"),
        ] {
            let typed = TypedArea::parse(text).unwrap();
            assert_eq!(typed.of(&who("N7LEM")).to_string(), path, "{text}");
        }
        assert_eq!(TypedArea::parse("WX/"), Err(NotAnArea("WX/".into())));
    }

    #[test]
    fn an_area_of_more_than_one_level_belongs_to_the_user_its_first_level_names() {
        assert_eq!(area("/N7LEM").owner(), None);
        assert_eq!(area("/WX").owner(), None);
        assert_eq!(area("/N7LEM/SENT").owner(), Some("N7LEM".into()));
        assert_eq!(area("/N7LEM/SAVED/2026").owner(), Some("N7LEM".into()));
    }

    #[test]
    fn an_area_that_belongs_to_a_user_is_open_to_them_and_any_other_area_to_everyone() {
        for owned in ["/N7LEM/SENT", "/N7LEM/SAVED/2026"] {
            assert!(area(owned).open_to(Some(&who("N7LEM"))), "{owned}");
            assert!(!area(owned).open_to(Some(&who("KZ2X"))), "{owned}");
            assert!(!area(owned).open_to(None), "{owned}");
        }
        for open in ["/N7LEM", "/WX"] {
            assert!(area(open).open_to(Some(&who("KZ2X"))), "{open}");
            assert!(area(open).open_to(None), "{open}");
        }
    }

    #[test]
    fn a_message_may_not_be_addressed_to_sent_or_to_a_name_that_is_not_one_level() {
        for (to, addressable) in [
            ("SENT", false),
            ("sent", false),
            ("N7LEM/SENT", false),
            ("/WX", false),
            ("WX/NE", false),
            ("N7LEM.SENT", true),
            ("SENTRY", true),
            ("WX", true),
        ] {
            assert_eq!(is_addressable(&station(to, "")), addressable, "{to}");
        }
        assert!(is_addressable(&Destination::Email("a/b@c.sent".parse().unwrap())));
    }

    #[test]
    fn a_message_is_in_the_area_it_is_addressed_to_and_in_its_senders_sent_area() {
        let places = |to: &str| -> Vec<String> {
            let areas = areas_of(&originator("N7LEM"), &station(to, "W1AW"));
            areas.iter().map(ToString::to_string).collect()
        };
        assert_eq!(places("K1ABC"), ["/K1ABC", "/N7LEM/SENT"]);
        assert_eq!(places("WX"), ["/WX", "/N7LEM/SENT"]);
        assert_eq!(places("N7LEM"), ["/N7LEM", "/N7LEM/SENT"]);
    }

    #[test]
    fn a_message_to_the_internet_is_in_its_senders_sent_area_only() {
        let to = Destination::Email("john@example.com".parse().unwrap());
        assert_eq!(areas_of(&originator("N7LEM"), &to), [area("/N7LEM/SENT")]);
    }

    #[test]
    fn a_name_that_is_not_one_level_gives_a_message_no_place() {
        assert_eq!(areas_of(&originator("N7LEM"), &station("WX/NE", "")), [area("/N7LEM/SENT")]);
        assert_eq!(areas_of(&originator("W1AW/4"), &station("WX", "")), [area("/WX")]);
    }

    #[test]
    fn a_message_whose_sender_has_a_slash_in_the_name_is_not_deliverable() {
        let to_ann = Destination::Email("ann@example.org".parse().unwrap());
        assert!(!is_deliverable(&originator("W1AW/4"), &to_ann));
        assert!(!is_deliverable(&originator("W1AW/4"), &station("K1ABC", "")));
        assert!(is_deliverable(&originator("W1AW"), &to_ann));
        assert!(is_deliverable(&originator("W1AW"), &station("K1ABC", "")));
    }

    #[test]
    fn an_email_sender_may_have_a_slash_but_not_when_the_message_would_be_in_no_area() {
        let slashed = originator("SMTP:a/b@example.com");
        let to_ann = Destination::Email("ann@example.org".parse().unwrap());
        assert!(is_deliverable(&slashed, &station("K1ABC", "")));
        assert!(!is_deliverable(&slashed, &to_ann));
    }

    #[test]
    fn a_message_to_what_is_not_an_addressee_is_not_deliverable() {
        assert!(!is_deliverable(&originator("W1AW"), &station("WX/NE", "")));
    }

    #[test]
    fn a_name_is_the_path_of_an_area_and_then_a_number() {
        assert_eq!(name("N7LEM/SENT/3").to_string(), "/N7LEM/SENT/3");
        assert_eq!(name("/KZ2X/3").to_string(), "/KZ2X/3");
    }

    #[test]
    fn a_name_is_read_with_or_without_the_slash_that_begins_it() {
        assert_eq!("/N7LEM/SENT/3".parse(), Ok(name("/N7LEM/SENT/3")));
        assert_eq!("n7lem/sent/3".parse(), Ok(name("/N7LEM/SENT/3")));
        assert_eq!("WX/3".parse(), Ok(name("/WX/3")));
    }

    #[test]
    fn what_is_not_an_area_and_a_number_is_no_messages_name() {
        for bad in ["", "3", "/3", "WX", "WX/", "WX/0", "WX/x", "WX/1-3", "WX//3", "/N7LEM/SENT"] {
            assert_eq!(bad.parse::<Name>(), Err(NotAName(bad.to_owned())), "{bad:?}");
        }
        let refused = "WX/0".parse::<Name>().unwrap_err();
        assert_eq!(refused.to_string(), "\"WX/0\" is not the name of a message");
    }

    #[test]
    fn numbers_are_of_the_current_area_unless_they_name_another() {
        let of = |name, spans: &[_]| Selection::Numbered(vec![numbered(name, spans)]);
        assert_eq!(placed("3", "AX25"), of("AX25", &[(3, 3)]));
        assert_eq!(placed("1-5", "AX25"), of("AX25", &[(1, 5)]));
        assert_eq!(placed("1,3, 7-9", "AX25"), of("AX25", &[(1, 1), (3, 3), (7, 9)]));
        assert_eq!(placed("wx/3", "AX25"), of("WX", &[(3, 3)]));
        assert_eq!(placed("WX/1-5,8", "AX25"), of("WX", &[(1, 5), (8, 8)]));
        assert_eq!(placed("/WX/3", "AX25"), of("WX", &[(3, 3)]));
        assert_eq!(placed("SENT/1-5", "AX25"), of("N7LEM/SENT", &[(1, 5)]));
        assert_eq!(placed("KZ2X/SENT/3", "AX25"), of("KZ2X/SENT", &[(3, 3)]));
        assert_eq!(placed("/N7LEM/SENT/3", "AX25"), of("N7LEM/SENT", &[(3, 3)]));
        assert_eq!(placed("1-4000000000", "WX"), of("WX", &[(1, 4_000_000_000)]));
        assert_eq!(
            Numbers::parse(b"j\xD6rg/3").unwrap().placed(&area("WX"), &who("N7LEM")),
            Numbered { area: area(b"J\xD6RG"), spans: vec![span(3, 3)] }
        );
        assert_eq!(Numbers::parse(b"\xE8/3").unwrap().to_bstring(), b"/\xE8/3");
        assert_eq!(Numbers::parse(b"3\xE8"), Err(NotAList(b"3\xE8".into())));
    }

    #[test]
    fn what_is_not_numbers_is_refused() {
        for bad in [
            "",
            "0",
            "x",
            "5-2",
            "1-",
            "-3",
            "1,,2",
            "0-3",
            "[new]",
            "WX/",
            "/3",
            "//3",
            "WX/0",
            "WX/x",
            "WX//3",
            "1,WX/3",
            "W X/3",
            "WX",
            "/N7LEM/SENT",
        ] {
            assert_eq!(
                Numbers::parse(bad).unwrap_err().to_string(),
                format!("{bad:?} is not a message list")
            );
        }
    }

    #[test]
    fn a_selection_of_numbers_is_written_as_it_would_be_typed() {
        assert_eq!(Numbers::from(number(3)).to_bstring(), "3");
        assert_eq!(Numbers::parse("wx/1-3,7").unwrap().to_bstring(), "/WX/1-3,7");
        assert_eq!(Numbers::parse("sent/1-3").unwrap().to_bstring(), "SENT/1-3");
        assert_eq!(placed("1-3,7,9-10", "WX").to_bstring(), "/WX/1-3,7,9-10");
        assert_eq!(placed("42", "N7LEM").to_bstring(), "/N7LEM/42");
        assert_eq!(Selection::Area(area("WX")).to_bstring(), "[within /WX]");
        assert_eq!(Selection::Area(area("N7LEM/SENT")).to_bstring(), "[within /N7LEM/SENT]");
    }

    #[test]
    fn a_listing_names_each_area_once_with_its_numbers_as_ranges() {
        let letter = header(1042, Type::Personal, "N7LEM", "KZ2X", "", NOW);
        let entries = ["/WX/1", "/N7LEM/SENT/4", "/WX/2", "/WX/5", "/N7LEM/SENT/3"]
            .map(|name| entry(name, letter.clone()));
        assert_eq!(
            numbers_of(&entries),
            [numbered("WX", &[(1, 2), (5, 5)]), numbered("N7LEM/SENT", &[(4, 4), (3, 3)])]
        );
        assert_eq!(Selection::Listed(entries.to_vec()).to_bstring(), "/WX/1-2,5 /N7LEM/SENT/4,3");
        assert_eq!(Selection::Listed(vec![]).to_bstring(), "");
    }

    const PATH: &str = "/?[A-Za-z0-9][A-Za-z0-9.-]{0,9}(/[A-Za-z0-9][A-Za-z0-9.-]{0,9}){0,3}";

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn numbers_read_back_as_they_are_written(
            path in PATH,
            spans in prop::collection::vec((1u32.., 0u32..1000), 1..6),
        ) {
            let spans: Vec<(u32, u32)> =
                spans.into_iter().map(|(n, more)| (n, n.saturating_add(more))).collect();
            let numbered = numbered(&path, &spans);
            let read = Numbers::parse(numbered.to_bstring()).unwrap();
            prop_assert_eq!(read.placed(&area("AX25"), &who("KZ2X")), numbered);
        }

        #[test]
        fn an_area_reads_back_as_it_is_written(path in PATH) {
            let written = area(&path);
            prop_assert_eq!(written.to_string().parse::<Area>(), Ok(written));
        }

        #[test]
        fn a_typed_area_reads_back_as_it_is_written(
            level in prop::collection::vec(prop_oneof![0x30u8..0x7f, 0x80u8..], 1..8),
            sent in any::<bool>(),
        ) {
            let typed = if sent { TypedArea::OwnSent } else { TypedArea::Named(area(&level)) };
            prop_assert_eq!(TypedArea::parse(typed.to_bstring()), Ok(typed));
        }

        #[test]
        fn an_areas_path_of_any_octets_reads_back(
            levels in prop::collection::vec(
                prop::collection::vec(prop_oneof![0x21u8..0x2f, 0x30u8..0x7f, 0x80u8..], 1..8),
                1..4,
            ),
        ) {
            let written = Area::parse(levels.join(&b'/')).unwrap();
            prop_assert_eq!(
                written.levels().collect::<Vec<_>>(),
                levels.iter().map(|level| level.to_ascii_uppercase()).collect::<Vec<_>>()
            );
            prop_assert_eq!(Area::parse(written.path()), Ok(written));
        }

        #[test]
        fn a_name_reads_back_as_it_is_written(path in PATH, n in 1u32..) {
            let written = Name { area: area(&path), number: number(n) };
            prop_assert_eq!(written.to_string().parse::<Name>(), Ok(written));
        }

        #[test]
        fn no_text_panics_the_parser(
            text in "\\PC{0,24}",
            octets in prop::collection::vec(any::<u8>(), 0..24),
        ) {
            let _ = Area::parse(&octets);
            let _ = text.parse::<Area>();
            let _ = text.parse::<Name>();
            let _ = Numbers::parse(&octets);
            let _ = TypedArea::parse(&octets);
        }
    }

    #[test]
    fn a_user_makes_an_area_under_their_own_to_any_depth() {
        for path in ["/N7LEM/SAVED", "/N7LEM/SAVED/NETS", "/N7LEM/TO-DO", "/N7LEM/Y_2026"] {
            assert_eq!(MadeArea::try_from(area(path)).unwrap().to_string(), path);
        }
    }

    #[test]
    fn no_area_is_made_that_a_message_puts_there_or_that_cannot_be_typed_in_a_list() {
        for path in [
            "/N7LEM",
            "/WX",
            "/N7LEM/SENT",
            "/N7LEM/SENT/OLD",
            "/N7LEM/SAVED/SENT",
            "/N7LEM/2026",
            "/N7LEM/7_X",
            "/N7LEM/SAVED/2026",
            "/N7LEM/TO DO",
            "/N7LEM/A,B",
            "/N7LEM/CAF\u{c9}",
            "/A@B/SAVED",
        ] {
            assert_eq!(MadeArea::try_from(area(path)), Err(NotMakeable(area(path))), "{path}");
        }
    }

    #[test]
    fn a_made_area_has_those_above_it_and_itself_from_the_top_down() {
        let nets = MadeArea::try_from(area("/N7LEM/SAVED/NETS/HF")).unwrap();
        let paths: Vec<String> = nets.with_those_above().map(|made| made.to_string()).collect();
        assert_eq!(paths, ["/N7LEM/SAVED", "/N7LEM/SAVED/NETS", "/N7LEM/SAVED/NETS/HF"]);
    }

    #[test]
    fn an_area_is_of_the_user_whose_callsign_begins_it() {
        let n7lem = who("N7LEM");
        for path in ["/N7LEM", "/N7LEM/SENT", "/N7LEM/SAVED/NETS"] {
            assert!(area(path).is_of(&n7lem), "{path}");
        }
        for path in ["/N7LE", "/N7LEMX/SENT", "/WX", "/WX/N7LEM"] {
            assert!(!area(path).is_of(&n7lem), "{path}");
        }
        assert_eq!(area("/N7LEM/SAVED").user(), Some(n7lem));
        assert_eq!(area("/A@B/SAVED").user(), None);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_message_in_an_area_that_can_be_made_can_be_typed(
            levels in proptest::collection::vec("[ -.0-~]{1,6}", 1..4),
            n in 1u32..,
        ) {
            let path = format!("/N7LEM/{}", levels.join("/"));
            let made = path.parse::<Area>().ok().and_then(|area| MadeArea::try_from(area).ok());
            if let Some(made) = made {
                let typed = Numbers::parse(format!("{made}/{n}"));
                let placed = typed.unwrap().placed(&area("WX"), &who("N7LEM"));
                let expected = Name { area: made.into(), number: number(n) };
                prop_assert_eq!(placed, Numbered::from(expected));
            }
        }

        #[test]
        fn a_made_area_reads_back_as_it_is_written(
            levels in proptest::collection::vec("[A-Za-z][A-Za-z0-9_-]{0,6}", 1..4),
        ) {
            prop_assume!(levels.iter().all(|level| !level.eq_ignore_ascii_case(SENT)));
            let path = format!("/N7LEM/{}", levels.join("/"));
            let made = MadeArea::try_from(area(&path)).unwrap();
            let read = made.to_string().parse::<Area>().map(MadeArea::try_from);
            prop_assert_eq!(read, Ok(Ok(made)));
        }

        #[test]
        fn any_area_is_one_a_user_makes_or_is_given_back_refused(
            levels in proptest::collection::vec("[ -.0-~]{1,6}", 0..4),
        ) {
            let path = format!("/N7LEM/{}", levels.join("/"));
            if let Ok(named) = path.parse::<Area>() {
                match MadeArea::try_from(named.clone()) {
                    Ok(made) => prop_assert_eq!(Area::from(made), named),
                    Err(NotMakeable(refused)) => prop_assert_eq!(refused, named),
                }
            }
        }
    }
}
