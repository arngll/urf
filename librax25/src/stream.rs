// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;

use libc::{c_char, c_int, c_uchar};

use crate::field::{octets, text};

mod compression;
#[cfg(not(test))]
mod shell;
mod telnet;
#[cfg(test)]
mod tests;

pub const AXBUFLEN: usize = 4096;
const LONGEST_EOL: usize = 3;
const LINE_FEED: u8 = b'\n';
const RETURN: u8 = b'\r';
const NULL: u8 = 0;
pub const INTERNAL_EOL: c_int = 0o21271;

pub const EOLMODE_TEXT: c_int = 0;
pub const EOLMODE_BINARY: c_int = 1;
pub const EOLMODE_GW: c_int = 2;

#[repr(C)]
pub struct Stream {
    ifd: c_int,
    ofd: c_int,
    eol: [c_char; 4],
    eolmode: c_int,
    telnetmode: c_int,
    tn_echo: c_int,
    tn_linemode: c_int,
    size: c_int,
    paclen: c_int,
    ibuf: [c_uchar; AXBUFLEN],
    obuf: [c_uchar; AXBUFLEN],
    gbuf: [c_uchar; AXBUFLEN],
    gbuf_usage: c_int,
    iptr: c_int,
    optr: c_int,
    zptr: *mut c_void,
    next: *mut Self,
}

const _: () = {
    assert!(size_of::<Stream>() == 12352);
    assert!(offset_of!(Stream, ifd) == 0);
    assert!(offset_of!(Stream, ofd) == 4);
    assert!(offset_of!(Stream, eol) == 8);
    assert!(offset_of!(Stream, eolmode) == 12);
    assert!(offset_of!(Stream, telnetmode) == 16);
    assert!(offset_of!(Stream, tn_echo) == 20);
    assert!(offset_of!(Stream, tn_linemode) == 24);
    assert!(offset_of!(Stream, size) == 28);
    assert!(offset_of!(Stream, paclen) == 32);
    assert!(offset_of!(Stream, ibuf) == 36);
    assert!(offset_of!(Stream, obuf) == 4132);
    assert!(offset_of!(Stream, gbuf) == 8228);
    assert!(offset_of!(Stream, gbuf_usage) == 12324);
    assert!(offset_of!(Stream, iptr) == 12328);
    assert!(offset_of!(Stream, optr) == 12332);
    assert!(offset_of!(Stream, zptr) == 12336);
    assert!(offset_of!(Stream, next) == 12344);
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Character {
    Octet(u8),
    EndOfLine,
}

#[derive(Debug, Clone, Copy)]
struct Ends<'a> {
    eol: &'a [u8],
    translated: bool,
    telnet: bool,
}

#[derive(Default)]
struct Input {
    telnet: telnet::State,
    matched: usize,
    after_return: bool,
    waiting: VecDeque<Character>,
}

impl Stream {
    fn new(input: c_int, output: c_int, packet_length: c_int, eol: &[u8]) -> Option<Self> {
        if eol.is_empty() || eol.len() > LONGEST_EOL || !is_packet_length(packet_length) {
            return None;
        }
        Some(Self {
            ifd: input,
            ofd: output,
            eol: text(eol),
            eolmode: EOLMODE_TEXT,
            telnetmode: 0,
            tn_echo: 0,
            tn_linemode: 0,
            size: 0,
            paclen: packet_length,
            ibuf: [0; AXBUFLEN],
            obuf: [0; AXBUFLEN],
            gbuf: [0; AXBUFLEN],
            gbuf_usage: 0,
            iptr: 0,
            optr: 0,
            zptr: ptr::null_mut(),
            next: ptr::null_mut(),
        })
    }

    fn eol(&self) -> &[u8] {
        octets(&self.eol)
    }

    fn ends(&self) -> Ends<'_> {
        Ends {
            eol: self.eol(),
            translated: self.eolmode != EOLMODE_BINARY,
            telnet: self.telnetmode != 0,
        }
    }

    fn character(&self, value: c_int) -> Character {
        match value {
            INTERNAL_EOL => Character::EndOfLine,
            _ if value == c_int::from(LINE_FEED) && self.eolmode == EOLMODE_TEXT => {
                Character::EndOfLine
            }
            _ => Character::Octet(value as u8),
        }
    }

    fn value(&self, character: Character) -> c_int {
        match character {
            Character::Octet(octet) => c_int::from(octet),
            Character::EndOfLine if self.eolmode == EOLMODE_GW => INTERNAL_EOL,
            Character::EndOfLine => c_int::from(LINE_FEED),
        }
    }

    fn ends_line(&self, character: Character) -> bool {
        match character {
            Character::EndOfLine => true,
            Character::Octet(octet) => octet == LINE_FEED && self.eolmode != EOLMODE_GW,
        }
    }
}

impl Input {
    fn hear(&mut self, octet: u8, ends: &Ends<'_>) -> Option<telnet::Request> {
        if !ends.telnet {
            self.receive(octet, ends);
            return None;
        }
        match self.telnet.hear(octet) {
            telnet::Heard::Nothing => None,
            telnet::Heard::Octet(octet) => {
                self.receive(octet, ends);
                None
            }
            telnet::Heard::Request(request) => Some(request),
        }
    }

    fn next(&mut self) -> Option<Character> {
        self.waiting.pop_front()
    }

    fn end(&mut self, ends: &Ends<'_>) {
        let matched = std::mem::take(&mut self.matched);
        self.waiting.extend(ends.eol.iter().take(matched).copied().map(Character::Octet));
    }

    fn receive(&mut self, octet: u8, ends: &Ends<'_>) {
        let after_return = std::mem::replace(&mut self.after_return, octet == RETURN);
        if ends.telnet && after_return && octet == NULL {
            if std::mem::take(&mut self.matched) > 0 {
                self.waiting.push_back(Character::EndOfLine);
            }
            return;
        }
        if !ends.translated {
            self.end(ends);
            self.waiting.push_back(Character::Octet(octet));
            return;
        }
        if ends.eol.get(self.matched) != Some(&octet) {
            self.end(ends);
        }
        if ends.eol.get(self.matched) != Some(&octet) {
            self.waiting.push_back(Character::Octet(octet));
            return;
        }
        self.matched += 1;
        if self.matched == ends.eol.len() {
            self.matched = 0;
            self.waiting.push_back(Character::EndOfLine);
        }
    }
}

fn is_packet_length(length: c_int) -> bool {
    (1..=AXBUFLEN as c_int).contains(&length)
}
