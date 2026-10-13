// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use urf::types::station;
use urf_protocol::ax25::{ControlField, UnnumberedKind};

use crate::config::Streams;
use crate::engine;
use crate::monitor;
use crate::path::Path;
use crate::tnc::{Action, FrontEnd};

const ESC: u8 = 0x1B;
const XON: u8 = 0x11;
const CAN: u8 = 0x18;
const RESYNC: [u8; 3] = [1, 1, 1];
const EVERY_CHANNEL: u8 = 255;
const MAX_INFO: usize = 256;
const MONITOR_QUEUE: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Code {
    Ok = 0,
    Message = 1,
    Error = 2,
    Status = 3,
    Header = 4,
    HeaderWithInfo = 5,
    MonitorInfo = 6,
    Data = 7,
}

enum Input {
    Terminal(Vec<u8>),
    Channel,
    Code { channel: u8 },
    Length { channel: u8, command: bool },
    Body { channel: u8, command: bool, length: usize, body: Vec<u8> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    Down,
    Calling(station::Id),
    Up(station::Id),
}

struct Channel {
    link: Link,
    status: VecDeque<String>,
    data: VecDeque<Vec<u8>>,
    outstanding: engine::Outstanding,
}

struct Heard {
    header: Option<String>,
    info: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Filter {
    information: bool,
    unproto: bool,
    supervisory: bool,
    control: bool,
}

pub(crate) struct Session {
    my_id: station::Id,
    input: Input,
    channels: Vec<Channel>,
    answering: usize,
    unproto: Path,
    filter: Option<Filter>,
    monitor_asked: VecDeque<u8>,
    heard: VecDeque<Heard>,
}

impl Session {
    pub(crate) fn new(my_id: station::Id, streams: Streams) -> Self {
        let count = usize::from(streams.get());
        Self {
            my_id,
            input: Input::Terminal(Vec::new()),
            channels: (0..count)
                .map(|_| Channel {
                    link: Link::Down,
                    status: VecDeque::new(),
                    data: VecDeque::new(),
                    outstanding: engine::Outstanding::default(),
                })
                .collect(),
            answering: count,
            unproto: Path { dst: station::Id::try_from("CQ").unwrap(), via: Vec::new() },
            filter: None,
            monitor_asked: VecDeque::new(),
            heard: VecDeque::new(),
        }
    }

    fn terminal(&mut self, byte: u8) -> Vec<Action> {
        let Input::Terminal(line) = &mut self.input else {
            return Vec::new();
        };
        match byte {
            XON => return Vec::new(),
            CAN => {
                line.clear();
                return Vec::new();
            }
            _ => line.push(byte),
        }
        if line.ends_with(&RESYNC) {
            self.input = Input::Channel;
            return Vec::new();
        }
        if byte != b'\r' {
            return Vec::new();
        }
        let line = std::mem::take(line);
        let Some((&ESC, command)) = line.split_first() else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(command);
        let text = text.trim();
        let (letter, args) = match text.char_indices().nth(1) {
            Some((n, _)) => (text[..n].to_ascii_uppercase(), text[n..].trim()),
            None => (text.to_ascii_uppercase(), ""),
        };
        match letter.as_str() {
            "J" if args.eq_ignore_ascii_case("HOST1") => {
                self.input = Input::Channel;
                Vec::new()
            }
            "I" => match station::Id::try_from(args) {
                Ok(id) => {
                    self.my_id = id;
                    vec![Action::AnswerAs(id)]
                }
                Err(_) => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn host(&mut self, byte: u8) -> Vec<Action> {
        self.input = match std::mem::replace(&mut self.input, Input::Channel) {
            Input::Terminal(line) => Input::Terminal(line),
            Input::Channel => Input::Code { channel: byte },
            Input::Code { channel } => Input::Length { channel, command: byte != 0 },
            Input::Length { channel, command } => Input::Body {
                channel,
                command,
                length: usize::from(byte) + 1,
                body: Vec::with_capacity(usize::from(byte) + 1),
            },
            Input::Body { channel, command, length, mut body } => {
                body.push(byte);
                if body.len() < length {
                    Input::Body { channel, command, length, body }
                } else if command {
                    return self.command(channel, &body);
                } else {
                    return self.data(channel, body);
                }
            }
        };
        Vec::new()
    }

    fn channel(&mut self, channel: u8) -> Option<&mut Channel> {
        self.channels.get_mut(usize::from(channel).checked_sub(1)?)
    }

    fn command(&mut self, channel: u8, body: &[u8]) -> Vec<Action> {
        let letter = body[0].to_ascii_uppercase();
        let args = String::from_utf8_lossy(&body[1..]);
        let args = args.trim();
        if channel == EVERY_CHANNEL {
            return match letter {
                b'G' => vec![Action::Output(self.pending())],
                _ => reply(channel, Code::Error, "INVALID COMMAND"),
            };
        }
        if channel != 0 && self.channel(channel).is_none() {
            return reply(channel, Code::Error, "INVALID CHANNEL NUMBER");
        }
        match letter {
            b'G' => vec![Action::Output(self.poll(channel, args))],
            b'L' => self.link_status(channel),
            b'I' => self.mycall(channel, args),
            b'C' => self.connect(channel, args),
            b'D' => self.disconnect(channel),
            b'M' => self.monitor(channel, args),
            b'Y' => self.answering(channel, args),
            b'J' if args.eq_ignore_ascii_case("HOST0") => {
                self.input = Input::Terminal(Vec::new());
                reply(channel, Code::Ok, "")
            }
            b'V' => reply(
                channel,
                Code::Message,
                concat!("kissemud ", env!("CARGO_PKG_VERSION"), " WA8DED hostmode"),
            ),
            _ => reply(channel, Code::Error, "INVALID COMMAND"),
        }
    }

    fn data(&mut self, channel: u8, data: Vec<u8>) -> Vec<Action> {
        if channel == 0 {
            let path = self.unproto.clone();
            return vec![Action::Unproto { src: self.my_id, path, data }];
        }
        match self.channel(channel).map(|c| c.link) {
            None => reply(channel, Code::Error, "INVALID CHANNEL NUMBER"),
            Some(Link::Up(_)) => {
                let mut actions = reply(channel, Code::Ok, "");
                actions.push(Action::SendData { stream: channel - 1, data });
                actions
            }
            Some(_) => reply(channel, Code::Error, "CHANNEL NOT CONNECTED"),
        }
    }

    fn pending(&self) -> Vec<u8> {
        let mut out = vec![EVERY_CHANNEL, Code::Message as u8];
        if !self.heard.is_empty() {
            out.push(1);
        }
        for (n, channel) in self.channels.iter().enumerate() {
            if !channel.status.is_empty() || !channel.data.is_empty() {
                out.push(n as u8 + 2);
            }
        }
        out.push(0);
        out
    }

    fn poll(&mut self, channel: u8, args: &str) -> Vec<u8> {
        if channel == 0 {
            return self.poll_monitor();
        }
        let Some(c) = self.channel(channel) else {
            return encoded(channel, Code::Error, b"INVALID CHANNEL NUMBER");
        };
        if args != "0"
            && let Some(status) = c.status.pop_front()
        {
            return encoded(channel, Code::Status, status.as_bytes());
        }
        if args != "1"
            && let Some(data) = c.data.pop_front()
        {
            return counted(channel, Code::Data, &data);
        }
        vec![channel, Code::Ok as u8]
    }

    fn poll_monitor(&mut self) -> Vec<u8> {
        let Some(heard) = self.heard.front_mut() else {
            return vec![0, Code::Ok as u8];
        };
        if let Some(header) = heard.header.take() {
            let code = if heard.info.is_some() { Code::HeaderWithInfo } else { Code::Header };
            if heard.info.is_none() {
                self.heard.pop_front();
            }
            return encoded(0, code, header.as_bytes());
        }
        let info = heard.info.take().unwrap_or_default();
        self.heard.pop_front();
        counted(0, Code::MonitorInfo, &info)
    }

    fn link_status(&mut self, channel: u8) -> Vec<Action> {
        if channel == 0 {
            let text = format!("0 {}", self.heard.len());
            return reply(channel, Code::Message, &text);
        }
        let Some(c) = self.channel(channel) else {
            return reply(channel, Code::Error, "INVALID CHANNEL NUMBER");
        };
        let state = match c.link {
            Link::Down => 0,
            Link::Calling(_) => 1,
            Link::Up(_) => 4,
        };
        let engine::Outstanding { unsent, unacked, tries } = c.outstanding;
        let text =
            format!("{} {} {unsent} {unacked} {tries} {state}", c.status.len(), c.data.len());
        reply(channel, Code::Message, &text)
    }

    fn mycall(&mut self, channel: u8, args: &str) -> Vec<Action> {
        if args.is_empty() {
            return reply(channel, Code::Message, &self.my_id.to_string());
        }
        match station::Id::try_from(args) {
            Ok(id) => {
                self.my_id = id;
                let mut actions = vec![Action::AnswerAs(id)];
                actions.extend(reply(channel, Code::Ok, ""));
                actions
            }
            Err(_) => reply(channel, Code::Error, "INVALID CALLSIGN"),
        }
    }

    fn connect(&mut self, channel: u8, args: &str) -> Vec<Action> {
        if channel == 0 {
            if args.is_empty() {
                return reply(channel, Code::Message, &self.unproto.to_string());
            }
            return match Path::try_from(args) {
                Ok(path) => {
                    self.unproto = path;
                    reply(channel, Code::Ok, "")
                }
                Err(_) => reply(channel, Code::Error, "INVALID CALLSIGN"),
            };
        }
        let user = self.my_id;
        let Some(c) = self.channel(channel) else {
            return reply(channel, Code::Error, "INVALID CHANNEL NUMBER");
        };
        match (c.link, args.is_empty()) {
            (Link::Down, true) => reply(channel, Code::Message, "CHANNEL NOT CONNECTED"),
            (Link::Calling(remote) | Link::Up(remote), true) => {
                reply(channel, Code::Message, &remote.to_string())
            }
            (Link::Calling(_) | Link::Up(_), false) => {
                reply(channel, Code::Error, "CHANNEL ALREADY CONNECTED")
            }
            (Link::Down, false) => match Path::try_from(args) {
                Ok(path) => {
                    c.link = Link::Calling(path.dst);
                    let mut actions = reply(channel, Code::Ok, "");
                    actions.push(Action::Connect { stream: channel - 1, path, user });
                    actions
                }
                Err(_) => reply(channel, Code::Error, "INVALID CALLSIGN"),
            },
        }
    }

    fn disconnect(&mut self, channel: u8) -> Vec<Action> {
        let Some(c) = self.channel(channel) else {
            return reply(channel, Code::Error, "INVALID CHANNEL NUMBER");
        };
        let (Link::Calling(remote) | Link::Up(remote)) = c.link else {
            return reply(channel, Code::Error, "CHANNEL NOT CONNECTED");
        };
        c.link = Link::Down;
        c.outstanding = engine::Outstanding::default();
        c.status.push_back(format!("({channel}) DISCONNECTED fm {remote}"));
        let mut actions = reply(channel, Code::Ok, "");
        actions.push(Action::Disconnect { stream: channel - 1 });
        actions
    }

    fn monitor(&mut self, channel: u8, args: &str) -> Vec<Action> {
        if args.is_empty() {
            let shown = match self.filter {
                None => "N".to_owned(),
                Some(filter) => [
                    (filter.information, 'I'),
                    (filter.unproto, 'U'),
                    (filter.supervisory, 'S'),
                    (filter.control, 'C'),
                ]
                .iter()
                .filter_map(|&(on, letter)| on.then_some(letter))
                .collect(),
            };
            return reply(channel, Code::Message, &shown);
        }
        let args = args.to_ascii_uppercase();
        self.filter = if args.contains('N') {
            None
        } else {
            Some(Filter {
                information: args.contains('I'),
                unproto: args.contains('U'),
                supervisory: args.contains('S'),
                control: args.contains('C'),
            })
        };
        self.watch(channel)
    }

    fn watch(&mut self, channel: u8) -> Vec<Action> {
        if self.filter.is_none() {
            let mut actions = vec![Action::Monitor(false)];
            actions.extend(reply(channel, Code::Ok, ""));
            return actions;
        }
        self.monitor_asked.push_back(channel);
        vec![Action::Monitor(true)]
    }

    fn answering(&mut self, channel: u8, args: &str) -> Vec<Action> {
        if args.is_empty() {
            return reply(channel, Code::Message, &self.answering.to_string());
        }
        match args.parse::<usize>() {
            Ok(count) if count <= self.channels.len() => {
                self.answering = count;
                reply(channel, Code::Ok, "")
            }
            _ => reply(channel, Code::Error, "INVALID VALUE"),
        }
    }

    fn tell(&mut self, stream: u8, status: impl FnOnce(u8, station::Id) -> String) {
        let channel = stream + 1;
        if let Some(c) = self.channel(channel)
            && let Link::Calling(remote) | Link::Up(remote) = c.link
        {
            c.status.push_back(status(channel, remote));
        }
    }
}

fn encoded(channel: u8, code: Code, text: &[u8]) -> Vec<u8> {
    let mut out = vec![channel, code as u8];
    if code != Code::Ok {
        out.extend_from_slice(text);
        out.push(0);
    }
    out
}

fn counted(channel: u8, code: Code, data: &[u8]) -> Vec<u8> {
    let mut out = vec![channel, code as u8, (data.len() - 1) as u8];
    out.extend_from_slice(data);
    out
}

fn reply(channel: u8, code: Code, text: &str) -> Vec<Action> {
    vec![Action::Output(encoded(channel, code, text.as_bytes()))]
}

fn header(frame: &monitor::Frame) -> String {
    let mut header = format!("fm {} to {}", frame.src, frame.dst);
    for (n, (hop, repeated)) in frame.via.iter().enumerate() {
        header.push_str(if n == 0 { " via " } else { " " });
        header.push_str(&hop.to_string());
        if *repeated {
            header.push('*');
        }
    }
    header.push_str(" ctl ");
    match frame.control {
        ControlField::I { ns, nr, .. } => {
            header.push_str(&format!("I{}{}", ns.value(), nr.value()));
        }
        ControlField::S { kind, nr, .. } => header.push_str(&format!("{kind}{}", nr.value())),
        ControlField::U { kind, .. } => header.push_str(&kind.to_string()),
    }
    if let Some(pid) = frame.pid {
        header.push_str(&format!(" pid {pid:02X}"));
    }
    header
}

impl Filter {
    fn admits(self, frame: &monitor::Frame) -> bool {
        match frame.control {
            ControlField::I { .. } => self.information,
            ControlField::U { kind: UnnumberedKind::Ui, .. } => self.unproto,
            ControlField::S { .. } => self.supervisory,
            ControlField::U { .. } => self.control,
        }
    }
}

impl FrontEnd for Session {
    fn greeting(&self) -> Vec<Action> {
        Vec::new()
    }

    fn process_input(&mut self, data: &[u8]) -> Vec<Action> {
        let mut actions = Vec::new();
        for &byte in data {
            actions.extend(match self.input {
                Input::Terminal(_) => self.terminal(byte),
                _ => self.host(byte),
            });
        }
        actions
    }

    fn on_incoming(&mut self, remote: station::Id) -> Option<(u8, Vec<Action>)> {
        let n = self.channels[..self.answering].iter().position(|c| c.link == Link::Down)?;
        let c = &mut self.channels[n];
        c.link = Link::Up(remote);
        c.status.push_back(format!("({}) CONNECTED to {remote}", n + 1));
        Some((n as u8, Vec::new()))
    }

    fn on_connected(&mut self, stream: u8) -> Vec<Action> {
        let channel = stream + 1;
        match self.channel(channel) {
            Some(c) => match c.link {
                Link::Calling(remote) => {
                    c.link = Link::Up(remote);
                    c.status.push_back(format!("({channel}) CONNECTED to {remote}"));
                    Vec::new()
                }
                _ => vec![Action::Disconnect { stream }],
            },
            None => vec![Action::Disconnect { stream }],
        }
    }

    fn on_connect_failed(&mut self, stream: u8, failure: &engine::Error) -> Vec<Action> {
        let channel = stream + 1;
        if let Some(c) = self.channel(channel)
            && let Link::Calling(remote) = c.link
        {
            c.link = Link::Down;
            c.status.push_back(match failure {
                engine::Error::Busy(_) => format!("({channel}) BUSY fm {remote}"),
                _ => format!("({channel}) LINK FAILURE with {remote}"),
            });
        }
        Vec::new()
    }

    fn on_data_received(&mut self, stream: u8, data: &[u8]) -> Vec<Action> {
        if let Some(c) = self.channel(stream + 1) {
            c.data.extend(data.chunks(MAX_INFO).map(<[u8]>::to_vec));
        }
        Vec::new()
    }

    fn on_outstanding(&mut self, stream: u8, outstanding: engine::Outstanding) -> Vec<Action> {
        if let Some(c) = self.channel(stream + 1) {
            c.outstanding = outstanding;
        }
        Vec::new()
    }

    fn on_reset(&mut self, stream: u8) -> Vec<Action> {
        self.tell(stream, |channel, remote| format!("({channel}) LINK RESET fm {remote}"));
        Vec::new()
    }

    fn on_lost(&mut self, stream: u8) -> Vec<Action> {
        self.tell(stream, |channel, remote| format!("({channel}) DATA LOST fm {remote}"));
        Vec::new()
    }

    fn on_disconnected(&mut self, stream: u8) -> Vec<Action> {
        self.tell(stream, |channel, remote| format!("({channel}) DISCONNECTED fm {remote}"));
        if let Some(c) = self.channel(stream + 1) {
            c.link = Link::Down;
            c.outstanding = engine::Outstanding::default();
        }
        Vec::new()
    }

    fn on_monitored(&mut self, frame: &monitor::Frame) -> Vec<Action> {
        if !self.filter.is_some_and(|filter| filter.admits(frame)) {
            return Vec::new();
        }
        let info = (frame.carries_information() && !frame.info.is_empty())
            .then(|| frame.info[..frame.info.len().min(MAX_INFO)].to_vec());
        if self.heard.len() == MONITOR_QUEUE {
            self.heard.pop_front();
        }
        self.heard.push_back(Heard { header: Some(header(frame)), info });
        Vec::new()
    }

    fn on_monitoring(&mut self) -> Vec<Action> {
        let Some(channel) = self.monitor_asked.pop_front() else {
            return Vec::new();
        };
        reply(channel, Code::Ok, "")
    }

    fn on_monitor_failed(&mut self, why: &str) -> Vec<Action> {
        self.filter = None;
        let Some(channel) = self.monitor_asked.pop_front() else {
            return Vec::new();
        };
        reply(channel, Code::Error, &format!("MONITOR FAILED: {why}"))
    }

    fn on_unproto_sent(&mut self) -> Vec<Action> {
        reply(0, Code::Ok, "")
    }

    fn on_unproto_failed(&mut self, why: &str) -> Vec<Action> {
        reply(0, Code::Error, &format!("UNPROTO FAILED: {why}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::tests::{heard, i, id, sabm, ui};

    fn host_session() -> Session {
        let mut s = Session::new(id("N7LEM"), Streams::new(4).unwrap());
        assert_eq!(s.process_input(b"\x11\x18\x1bJHOST1\r"), []);
        s
    }

    fn command(s: &mut Session, channel: u8, text: &str) -> Vec<Action> {
        let mut frame = vec![channel, 1, (text.len() - 1) as u8];
        frame.extend_from_slice(text.as_bytes());
        s.process_input(&frame)
    }

    fn data(s: &mut Session, channel: u8, data: &[u8]) -> Vec<Action> {
        let mut frame = vec![channel, 0, (data.len() - 1) as u8];
        frame.extend_from_slice(data);
        s.process_input(&frame)
    }

    fn sent(actions: &[Action]) -> Vec<u8> {
        actions
            .iter()
            .filter_map(|a| if let Action::Output(d) = a { Some(d.clone()) } else { None })
            .flatten()
            .collect()
    }

    fn said(s: &mut Session, channel: u8, text: &str) -> Vec<u8> {
        sent(&command(s, channel, text))
    }

    fn reply(channel: u8, code: u8, text: &str) -> Vec<u8> {
        let mut out = vec![channel, code];
        out.extend_from_slice(text.as_bytes());
        out.push(0);
        out
    }

    fn counted(channel: u8, code: u8, data: &[u8]) -> Vec<u8> {
        let mut out = vec![channel, code, (data.len() - 1) as u8];
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn terminal_mode_enters_host_mode_on_jhost1_and_leaves_it_on_jhost0() {
        let mut s = Session::new(id("N7LEM"), Streams::new(4).unwrap());
        assert_eq!(s.greeting(), []);
        assert_eq!(s.process_input(b"hello\r"), []);
        assert_eq!(
            s.process_input(&[ESC, b'I', b' ', b'w', b'1', b'a', b'w', b'\r']),
            [Action::AnswerAs(id("W1AW"))]
        );
        assert_eq!(s.process_input(b"\x1bJHOST1\r"), []);
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        assert_eq!(said(&mut s, 1, "I"), reply(1, 1, "W1AW"));
        assert_eq!(said(&mut s, 1, "JHOST0"), [1, 0]);
        assert_eq!(s.process_input(&[1, 1, 0, b'G']), []);
        assert_eq!(s.process_input(b"\r\x1bJHOST1\r"), []);
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
    }

    #[test]
    fn a_host_that_lost_sync_gets_the_tnc_back() {
        let mut s = Session::new(id("N7LEM"), Streams::new(4).unwrap());
        assert_eq!(s.process_input(&[1, 1, 1]), []);
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        assert_eq!(sent(&s.process_input(&[1, 1, 0, 1])), reply(1, 2, "INVALID COMMAND"));
    }

    #[test]
    fn host_commands_answer_as_wa8ded_documents() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 0, "I"), reply(0, 1, "N7LEM"));
        assert_eq!(
            command(&mut s, 0, "I w1aw-7"),
            [Action::AnswerAs(id("W1AW-7")), Action::Output(vec![0, 0])]
        );
        assert_eq!(said(&mut s, 3, "I"), reply(3, 1, "W1AW-7"));
        assert_eq!(said(&mut s, 0, "I 1234567890"), reply(0, 2, "INVALID CALLSIGN"));
        assert_eq!(
            said(&mut s, 0, "V"),
            reply(0, 1, concat!("kissemud ", env!("CARGO_PKG_VERSION"), " WA8DED hostmode"))
        );
        for parameter in [
            "@B", "E 1", "F 3", "K 0", "N 10", "O 4", "P 64", "Q", "R 0", "T 30", "U 0", "W 10",
            "X 1", "Z 0", "T",
        ] {
            assert_eq!(said(&mut s, 0, parameter), reply(0, 2, "INVALID COMMAND"), "{parameter}");
        }
        assert_eq!(said(&mut s, 0, "!"), reply(0, 2, "INVALID COMMAND"));
        assert_eq!(said(&mut s, 9, "G"), reply(9, 2, "INVALID CHANNEL NUMBER"));
        assert_eq!(said(&mut s, 5, "L"), reply(5, 2, "INVALID CHANNEL NUMBER"));
    }

    #[test]
    fn a_call_is_placed_on_a_channel_and_reported_as_status() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 1, "C"), reply(1, 1, "CHANNEL NOT CONNECTED"));
        assert_eq!(
            command(&mut s, 1, "C w1aw via relay"),
            [
                Action::Output(vec![1, 0]),
                Action::Connect {
                    stream: 0,
                    path: Path { dst: id("W1AW"), via: vec![id("RELAY")] },
                    user: id("N7LEM")
                },
            ]
        );
        assert_eq!(said(&mut s, 1, "C KZ2X"), reply(1, 2, "CHANNEL ALREADY CONNECTED"));
        assert_eq!(said(&mut s, 2, "C 1234567890"), reply(2, 2, "INVALID CALLSIGN"));
        assert_eq!(said(&mut s, 1, "L"), reply(1, 1, "0 0 0 0 0 1"));
        assert_eq!(s.on_connected(0), []);
        assert_eq!(said(&mut s, 1, "L"), reply(1, 1, "1 0 0 0 0 4"));
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) CONNECTED to W1AW"));
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        assert_eq!(said(&mut s, 1, "C"), reply(1, 1, "W1AW"));

        assert_eq!(
            command(&mut s, 1, "D"),
            [Action::Output(vec![1, 0]), Action::Disconnect { stream: 0 }]
        );
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) DISCONNECTED fm W1AW"));
        assert_eq!(said(&mut s, 1, "D"), reply(1, 2, "CHANNEL NOT CONNECTED"));

        command(&mut s, 2, "C W1AW");
        let timeout = engine::Error::Failed("FAILURE_REASON_TIMEOUT".into());
        assert_eq!(s.on_connect_failed(1, &timeout), []);
        assert_eq!(said(&mut s, 2, "G"), reply(2, 3, "(2) LINK FAILURE with W1AW"));
        command(&mut s, 2, "C W1AW");
        let busy = engine::Error::Busy("FAILURE_REASON_REFUSED".into());
        s.on_connect_failed(1, &busy);
        assert_eq!(said(&mut s, 2, "G"), reply(2, 3, "(2) BUSY fm W1AW"));

        command(&mut s, 3, "C W1AW");
        command(&mut s, 3, "D");
        assert_eq!(s.on_connected(2), [Action::Disconnect { stream: 2 }]);
    }

    #[test]
    fn data_goes_both_ways_on_a_connected_channel() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        let (stream, actions) = s.on_incoming(id("KZ2X")).unwrap();
        assert_eq!((stream, actions), (0, vec![]));
        assert_eq!(s.on_data_received(0, b"hello\r"), []);
        let long = [b'x'; 300];
        s.on_data_received(0, &long);
        assert_eq!(said(&mut s, 1, "L"), reply(1, 1, "1 3 0 0 0 4"));
        assert_eq!(said(&mut s, 1, "G0"), counted(1, 7, b"hello\r"));
        assert_eq!(said(&mut s, 1, "G1"), reply(1, 3, "(1) CONNECTED to KZ2X"));
        assert_eq!(said(&mut s, 1, "G1"), [1, 0]);
        assert_eq!(said(&mut s, 1, "G"), counted(1, 7, &long[..256]));
        assert_eq!(said(&mut s, 1, "G"), counted(1, 7, &long[256..]));
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        assert_eq!(
            data(&mut s, 1, b"hi\r"),
            [Action::Output(vec![1, 0]), Action::SendData { stream: 0, data: b"hi\r".to_vec() }]
        );
        assert_eq!(sent(&data(&mut s, 2, b"hi\r")), reply(2, 2, "CHANNEL NOT CONNECTED"));

        s.on_reset(0);
        s.on_lost(0);
        s.on_disconnected(0);
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) LINK RESET fm KZ2X"));
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) DATA LOST fm KZ2X"));
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) DISCONNECTED fm KZ2X"));
    }

    #[test]
    fn l_reports_the_frames_the_engine_has_unsent_and_unacknowledged_and_its_tries() {
        let mut s = host_session();
        s.on_incoming(id("KZ2X")).unwrap();
        assert_eq!(said(&mut s, 1, "L"), reply(1, 1, "1 0 0 0 0 4"));
        let counts = engine::Outstanding { unsent: 2, unacked: 3, tries: 1 };
        assert_eq!(s.on_outstanding(0, counts), []);
        assert_eq!(said(&mut s, 1, "L"), reply(1, 1, "1 0 2 3 1 4"));
        assert_eq!(said(&mut s, 2, "L"), reply(2, 1, "0 0 0 0 0 0"));
        s.on_disconnected(0);
        assert_eq!(said(&mut s, 1, "L"), reply(1, 1, "2 0 0 0 0 0"));
    }

    #[test]
    fn y_limits_the_channels_that_take_calls_and_255_polls_every_channel() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 0, "Y"), reply(0, 1, "4"));
        assert_eq!(said(&mut s, 0, "Y 1"), [0, 0]);
        assert_eq!(said(&mut s, 0, "Y 5"), reply(0, 2, "INVALID VALUE"));
        assert_eq!(s.on_incoming(id("KZ2X")).map(|(stream, _)| stream), Some(0));
        assert_eq!(s.on_incoming(id("W1AW")), None);
        assert_eq!(said(&mut s, 255, "G"), [255, 1, 2, 0]);
        command(&mut s, 3, "C W1AW");
        s.on_connected(2);
        assert_eq!(said(&mut s, 255, "G"), [255, 1, 2, 4, 0]);
        said(&mut s, 1, "G");
        said(&mut s, 3, "G");
        assert_eq!(said(&mut s, 255, "G"), [255, 1, 0]);
    }

    #[test]
    fn channel_0_sends_unproto_and_polls_the_monitor() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 0, "C"), reply(0, 1, "CQ"));
        assert_eq!(said(&mut s, 0, "C cq via wide1-1"), [0, 0]);
        assert_eq!(said(&mut s, 0, "C"), reply(0, 1, "CQ VIA WIDE1-1"));
        assert_eq!(
            data(&mut s, 0, b"hello\r"),
            [Action::Unproto {
                src: id("N7LEM"),
                path: Path { dst: id("CQ"), via: vec![id("WIDE1-1")] },
                data: b"hello\r".to_vec()
            }]
        );
        assert_eq!(s.on_unproto_sent(), [Action::Output(vec![0, 0])]);

        let aprs = heard(ui("W1AW", "APRS", &[("RELAY", true), ("WIDE2-1", false)], b"hi\r"));
        let info = heard(i("KZ2X", "W1AW", 2, 5, b"good morning"));
        let sabm = heard(sabm("KZ2X", "W1AW"));
        assert_eq!(said(&mut s, 0, "M"), reply(0, 1, "N"));
        assert_eq!(s.on_monitored(&aprs), []);
        assert_eq!(said(&mut s, 0, "G"), [0, 0]);
        assert_eq!(command(&mut s, 0, "M IUSC"), [Action::Monitor(true)]);
        assert_eq!(s.on_monitoring(), [Action::Output(vec![0, 0])]);
        assert_eq!(said(&mut s, 0, "M"), reply(0, 1, "IUSC"));
        s.on_monitored(&aprs);
        s.on_monitored(&info);
        s.on_monitored(&sabm);
        assert_eq!(said(&mut s, 0, "L"), reply(0, 1, "0 3"));
        assert_eq!(said(&mut s, 255, "G"), [255, 1, 1, 0]);
        assert_eq!(
            said(&mut s, 0, "G"),
            reply(0, 5, "fm W1AW to APRS via RELAY* WIDE2-1 ctl UI pid F0")
        );
        assert_eq!(said(&mut s, 0, "G"), counted(0, 6, b"hi\r"));
        assert_eq!(said(&mut s, 0, "G"), reply(0, 5, "fm KZ2X to W1AW ctl I25 pid F0"));
        assert_eq!(said(&mut s, 0, "G"), counted(0, 6, b"good morning"));
        assert_eq!(said(&mut s, 0, "G"), reply(0, 4, "fm KZ2X to W1AW ctl SABM"));
        assert_eq!(said(&mut s, 0, "G"), [0, 0]);

        assert_eq!(command(&mut s, 0, "M U"), [Action::Monitor(true)]);
        assert_eq!(s.on_monitoring(), [Action::Output(vec![0, 0])]);
        s.on_monitored(&info);
        s.on_monitored(&sabm);
        s.on_monitored(&aprs);
        assert_eq!(
            said(&mut s, 0, "G"),
            reply(0, 5, "fm W1AW to APRS via RELAY* WIDE2-1 ctl UI pid F0")
        );
        said(&mut s, 0, "G");
        assert_eq!(said(&mut s, 0, "G"), [0, 0]);
        assert_eq!(command(&mut s, 0, "M N"), [Action::Monitor(false), Action::Output(vec![0, 0])]);
        s.on_monitored(&aprs);
        assert_eq!(said(&mut s, 0, "G"), [0, 0]);
    }

    #[test]
    fn a_monitor_or_an_unproto_frame_the_engine_refuses_is_an_error_reply() {
        let mut s = host_session();
        assert_eq!(command(&mut s, 2, "M IU"), [Action::Monitor(true)]);
        assert_eq!(
            sent(&s.on_monitor_failed("there is no port named \"hf\"")),
            reply(2, 2, "MONITOR FAILED: there is no port named \"hf\"")
        );
        assert_eq!(said(&mut s, 0, "M"), reply(0, 1, "N"));
        let frame = [1, 1, 2, b'M', b' ', b'I', 0, 0, 1, b'h', b'i'];
        assert_eq!(
            s.process_input(&frame),
            [
                Action::Monitor(true),
                Action::Unproto {
                    src: id("N7LEM"),
                    path: Path::try_from("CQ").unwrap(),
                    data: b"hi".to_vec()
                },
            ]
        );
        assert_eq!(
            sent(&s.on_monitor_failed("the engine refused")),
            reply(1, 2, "MONITOR FAILED: the engine refused")
        );
        assert_eq!(
            sent(&s.on_unproto_failed("there is no port named \"hf\"")),
            reply(0, 2, "UNPROTO FAILED: there is no port named \"hf\"")
        );
    }
}
