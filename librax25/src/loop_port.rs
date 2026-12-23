// SPDX-License-Identifier: ISC

use std::fmt;
use std::mem::offset_of;

use libc::{c_char, c_int, mode_t};

use crate::field::text;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

pub const AX25COMMON_SOCKET_MAX: usize = 108;
pub const AX25COMMON_GROUP_MAX: usize = 64;
pub const AX25COMMON_TCP_DEFAULT: c_int = 8200;
pub const AX25COMMON_MODE_DEFAULT: mode_t = 0o1775;
const DEFAULT_SOCKET: &[u8] = b"/var/run/ax25/sockets/ax25netd.sock";
const GREATEST_MODE: mode_t = 0o7777;

const GROUP_DEFAULT: c_int = 0;
const GROUP_NAMED: c_int = 1;
const GROUP_ALL: c_int = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) loop_socket: [c_char; AX25COMMON_SOCKET_MAX],
    pub(crate) loop_tcp_enabled: c_int,
    pub(crate) loop_tcp_port: c_int,
    pub(crate) group_mode: c_int,
    pub(crate) group_name: [c_char; AX25COMMON_GROUP_MAX],
    pub(crate) loop_mode: mode_t,
}

const _: () = {
    assert!(size_of::<Config>() == 188);
    assert!(offset_of!(Config, loop_socket) == 0);
    assert!(offset_of!(Config, loop_tcp_enabled) == 108);
    assert!(offset_of!(Config, loop_tcp_port) == 112);
    assert!(offset_of!(Config, group_mode) == 116);
    assert!(offset_of!(Config, group_name) == 120);
    assert!(offset_of!(Config, loop_mode) == 184);
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotALine {
    Directive,
    Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refused {
    pub(crate) line: usize,
    pub(crate) why: NotALine,
}

impl fmt::Display for NotALine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Directive => {
                "expected \"loop socket\", \"loop tcp\", \"loop group\" or \"loop mode\""
            }
            Self::Value => "the value is missing or is not one this directive takes",
        })
    }
}

impl Config {
    pub(crate) const DEFAULT: Self = Self {
        loop_socket: text(DEFAULT_SOCKET),
        loop_tcp_enabled: 0,
        loop_tcp_port: AX25COMMON_TCP_DEFAULT,
        group_mode: GROUP_ALL,
        group_name: [0; AX25COMMON_GROUP_MAX],
        loop_mode: AX25COMMON_MODE_DEFAULT,
    };

    pub(crate) fn read(file: &[u8]) -> Result<Self, Refused> {
        let mut config = Self::DEFAULT;
        for (index, line) in file.split(|&octet| octet == b'\n').enumerate() {
            config.set(line).map_err(|why| Refused { line: index + 1, why })?;
        }
        Ok(config)
    }

    fn set(&mut self, line: &[u8]) -> Result<(), NotALine> {
        let words = line.split(u8::is_ascii_whitespace).filter(|word| !word.is_empty());
        let words: Vec<&[u8]> = words.collect();
        match words[..] {
            [] => Ok(()),
            [first, ..] if first.starts_with(b"#") => Ok(()),
            [b"loop", b"socket", ref values @ ..] => self.set_socket(only(values)?),
            [b"loop", b"tcp", ref values @ ..] => self.set_tcp(only(values)?),
            [b"loop", b"group", ref values @ ..] => self.set_group(only(values)?),
            [b"loop", b"mode", ref values @ ..] => self.set_mode(only(values)?),
            _ => Err(NotALine::Directive),
        }
    }

    fn set_socket(&mut self, value: &[u8]) -> Result<(), NotALine> {
        self.loop_socket = match value {
            b"no" => text(b""),
            path if path.len() < AX25COMMON_SOCKET_MAX => text(path),
            _ => return Err(NotALine::Value),
        };
        Ok(())
    }

    fn set_tcp(&mut self, value: &[u8]) -> Result<(), NotALine> {
        (self.loop_tcp_enabled, self.loop_tcp_port) = match value {
            b"no" => (0, AX25COMMON_TCP_DEFAULT),
            b"yes" => (1, AX25COMMON_TCP_DEFAULT),
            port => (1, tcp_port(port).ok_or(NotALine::Value)?),
        };
        Ok(())
    }

    fn set_group(&mut self, value: &[u8]) -> Result<(), NotALine> {
        (self.group_mode, self.group_name) = match value {
            b"all" => (GROUP_ALL, text(b"")),
            b"default" => (GROUP_DEFAULT, text(b"")),
            name if name.len() < AX25COMMON_GROUP_MAX => (GROUP_NAMED, text(name)),
            _ => return Err(NotALine::Value),
        };
        Ok(())
    }

    fn set_mode(&mut self, value: &[u8]) -> Result<(), NotALine> {
        let digits = std::str::from_utf8(value).map_err(|_| NotALine::Value)?;
        self.loop_mode = mode_t::from_str_radix(digits, 8)
            .ok()
            .filter(|&mode| mode <= GREATEST_MODE)
            .ok_or(NotALine::Value)?;
        Ok(())
    }
}

fn only<'a>(values: &[&'a [u8]]) -> Result<&'a [u8], NotALine> {
    match values {
        [value] => Ok(value),
        _ => Err(NotALine::Value),
    }
}

fn tcp_port(value: &[u8]) -> Option<c_int> {
    let port: std::num::NonZeroU16 = std::str::from_utf8(value).ok()?.parse().ok()?;
    Some(c_int::from(port.get()))
}
