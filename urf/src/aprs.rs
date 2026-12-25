// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::fmt;

use bytes::Bytes;

#[cfg(feature = "full")]
pub mod client;
pub mod geo;
#[cfg(feature = "full")]
pub mod symbol;
use crate::aprs::geo::Position;

#[cfg(feature = "full")]
mod wire;

/// APRS symbol table/overlay and code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Symbol {
    /// `b'/'` for primary, `b'\\'` for secondary, or overlay char.
    table: u8,
    /// Symbol code character.
    code: u8,
}

impl Symbol {
    pub const fn try_new(table: u8, code: u8) -> Result<Self, Fault> {
        if !matches!(table, b'/' | b'\\' | b'0'..=b'9' | b'A'..=b'Z') {
            return Err(Fault::SymbolTable(table as u32));
        }
        if !matches!(code, b'!'..=b'~') {
            return Err(Fault::SymbolCode(code as u32));
        }
        Ok(Self { table, code })
    }

    pub fn table(self) -> u8 {
        self.table
    }

    pub fn code(self) -> u8 {
        self.code
    }
}

impl TryFrom<[u8; 2]> for Symbol {
    type Error = Fault;

    fn try_from([table, code]: [u8; 2]) -> Result<Self, Fault> {
        Self::try_new(table, code)
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.table as char, self.code as char)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Course(u16);

impl Course {
    pub const UNKNOWN: Self = Self(0);
    pub const NORTH: Self = Self(360);

    pub fn bearing(degrees: u16) -> Self {
        match degrees % 360 {
            0 => Self::NORTH,
            degrees => Self(degrees),
        }
    }

    pub fn degrees(self) -> u16 {
        self.0
    }
}

impl TryFrom<u32> for Course {
    type Error = Fault;

    fn try_from(degrees: u32) -> Result<Self, Fault> {
        match u16::try_from(degrees) {
            Ok(degrees @ 0..=360) => Ok(Self(degrees)),
            _ => Err(Fault::Course(degrees)),
        }
    }
}

/// Course and speed.
#[derive(Debug, Clone, PartialEq)]
pub struct CourseSpeed {
    /// Degrees 0–360.
    pub course: Course,
    /// Speed in knots.
    pub speed: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("station {id}: {fault}")]
pub struct Unreadable {
    pub id: String,
    pub fault: Fault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("symbol table {0} is not /, \\, 0-9 or A-Z")]
    SymbolTable(u32),
    #[error("symbol code {0} is not printable ASCII")]
    SymbolCode(u32),
    #[error("course {0} is over 360")]
    Course(u32),
    #[error(transparent)]
    Ambiguity(#[from] crate::aprs::geo::TooAmbiguous),
    #[error("the port heard on is no port name")]
    Port,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub call: String,
    pub repeated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Path(pub Vec<Hop>);

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let last = self.0.iter().rposition(|hop| hop.repeated);
        for (n, hop) in self.0.iter().enumerate() {
            write!(f, ",{}", hop.call)?;
            if last == Some(n) {
                f.write_str("*")?;
            }
        }
        Ok(())
    }
}

impl Path {
    fn read(hops: std::str::Split<'_, char>) -> Self {
        let mut path: Vec<Hop> = hops
            .map(|hop| match hop.strip_suffix('*') {
                Some(call) => Hop { call: call.to_owned(), repeated: true },
                None => Hop { call: hop.to_owned(), repeated: false },
            })
            .collect();
        if let Some(last) = path.iter().rposition(|hop| hop.repeated) {
            path[..last].iter_mut().for_each(|hop| hop.repeated = true);
        }
        Self(path)
    }
}

/// An APRS packet as a TNC2 line, `SRC>DST,PATH:INFO`.  The calls are
/// text: APRS-IS calls need not be AX.25 station IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tnc2 {
    pub src: String,
    pub dst: String,
    pub path: Path,
    pub info: Bytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotTnc2 {
    #[error("a server comment")]
    Comment,
    #[error("no information field")]
    NoInformation,
    #[error("no source")]
    NoSource,
    #[error("no destination")]
    NoDestination,
    #[error("a header that is not UTF-8")]
    NotText,
}

impl TryFrom<&[u8]> for Tnc2 {
    type Error = NotTnc2;

    fn try_from(line: &[u8]) -> Result<Self, NotTnc2> {
        let end = line.iter().rposition(|b| !matches!(b, b'\r' | b'\n')).map_or(0, |at| at + 1);
        let line = &line[..end];
        if line.starts_with(b"#") {
            return Err(NotTnc2::Comment);
        }
        let colon = line.iter().position(|&b| b == b':').ok_or(NotTnc2::NoInformation)?;
        let (header, info) = (&line[..colon], &line[colon + 1..]);
        let header = std::str::from_utf8(header).map_err(|_| NotTnc2::NotText)?;
        let (src, rest) = header.split_once('>').ok_or(NotTnc2::NoDestination)?;
        if src.is_empty() {
            return Err(NotTnc2::NoSource);
        }
        let mut hops = rest.split(',');
        let dst = hops.next().filter(|dst| !dst.is_empty()).ok_or(NotTnc2::NoDestination)?;
        Ok(Self {
            src: src.to_owned(),
            dst: dst.to_owned(),
            path: Path::read(hops),
            info: Bytes::copy_from_slice(info),
        })
    }
}

impl Tnc2 {
    pub fn to_bytes(&self) -> Bytes {
        let mut line = format!("{}>{}{}:", self.src, self.dst, self.path).into_bytes();
        line.extend_from_slice(&self.info);
        line.into()
    }
}

/// A tracked APRS station.
#[derive(Debug, Clone, PartialEq)]
pub struct Station {
    pub id: String,
    pub pos: Option<Position>,
    pub symbol: Option<Symbol>,
    pub course_speed: Option<CourseSpeed>,
    pub altitude: Option<f64>,
    pub last_comment: String,
    pub status: String,
    pub last_heard: u64,
    pub packet_count: u32,
    pub last_port: Option<crate::port::Name>,
    /// Position history: (timestamp, position) pairs, newest last.
    pub position_history: VecDeque<(u64, Position)>,
}

impl Station {
    pub fn new(id: &str, now: u64) -> Self {
        Self {
            id: id.to_string(),
            pos: None,
            symbol: None,
            course_speed: None,
            altitude: None,
            last_comment: String::new(),
            status: String::new(),
            last_heard: now,
            packet_count: 0,
            last_port: None,
            position_history: VecDeque::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::{Course, Fault, Hop, NotTnc2, Path, Symbol, Tnc2};

    fn hop(call: &str, repeated: bool) -> Hop {
        Hop { call: call.to_owned(), repeated }
    }

    fn read(line: &[u8]) -> Result<Tnc2, NotTnc2> {
        Tnc2::try_from(line)
    }

    #[test]
    fn a_tnc2_line_is_source_destination_path_and_information() {
        assert_eq!(
            read(b"W1AW>APRS,N7LEM-1,WIDE1*,WIDE2-1:!4200.00N/07200.00W# a:b"),
            Ok(Tnc2 {
                src: "W1AW".to_owned(),
                dst: "APRS".to_owned(),
                path: Path(vec![hop("N7LEM-1", true), hop("WIDE1", true), hop("WIDE2-1", false)]),
                info: Bytes::from_static(b"!4200.00N/07200.00W# a:b"),
            }),
            "the star marks the last hop repeated, and every hop before it was"
        );
        assert_eq!(
            read(b"W1AW>APRS:>status\r\n"),
            Ok(Tnc2 {
                src: "W1AW".to_owned(),
                dst: "APRS".to_owned(),
                path: Path::default(),
                info: Bytes::from_static(b">status"),
            })
        );
    }

    #[test]
    fn a_line_that_is_not_tnc2_is_refused() {
        assert_eq!(read(b"# aprsc 2.1.14"), Err(NotTnc2::Comment));
        assert_eq!(read(b"W1AW>APRS"), Err(NotTnc2::NoInformation));
        assert_eq!(read(b"W1AW,APRS:>x"), Err(NotTnc2::NoDestination));
        assert_eq!(read(b">APRS:>x"), Err(NotTnc2::NoSource));
        assert_eq!(read(b"W1AW>:>x"), Err(NotTnc2::NoDestination));
        assert_eq!(read(b"W1AW>APRS,\xE9:>x"), Err(NotTnc2::NotText));
    }

    #[test]
    fn the_information_field_keeps_octets_that_are_not_utf_8() {
        let line = b"W1AW>APRS,WIDE1*:>caf\xE9 \x00\xFF";
        let packet = read(line).unwrap();
        assert_eq!(packet.info, b">caf\xE9 \x00\xFF"[..]);
        assert_eq!(packet.to_bytes(), line[..]);
    }

    #[test]
    fn a_tnc2_line_shows_a_star_after_the_last_hop_repeated() {
        let line = Tnc2 {
            src: "W1AW".to_owned(),
            dst: "APRS".to_owned(),
            path: Path(vec![hop("TCPIP", true), hop("N0CALL-5", true), hop("qAR", false)]),
            info: Bytes::from_static(b":KZ2X     :hi"),
        };
        assert_eq!(line.to_bytes(), b"W1AW>APRS,TCPIP,N0CALL-5*,qAR::KZ2X     :hi"[..]);
        assert_eq!(Path(vec![hop("WIDE1-1", false)]).to_string(), ",WIDE1-1");
        assert_eq!(Path::default().to_string(), "");
    }

    mod properties {
        use proptest::prelude::*;

        use super::super::{Hop, Path, Tnc2};

        fn call() -> impl Strategy<Value = String> {
            "[A-Za-z0-9-]{1,9}"
        }

        fn octets() -> impl Strategy<Value = Vec<u8>> {
            prop::collection::vec(any::<u8>(), 0..64)
        }

        fn line() -> impl Strategy<Value = Tnc2> {
            (call(), call(), prop::collection::vec(call(), 0..8), 0..9usize, octets()).prop_map(
                |(src, dst, calls, repeated, mut info)| {
                    let repeated = repeated.min(calls.len());
                    let path = calls
                        .into_iter()
                        .enumerate()
                        .map(|(n, call)| Hop { call, repeated: n < repeated })
                        .collect();
                    while matches!(info.last(), Some(b'\r' | b'\n')) {
                        info.pop();
                    }
                    Tnc2 { src, dst, path: Path(path), info: info.into() }
                },
            )
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn a_tnc2_line_round_trips(line in line()) {
                prop_assert_eq!(Tnc2::try_from(&line.to_bytes()[..]), Ok(line));
            }

            #[test]
            fn any_text_is_a_tnc2_line_or_is_refused(text in any::<String>()) {
                let _ = Tnc2::try_from(text.as_bytes()).map(|line| line.to_bytes());
            }

            #[test]
            fn any_octets_are_a_tnc2_line_or_are_refused(octets in octets()) {
                let _ = Tnc2::try_from(&octets[..]).map(|line| line.to_bytes());
            }
        }
    }

    #[test]
    fn a_symbol_is_a_table_or_overlay_and_a_printable_code() {
        for [table, code] in [*b"/#", *b"\\n", *b"0!", *b"9~", *b"A>", *b"Z_"] {
            let symbol = Symbol::try_from([table, code]).unwrap();
            assert_eq!((symbol.table(), symbol.code()), (table, code));
        }
        assert_eq!(Symbol::try_from(*b"\\n").unwrap().to_string(), "\\n");
    }

    #[test]
    fn a_symbol_with_another_table_or_code_does_not_parse() {
        assert_eq!(Symbol::try_from(*b"a#"), Err(Fault::SymbolTable(97)));
        assert_eq!(Symbol::try_from(*b" #"), Err(Fault::SymbolTable(32)));
        assert_eq!(Symbol::try_from(*b"/ "), Err(Fault::SymbolCode(32)));
        assert_eq!(Symbol::try_from([b'/', 0x7F]), Err(Fault::SymbolCode(127)));
        assert_eq!(Symbol::try_from([b'/', 0xFF]), Err(Fault::SymbolCode(255)));
    }

    #[test]
    fn a_course_is_0_for_unknown_to_360_for_north() {
        assert_eq!(Course::try_from(0), Ok(Course::UNKNOWN));
        assert_eq!(Course::try_from(360), Ok(Course::NORTH));
        assert_eq!(Course::try_from(90).map(Course::degrees), Ok(90));
        assert_eq!(Course::UNKNOWN.degrees(), 0);
        assert_eq!(Course::NORTH.degrees(), 360);
        assert_eq!(Course::try_from(361), Err(Fault::Course(361)));
        assert_eq!(Course::try_from(65_536), Err(Fault::Course(65_536)));
    }

    #[test]
    fn a_bearing_is_a_course_with_north_at_360() {
        assert_eq!(Course::bearing(0), Course::NORTH);
        assert_eq!(Course::bearing(360), Course::NORTH);
        assert_eq!(Course::bearing(1).degrees(), 1);
        assert_eq!(Course::bearing(359).degrees(), 359);
        assert_eq!(Course::bearing(450).degrees(), 90);
    }
}
