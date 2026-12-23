// SPDX-License-Identifier: ISC

use super::Stream;

pub(super) const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;

const ECHO: u8 = 1;
const LINEMODE: u8 = 34;
const MODE: u8 = 1;
const EDIT: u8 = 1;

pub(super) const WILL_ECHO: [u8; 3] = [IAC, WILL, ECHO];
pub(super) const WONT_ECHO: [u8; 3] = [IAC, WONT, ECHO];
pub(super) const DO_LINEMODE: [u8; 3] = [IAC, DO, LINEMODE];
const EDIT_LINES: [u8; 7] = [IAC, SB, LINEMODE, MODE, EDIT, IAC, SE];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verb {
    Will,
    Wont,
    Do,
    Dont,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Request {
    pub(super) verb: Verb,
    pub(super) option: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Heard {
    Nothing,
    Octet(u8),
    Request(Request),
}

#[derive(Default)]
pub(super) enum State {
    #[default]
    Data,
    Command,
    Option(Verb),
    Subnegotiation,
    CommandInSubnegotiation,
}

impl State {
    pub(super) fn hear(&mut self, octet: u8) -> Heard {
        let (next, heard) = match (&*self, octet) {
            (Self::Data, IAC) => (Self::Command, Heard::Nothing),
            (Self::Data, _) | (Self::Command, IAC) => (Self::Data, Heard::Octet(octet)),
            (Self::Command, WILL) => (Self::Option(Verb::Will), Heard::Nothing),
            (Self::Command, WONT) => (Self::Option(Verb::Wont), Heard::Nothing),
            (Self::Command, DO) => (Self::Option(Verb::Do), Heard::Nothing),
            (Self::Command, DONT) => (Self::Option(Verb::Dont), Heard::Nothing),
            (Self::Command, SB) => (Self::Subnegotiation, Heard::Nothing),
            (Self::Command, _) => (Self::Data, Heard::Nothing),
            (Self::Option(verb), option) => {
                (Self::Data, Heard::Request(Request { verb: *verb, option }))
            }
            (Self::Subnegotiation, IAC) => (Self::CommandInSubnegotiation, Heard::Nothing),
            (Self::CommandInSubnegotiation, SE) => (Self::Data, Heard::Nothing),
            (Self::Subnegotiation | Self::CommandInSubnegotiation, _) => {
                (Self::Subnegotiation, Heard::Nothing)
            }
        };
        *self = next;
        heard
    }
}

impl Request {
    pub(super) fn answer(self, stream: &mut Stream) -> Vec<u8> {
        match (self.verb, self.option) {
            (Verb::Will, LINEMODE) if stream.tn_linemode != 0 => EDIT_LINES.to_vec(),
            (Verb::Will, option) => vec![IAC, DONT, option],
            (Verb::Do, ECHO) if stream.tn_echo != 0 => Vec::new(),
            (Verb::Do, option) => vec![IAC, WONT, option],
            (Verb::Wont, LINEMODE) => {
                stream.tn_linemode = 0;
                Vec::new()
            }
            (Verb::Dont, ECHO) => {
                stream.tn_echo = 0;
                Vec::new()
            }
            (Verb::Wont | Verb::Dont, _) => Vec::new(),
        }
    }
}
