// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::fmt;

use super::geo::Position;

mod wire;

/// APRS symbol table/overlay and code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Symbol {
    /// `b'/'` for primary, `b'\\'` for secondary, or overlay char.
    pub table: u8,
    /// Symbol code character.
    pub code: u8,
}

impl Symbol {
    pub fn new(table: u8, code: u8) -> Self {
        Self { table, code }
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.table as char, self.code as char)
    }
}

/// Course and speed.
#[derive(Debug, Clone, PartialEq)]
pub struct CourseSpeed {
    /// Degrees 0–360.
    pub course: u16,
    /// Speed in knots.
    pub speed: f64,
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
