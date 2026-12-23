// SPDX-License-Identifier: ISC

//! A telnet client for tests, which records the whole conversation.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// A telnet client that keeps everything it has read, without the IAC
/// negotiation, so that a failure can show the whole conversation.
pub struct Telnet {
    stream: TcpStream,
    seen: String,
    /// Text that was read after the last string expected and has not been
    /// searched yet.  One read can return the end of one answer and the
    /// start of the next.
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
    /// Connect to `port`, retrying until the server is up.
    pub fn connect(port: u16, timeout: Duration) -> Self {
        Self {
            stream: super::wait::connect(port, timeout),
            seen: String::new(),
            pending: String::new(),
        }
    }

    /// Send a line, terminated with CR LF.
    pub fn say(&mut self, line: &str) {
        self.try_say(line).expect("write to telnet");
    }

    /// Like [`say`](Self::say), but returns the error if the connection
    /// is closed, so that the caller can log in again.
    pub fn try_say(&mut self, line: &str) -> std::io::Result<()> {
        self.stream.write_all(format!("{line}\r\n").as_bytes())
    }

    /// Everything read so far.
    pub fn seen(&self) -> &str {
        &self.seen
    }

    /// Read until `needle` arrives, and return the text up to and
    /// including it.  The search starts after the last string expected,
    /// and any text after `needle` is kept for the next call.
    pub fn expect(&mut self, needle: &str, within: Duration) -> String {
        match self.try_expect(needle, within) {
            Ok(got) => got,
            Err(why) => panic!("{why}"),
        }
    }

    /// Like [`expect`](Self::expect), but returns the failure as an
    /// error, so that the caller can add detail to it.
    pub fn try_expect(&mut self, needle: &str, within: Duration) -> Result<String, String> {
        let deadline = Instant::now() + within;
        loop {
            if let Some(got) = self.take_through(needle) {
                return Ok(got);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "no {needle:?} within {within:?}; the conversation so far:\n{}\n{}",
                    self.seen, self.pending
                ));
            }
            self.read_more(needle, Some(remaining.min(Duration::from_millis(500))))?;
        }
    }

    pub fn hears(&mut self, needle: &str) -> Result<String, String> {
        loop {
            if let Some(got) = self.take_through(needle) {
                return Ok(got);
            }
            self.read_more(needle, None)?;
        }
    }

    fn take_through(&mut self, needle: &str) -> Option<String> {
        let end = self.pending.find(needle)? + needle.len();
        let got: String = self.pending.drain(..end).collect();
        self.seen.push_str(&got);
        Some(got)
    }

    fn read_more(&mut self, needle: &str, timeout: Option<Duration>) -> Result<(), String> {
        let mut buf = [0u8; 4096];
        self.stream.set_read_timeout(timeout).unwrap();
        match self.stream.read(&mut buf) {
            Ok(0) => {
                self.seen.push_str(&std::mem::take(&mut self.pending));
                Err(format!("telnet closed before {needle:?}; the conversation:\n{}", self.seen))
            }
            Ok(n) => {
                self.pending.push_str(&String::from_utf8_lossy(&strip_telnet(&buf[..n])));
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Ok(()),
            Err(e) => Err(format!("telnet read: {e}")),
        }
    }
}

/// Remove telnet's negotiations from `bytes`.  An IAC followed by WILL,
/// WONT, DO or DONT is followed by an option byte; an IAC followed by
/// another IAC is one literal 0xFF; any other command is two bytes.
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
