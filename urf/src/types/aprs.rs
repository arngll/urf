// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::fmt;

use super::geo::Position;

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
    #[error("position ambiguity {0} is over 4")]
    Ambiguity(u32),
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
    pub last_port: String,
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
            last_port: String::new(),
            position_history: VecDeque::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Course, Fault, Symbol};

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
