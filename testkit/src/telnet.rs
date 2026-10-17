// SPDX-License-Identifier: ISC

//! A telnet client for a test, keeping the whole conversation.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// A telnet client that keeps what it has read, less the IAC
/// negotiation, so a failure shows the whole conversation.
pub struct Telnet {
    stream: TcpStream,
    seen: String,
    /// Read past the last thing expected and not yet looked at:
    /// what arrives in one read with an answer is the start of the
    /// next.
    pending: String,
}

impl Write for Telnet {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

impl Telnet {
    /// Connect to `port`, retrying until something answers.
    pub fn connect(port: u16, timeout: Duration) -> Self {
        Self {
            stream: super::wait::connect(port, timeout),
            seen: String::new(),
            pending: String::new(),
        }
    }

    /// Send a line, terminated as telnet wants.
    pub fn say(&mut self, line: &str) {
        self.try_say(line).expect("write to telnet");
    }

    /// [`say`](Self::say), with a dead line given back rather than
    /// raised, for an operator who would log in again.
    pub fn try_say(&mut self, line: &str) -> std::io::Result<()> {
        self.stream.write_all(format!("{line}\r\n").as_bytes())
    }

    /// Everything read so far.
    pub fn seen(&self) -> &str {
        &self.seen
    }

    /// Read until `needle` has arrived since the last thing expected;
    /// what arrived up to and including it, as text.  What arrived
    /// after it waits for the next call.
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
        let mut got = std::mem::take(&mut self.pending);
        let mut buf = [0u8; 4096];
        loop {
            if let Some(at) = got.find(needle) {
                self.pending = got.split_off(at + needle.len());
                self.seen.push_str(&got);
                return Ok(got);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let why = format!(
                    "no {needle:?} within {within:?}; the conversation so far:\n{}\n{got}",
                    self.seen
                );
                self.pending = got;
                return Err(why);
            }
            self.stream.set_read_timeout(Some(remaining.min(Duration::from_millis(500)))).unwrap();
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
mod tests;
