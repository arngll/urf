// SPDX-License-Identifier: ISC

use std::fmt;
use std::num::{NonZeroU32, ParseIntError};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::{Destination, Header, NotAList, Originator, Recipient, Sender};
use crate::types::station::Callsign;

const SENT: &str = "SENT";
const SENT_SUFFIX: &str = ".SENT";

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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Area {
    To(Recipient),
    Sent(Sender),
}

impl Area {
    pub fn of_user(user: &Callsign) -> Self {
        Self::To(user.as_str().into())
    }

    pub fn typed(text: &str, user: &Callsign) -> Self {
        if text.trim().eq_ignore_ascii_case(SENT) {
            Self::Sent(user.as_str().into())
        } else {
            text.into()
        }
    }

    pub fn shown_to(&self, viewer: &Callsign) -> String {
        match self {
            Self::Sent(sender) if sender.is(viewer.as_str()) => SENT.to_owned(),
            _ => self.to_string(),
        }
    }

    pub fn open_to(&self, user: &Callsign) -> bool {
        match self {
            Self::To(_) => true,
            Self::Sent(sender) => sender.is(user.as_str()),
        }
    }
}

pub fn areas_of(from: &Originator, dst: &Destination) -> Vec<Area> {
    let sent = Area::Sent(from.to_string().into());
    match dst {
        Destination::Station { to, .. } => vec![Area::To(to.clone()), sent],
        Destination::Email(_) => vec![sent],
    }
}

impl From<&str> for Area {
    fn from(text: &str) -> Self {
        let name = Recipient::from(text);
        match name.strip_suffix(SENT_SUFFIX) {
            Some(sender) => Self::Sent(sender.into()),
            None => Self::To(name),
        }
    }
}

impl fmt::Display for Area {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::To(to) => fmt::Display::fmt(to, f),
            Self::Sent(sender) => f.pad(&format!("{sender}{SENT_SUFFIX}")),
        }
    }
}

pub fn names_a_sent_area(dst: &Destination) -> bool {
    match dst {
        Destination::Station { to, .. } => to.is(SENT) || to.ends_with(SENT_SUFFIX),
        Destination::Email(_) => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Name {
    pub area: Area,
    pub number: Number,
}

impl Name {
    pub fn shown_to(&self, viewer: &Callsign) -> String {
        format!("{}/{}", self.area.shown_to(viewer), self.number)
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
    area: Option<Recipient>,
    spans: Vec<Span>,
}

impl Numbers {
    pub fn placed(&self, current: &Area, user: &Callsign) -> Numbered {
        let area = match &self.area {
            Some(area) => Area::typed(area, user),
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
        let (area, spans) = match text.rsplit_once('/') {
            Some((area, spans)) => (Some(area.trim()), spans),
            None => (None, text),
        };
        let not_a_word = |c: char| c.is_whitespace() || c == ',';
        if area.is_some_and(|area| area.is_empty() || area.contains(not_a_word)) {
            return Err(bad());
        }
        let spans = spans
            .split(',')
            .map(str::parse::<Span>)
            .collect::<Result<_, _>>()
            .map_err(|_| bad())?;
        Ok(Self { area: area.map(Recipient::from), spans })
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
    use crate::types::message::testing::{NOW, entry, header, station};
    use crate::types::message::{Destination, Selection, Type};
    use crate::types::station::testing::who;

    fn number(n: u32) -> Number {
        Number::new(n).unwrap()
    }

    fn span(first: u32, last: u32) -> Span {
        Span::new(number(first), number(last)).unwrap()
    }

    fn numbered(area: &str, spans: &[(u32, u32)]) -> Numbered {
        Numbered {
            area: area.into(),
            spans: spans.iter().map(|&(first, last)| span(first, last)).collect(),
        }
    }

    fn placed(text: &str, current: &str) -> Selection {
        let numbers = text.parse::<Numbers>().unwrap();
        Selection::Numbered(vec![numbers.placed(&current.into(), &who("N7LEM"))])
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
    fn an_area_is_whom_messages_are_to_or_what_one_user_sent() {
        assert_eq!(Area::from("wx"), Area::To("WX".into()));
        assert_eq!(Area::from("n7lem.sent"), Area::Sent("N7LEM".into()));
        assert_eq!(Area::from("SENT"), Area::To("SENT".into()));
        assert_eq!(Area::from(".SENT"), Area::Sent("".into()));
        assert_eq!(Area::To("WX".into()).to_string(), "WX");
        assert_eq!(Area::Sent("N7LEM".into()).to_string(), "N7LEM.SENT");
        assert_eq!(Area::of_user(&who("N7LEM")), Area::To("N7LEM".into()));
    }

    #[test]
    fn a_users_own_sent_area_is_sent_to_them_and_named_in_full_to_anyone_else() {
        let sent = Area::Sent("N7LEM".into());
        assert_eq!(Area::typed("sent", &who("N7LEM")), sent);
        assert_eq!(Area::typed("N7LEM.SENT", &who("KZ2X")), sent);
        assert_eq!(Area::typed("wx", &who("N7LEM")), Area::To("WX".into()));
        assert_eq!(sent.shown_to(&who("N7LEM")), "SENT");
        assert_eq!(sent.shown_to(&who("KZ2X")), "N7LEM.SENT");
        assert_eq!(Area::To("WX".into()).shown_to(&who("N7LEM")), "WX");
    }

    #[test]
    fn a_sent_area_is_open_to_its_sender_and_any_other_area_to_everyone() {
        let sent = Area::Sent("N7LEM".into());
        assert!(sent.open_to(&who("N7LEM")));
        assert!(!sent.open_to(&who("KZ2X")));
        assert!(Area::To("N7LEM".into()).open_to(&who("KZ2X")));
    }

    #[test]
    fn a_message_may_not_be_addressed_to_a_sent_area() {
        for (to, reserved) in
            [("SENT", true), ("n7lem.sent", true), ("SENTRY", false), ("WX", false)]
        {
            assert_eq!(names_a_sent_area(&station(to, "")), reserved, "{to}");
        }
        assert!(!names_a_sent_area(&Destination::Email("a@b.sent".parse().unwrap())));
    }

    #[test]
    fn a_message_is_in_the_area_it_is_addressed_to_and_in_its_senders_sent_area() {
        let sent = Area::Sent("N7LEM".into());
        let from = "N7LEM".into();
        assert_eq!(
            areas_of(&from, &station("K1ABC", "W1AW")),
            [Area::To("K1ABC".into()), sent.clone()]
        );
        assert_eq!(areas_of(&from, &station("WX", "")), [Area::To("WX".into()), sent.clone()]);
        assert_eq!(areas_of(&from, &station("N7LEM", "")), [Area::of_user(&who("N7LEM")), sent]);
    }

    #[test]
    fn a_message_to_the_internet_is_in_its_senders_sent_area_only() {
        let to = Destination::Email("john@example.com".parse().unwrap());
        assert_eq!(areas_of(&"N7LEM".into(), &to), [Area::Sent("N7LEM".into())]);
    }

    #[test]
    fn a_name_is_an_area_and_a_number_and_ones_own_sent_area_is_sent() {
        let name = Name { area: "N7LEM.SENT".into(), number: number(3) };
        assert_eq!(name.to_string(), "N7LEM.SENT/3");
        assert_eq!(name.shown_to(&who("N7LEM")), "SENT/3");
        assert_eq!(name.shown_to(&who("KZ2X")), "N7LEM.SENT/3");
        assert_eq!(Name { area: "KZ2X".into(), number: number(3) }.to_string(), "KZ2X/3");
    }

    #[test]
    fn numbers_are_of_the_current_area_unless_they_name_another() {
        let of = |area, spans: &[_]| Selection::Numbered(vec![numbered(area, spans)]);
        assert_eq!(placed("3", "AX25"), of("AX25", &[(3, 3)]));
        assert_eq!(placed("1-5", "AX25"), of("AX25", &[(1, 5)]));
        assert_eq!(placed("1,3, 7-9", "AX25"), of("AX25", &[(1, 1), (3, 3), (7, 9)]));
        assert_eq!(placed("wx/3", "AX25"), of("WX", &[(3, 3)]));
        assert_eq!(placed("WX/1-5,8", "AX25"), of("WX", &[(1, 5), (8, 8)]));
        assert_eq!(placed("SENT/3", "AX25"), of("N7LEM.SENT", &[(3, 3)]));
        assert_eq!(placed("KZ2X.SENT/3", "AX25"), of("KZ2X.SENT", &[(3, 3)]));
        assert_eq!(placed("1-4000000000", "WX"), of("WX", &[(1, 4_000_000_000)]));
    }

    #[test]
    fn what_is_not_numbers_is_refused() {
        for bad in [
            "", "0", "x", "5-2", "1-", "-3", "1,,2", "0-3", "[new]", "WX/", "/3", "WX/0", "WX/x",
            "1,WX/3", "W X/3", "WX",
        ] {
            assert_eq!(
                bad.parse::<Numbers>().unwrap_err().to_string(),
                format!("{bad} is not a message list")
            );
        }
    }

    #[test]
    fn a_selection_of_numbers_is_written_as_it_would_be_typed() {
        assert_eq!(Numbers::from(number(3)).to_string(), "3");
        assert_eq!("wx/1-3,7".parse::<Numbers>().unwrap().to_string(), "WX/1-3,7");
        assert_eq!(placed("1-3,7,9-10", "WX").to_string(), "WX/1-3,7,9-10");
        assert_eq!(placed("42", "N7LEM").to_string(), "N7LEM/42");
        assert_eq!(Selection::Area("WX".into()).to_string(), "[area WX]");
        assert_eq!(Selection::Area("N7LEM.SENT".into()).to_string(), "[area N7LEM.SENT]");
    }

    #[test]
    fn a_listing_names_each_area_once_with_its_numbers_as_ranges() {
        let letter = header(1042, Type::Personal, "N7LEM", "KZ2X", "", NOW);
        let entries = ["WX/1", "N7LEM.SENT/4", "WX/2", "WX/5", "N7LEM.SENT/3"]
            .map(|name| entry(name, letter.clone()));
        assert_eq!(
            numbers_of(&entries),
            [numbered("WX", &[(1, 2), (5, 5)]), numbered("N7LEM.SENT", &[(4, 4), (3, 3)])]
        );
        assert_eq!(Selection::Listed(entries.to_vec()).to_string(), "WX/1-2,5 N7LEM.SENT/4,3");
        assert_eq!(Selection::Listed(vec![]).to_string(), "");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn numbers_read_back_as_they_are_written(
            area in "[A-Z0-9][A-Z0-9.-]{0,9}".prop_filter("one's own", |area| area != "SENT"),
            spans in prop::collection::vec((1u32.., 0u32..1000), 1..6),
        ) {
            let spans: Vec<(u32, u32)> =
                spans.into_iter().map(|(n, more)| (n, n.saturating_add(more))).collect();
            let numbered = numbered(&area, &spans);
            let read = numbered.to_string().parse::<Numbers>().unwrap();
            prop_assert_eq!(read.placed(&"AX25".into(), &who("KZ2X")), numbered);
        }

        #[test]
        fn no_text_panics_the_parser(text in "\\PC{0,24}") {
            let _ = text.parse::<Numbers>();
        }
    }
}
