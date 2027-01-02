// SPDX-License-Identifier: ISC

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const PROMPT: &str = "cmd:";
const CONTROL_C: u8 = 0x03;

pub struct Console {
    stream: TcpStream,
    printed: String,
    read: usize,
}

impl Console {
    pub fn open(at: SocketAddr) -> Self {
        let stream = TcpStream::connect(at).expect("the console answers");
        stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        let mut console = Self { stream, printed: String::new(), read: 0 };
        console.type_line("");
        console.wait_for(PROMPT, Duration::from_secs(30));
        console
    }

    pub fn type_line(&mut self, line: &str) {
        self.stream.write_all(format!("{line}\r").as_bytes()).expect("the console stays open");
    }

    pub fn command(&mut self, command: &str) {
        self.type_line(command);
        self.wait_for(PROMPT, Duration::from_secs(10));
    }

    pub fn leave_converse_mode(&mut self) {
        self.stream.write_all(&[CONTROL_C]).expect("the console stays open");
        self.wait_for(PROMPT, Duration::from_secs(10));
    }

    pub fn command_while_connected(&mut self, command: &str) {
        self.wait_for("entering converse mode", Duration::from_secs(30));
        self.leave_converse_mode();
        self.command(command);
        self.type_line("converse");
    }

    pub fn wait_for(&mut self, text: &str, patience: Duration) -> String {
        let deadline = Instant::now() + patience;
        loop {
            if let Some(found) = self.printed[self.read..].find(text) {
                let end = self.read + found + text.len();
                let passed = self.printed[self.read..end].to_owned();
                self.read = end;
                return passed;
            }
            assert!(
                Instant::now() < deadline,
                "OpenTNC did not print {text:?} within {patience:?}: {:?}",
                self.printed
            );
            self.take_what_is_printed();
        }
    }

    fn take_what_is_printed(&mut self) {
        let mut buffer = [0; 1 << 16];
        match self.stream.read(&mut buffer) {
            Ok(0) => panic!("OpenTNC's console closed: {:?}", self.printed),
            Ok(count) => self.printed.push_str(&String::from_utf8_lossy(&buffer[..count])),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => panic!("reading OpenTNC's console: {e}"),
        }
    }

    pub fn read_all(&mut self) -> &str {
        self.take_what_is_printed();
        &self.printed
    }
}
