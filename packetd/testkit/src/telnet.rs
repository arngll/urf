// SPDX-License-Identifier: MIT

//! A telnet client for a test, keeping the whole conversation.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// A telnet client that keeps what it has read, less the IAC
/// negotiation, so a failure shows the whole conversation.
pub struct Telnet {
    stream: TcpStream,
    seen: String,
}

impl Telnet {
    /// Connect to `port`, retrying until something answers.
    pub fn connect(port: u16, timeout: Duration) -> Self {
        Self {
            stream: super::wait::connect(port, timeout),
            seen: String::new(),
        }
    }

    pub fn say(&mut self, line: &str) {
        self.stream
            .write_all(format!("{line}\r\n").as_bytes())
            .expect("write to telnet");
    }

    /// Everything read so far.
    pub fn seen(&self) -> &str {
        &self.seen
    }

    /// Read until `needle` has arrived since the last call; what
    /// arrived, as text.
    pub fn expect(&mut self, needle: &str, within: Duration) -> String {
        match self.try_expect(needle, within) {
            Ok(got) => got,
            Err(why) => panic!("{why}"),
        }
    }

    /// [`expect`](Self::expect), with the failure given back rather
    /// than raised, for a test that wants to add what it knows.
    pub fn try_expect(&mut self, needle: &str, within: Duration) -> Result<String, String> {
        let deadline = Instant::now() + within;
        let mut got = String::new();
        let mut buf = [0u8; 4096];
        loop {
            if got.contains(needle) {
                self.seen.push_str(&got);
                return Ok(got);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "no {needle:?} within {within:?}; the conversation so far:\n{}\n{got}",
                    self.seen
                ));
            }
            self.stream
                .set_read_timeout(Some(remaining.min(Duration::from_millis(500))))
                .unwrap();
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    self.seen.push_str(&got);
                    return Err(format!(
                        "telnet closed before {needle:?}; the conversation:\n{}",
                        self.seen
                    ));
                }
                Ok(n) => got.push_str(&String::from_utf8_lossy(&strip_telnet(&buf[..n]))),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(format!("telnet read: {e}")),
            }
        }
    }
}

/// The bytes less telnet's negotiations: an IAC followed by WILL,
/// WONT, DO or DONT takes an option byte; an IAC followed by another
/// IAC is one literal 0xFF; any other command is the two bytes.
pub fn strip_telnet(bytes: &[u8]) -> Vec<u8> {
    const IAC: u8 = 0xFF;
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != IAC {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        match bytes.get(i + 1) {
            Some(&IAC) => {
                out.push(IAC);
                i += 2;
            }
            Some(0xFB..=0xFE) => i += 3,
            Some(_) => i += 2,
            None => i += 1,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiations_are_stripped_and_an_escaped_iac_is_kept() {
        assert_eq!(
            strip_telnet(&[
                0xFF, 0xFB, 0x01, b'h', b'i', 0xFF, 0xF1, b'!', 0xFF, 0xFF, b'x'
            ]),
            b"hi!\xFFx"
        );
        assert_eq!(strip_telnet(&[b'a', 0xFF]), b"a");
    }
}
