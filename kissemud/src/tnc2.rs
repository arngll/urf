// SPDX-License-Identifier: ISC

//! The state machine of a TNC in TNC2 mode.
//!
//! It implements the TNC2 command set, for software that was written to
//! drive a TNC2.  It does no I/O: it is given the program's input and
//! returns the actions to carry out.

use crate::config::Streams;
use crate::packetd::{self, Paclen};
use crate::path::Path;
use crate::tnc::{Action, FrontEnd};
use urf::ax25;
use urf::station;

const CTRL_C: u8 = 0x03;
const ESCAPE_LENGTH: u8 = 3;

/// TNC operating mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Command mode: each line of input is a TNC command.
    Command,
    /// Converse mode: each line of input is sent as data.
    Converse,
    /// Transparent mode: all input is sent as data, unchanged.
    Transparent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    Down,
    Calling,
    Up,
}

/// A TNC2 session with multi-stream support.
pub struct Session {
    mode: Mode,
    /// MYCALL setting.
    my_id: station::Id,
    /// Number of streams (1..=26, mapped to A..Z).
    num_streams: u8,
    /// Current stream (0-based).
    current_stream: u8,
    /// PACLEN setting.
    paclen: Paclen,
    /// Stream switch character (default '|' = 0x7C).
    stream_switch_char: u8,
    /// ECHO setting.
    echo: bool,
    /// MONITOR flag.
    monitor: bool,
    /// UNPROTO destination.
    unproto_dest: Path,
    /// The callsign of each stream, set by `CONNECT` or `STREAMCALL`.
    stream_calls: Vec<Option<station::Id>>,
    /// The state of each stream's link.
    links: Vec<Link>,
    /// Line buffer for command/converse mode.
    line_buf: Vec<u8>,
    line_sent: bool,
    output_stream: u8,
    ctrl_c_since_pause: Option<u8>,
}

impl Session {
    pub fn new(my_id: station::Id, streams: Streams) -> Self {
        let num = usize::from(streams.get());
        Self {
            mode: Mode::Command,
            my_id,
            num_streams: streams.get(),
            current_stream: 0,
            paclen: Paclen::default(),
            stream_switch_char: b'|',
            echo: true,
            monitor: false,
            unproto_dest: Path {
                dst: "CQ".parse::<station::Id>().unwrap(),
                via: ax25::wire::Path::DIRECT,
            },
            stream_calls: vec![None; num],
            links: vec![Link::Down; num],
            line_buf: Vec::new(),
            line_sent: false,
            output_stream: 0,
            ctrl_c_since_pause: None,
        }
    }

    #[cfg(test)]
    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    #[cfg(test)]
    pub fn current_stream(&self) -> u8 {
        self.current_stream
    }

    fn connected(&self) -> bool {
        self.links[self.current_stream as usize] == Link::Up
    }

    fn unproto_full(&self) -> bool {
        self.mode == Mode::Converse && !self.connected() && self.line_buf.len() == self.paclen.get()
    }

    fn sent(&self, data: &[u8]) -> Vec<Action> {
        if self.connected() {
            return vec![Action::SendData { stream: self.current_stream, data: data.to_vec() }];
        }
        data.chunks(self.paclen.get())
            .map(|piece| Action::Unproto {
                src: self.my_id,
                path: self.unproto_dest.clone(),
                data: piece.to_vec(),
            })
            .collect()
    }

    fn send_transparent(&mut self, data: &[u8]) -> Vec<Action> {
        for &byte in data {
            self.ctrl_c_since_pause = self
                .ctrl_c_since_pause
                .filter(|_| byte == CTRL_C)
                .map(|count| count.saturating_add(1));
        }
        self.sent(data)
    }

    fn return_to_command(&mut self) {
        self.mode = Mode::Command;
        self.line_buf.clear();
        self.line_sent = false;
    }

    fn output_from(&mut self, stream: u8, text: &[u8]) -> Action {
        let mut output = Vec::new();
        if stream != self.output_stream {
            self.output_stream = stream;
            output.extend([self.stream_switch_char, b'A' + stream]);
        }
        output.extend_from_slice(text);
        Action::Output(output)
    }

    /// Process a TNC2 command line.
    fn process_command(&mut self, line: &str) -> Vec<Action> {
        let line = line.trim();
        if line.is_empty() {
            return vec![Action::Output(b"cmd: ".to_vec())];
        }

        let parts: Vec<&str> = line.splitn(2, ' ').collect();
        let cmd = parts[0].to_ascii_uppercase();
        let args = if parts.len() > 1 { parts[1].trim() } else { "" };

        // These commands produce their own prompt, or enter a mode that has
        // none.
        match cmd.as_str() {
            "CONNECT" | "C" => return self.cmd_connect(args),
            "MYCALL" | "MY" => return self.cmd_mycall(args),
            "DISCONNECT" | "D" => return self.cmd_disconnect(),
            "MONITOR" | "MON" => return self.cmd_monitor(args),
            "RESET" => return self.cmd_reset(),
            "PACLEN" => return self.cmd_paclen(args),
            "CONVERS" | "CONV" | "K" => {
                self.mode = Mode::Converse;
                return Vec::new();
            }
            "TRANS" | "T" => {
                self.mode = Mode::Transparent;
                self.ctrl_c_since_pause = None;
                return Vec::new();
            }
            _ => {}
        }

        // These commands return a response, and the prompt is added below.
        let response = match cmd.as_str() {
            "ECHO" => self.cmd_echo(args),
            "UNPROTO" => self.cmd_unproto(args),
            "USERS" => format!("USERS {}\r\n", self.num_streams),
            "STREAMCALL" | "SC" => self.cmd_streamcall(args),
            "STREAMSW" | "S" => self.cmd_streamsw(args),
            "STATUS" => self.cmd_status(),
            "HELP" | "?" => "Commands: CONNECT DISCONNECT CONVERS TRANS MYCALL MONITOR\r\n\
                 ECHO PACLEN UNPROTO USERS STREAMCALL STREAMSW STATUS RESET\r\n"
                .into(),
            _ => format!("?Unknown command: {cmd}\r\n"),
        };

        let mut actions = Vec::new();
        if !response.is_empty() {
            actions.push(Action::Output(response.into_bytes()));
        }
        actions.push(Action::Output(b"cmd: ".to_vec()));
        actions
    }

    fn cmd_connect(&mut self, args: &str) -> Vec<Action> {
        let stream = self.current_stream;
        let s = stream as usize;
        if args.is_empty() {
            return vec![Action::Output(b"?Need callsign\r\ncmd: ".to_vec())];
        }
        let state = match self.links[s] {
            Link::Down => None,
            Link::Calling => Some("CONNECTING"),
            Link::Up => Some("CONNECTED"),
        };
        if let Some(state) = state {
            let said =
                format!("Link state is: {state} to {}\r\ncmd: ", shown(&self.stream_calls[s]));
            return vec![Action::Output(said.into_bytes())];
        }
        let path = match args.parse::<Path>() {
            Ok(path) => path,
            Err(e) => {
                return vec![Action::Output(
                    format!("*** BAD DEST CALL: {e}\r\ncmd: ").into_bytes(),
                )];
            }
        };
        self.stream_calls[s] = Some(path.dst);
        self.links[s] = Link::Calling;
        vec![
            Action::Output(format!("*** CONNECTING to {path}\r\n").into_bytes()),
            Action::Connect { stream, path, user: self.my_id },
        ]
    }

    fn cmd_disconnect(&mut self) -> Vec<Action> {
        let s = self.current_stream;
        if self.links[s as usize] == Link::Down {
            return vec![Action::Output(b"?Not connected\r\ncmd: ".to_vec())];
        }
        self.links[s as usize] = Link::Down;
        vec![
            Action::Output(b"*** DISCONNECTING\r\n".to_vec()),
            Action::Disconnect { stream: s },
            Action::Output(b"cmd: ".to_vec()),
        ]
    }

    fn cmd_mycall(&mut self, args: &str) -> Vec<Action> {
        let prompt = Action::Output(b"cmd: ".to_vec());
        if args.is_empty() {
            let said = format!("MYCALL {}\r\n", self.my_id);
            return vec![Action::Output(said.into_bytes()), prompt];
        }
        match args.parse::<station::Id>() {
            Ok(id) => {
                self.my_id = id;
                vec![prompt]
            }
            Err(e) => {
                let said = format!("?Bad callsign: {e}\r\n");
                vec![Action::Output(said.into_bytes()), prompt]
            }
        }
    }

    fn cmd_monitor(&mut self, args: &str) -> Vec<Action> {
        let prompt = Action::Output(b"cmd: ".to_vec());
        if args.is_empty() {
            let state = if self.monitor { "ON" } else { "OFF" };
            vec![Action::Output(format!("MONITOR {state}\r\n").into_bytes()), prompt]
        } else {
            self.monitor = args.eq_ignore_ascii_case("ON") || args == "1";
            vec![Action::Monitor(self.monitor), prompt]
        }
    }

    fn cmd_echo(&mut self, args: &str) -> String {
        if args.is_empty() {
            let state = if self.echo { "ON" } else { "OFF" };
            format!("ECHO {state}\r\n")
        } else {
            self.echo = args.eq_ignore_ascii_case("ON") || args == "1";
            String::new()
        }
    }

    fn cmd_paclen(&mut self, args: &str) -> Vec<Action> {
        let prompt = Action::Output(b"cmd: ".to_vec());
        if args.is_empty() {
            let said = format!("PACLEN {}\r\n", self.paclen);
            return vec![Action::Output(said.into_bytes()), prompt];
        }
        let Ok(paclen) = args.parse::<Paclen>() else {
            let said = format!("?Bad PACLEN: {args}\r\n");
            return vec![Action::Output(said.into_bytes()), prompt];
        };
        self.paclen = paclen;
        vec![Action::Paclen(paclen), prompt]
    }

    fn cmd_unproto(&mut self, args: &str) -> String {
        if args.is_empty() {
            format!("UNPROTO {}\r\n", self.unproto_dest)
        } else {
            match args.parse::<Path>() {
                Ok(path) => {
                    self.unproto_dest = path;
                    String::new()
                }
                Err(e) => format!("?Bad UNPROTO: {e}\r\n"),
            }
        }
    }

    fn cmd_streamcall(&mut self, args: &str) -> String {
        let s = self.current_stream as usize;
        if s >= self.stream_calls.len() {
            return "?Stream error\r\n".into();
        }
        if args.is_empty() {
            return format!("STREAMCALL {}\r\n", shown(&self.stream_calls[s]));
        }
        match args.parse::<station::Id>() {
            Ok(id) => {
                self.stream_calls[s] = Some(id);
                String::new()
            }
            Err(e) => format!("?Bad callsign: {e}\r\n"),
        }
    }

    fn cmd_streamsw(&mut self, args: &str) -> String {
        if args.is_empty() {
            let ch = (self.current_stream + b'A') as char;
            return format!("Stream {ch}\r\n");
        }
        let ch = args.as_bytes()[0].to_ascii_uppercase();
        if ch >= b'A' && ch < b'A' + self.num_streams {
            self.current_stream = ch - b'A';
            format!("Stream {}\r\n", ch as char)
        } else {
            "?Stream out of range\r\n".into()
        }
    }

    fn cmd_status(&self) -> String {
        let mut out = String::new();
        for i in 0..self.num_streams as usize {
            let ch = (b'A' + i as u8) as char;
            let state = match self.links[i] {
                Link::Down => "DISCONNECTED",
                Link::Calling => "CONNECTING",
                Link::Up => "CONNECTED",
            };
            out.push_str(&format!("{}: {} {}\r\n", ch, state, shown(&self.stream_calls[i])));
        }
        out
    }

    fn cmd_reset(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        for (stream, link) in self.links.iter_mut().enumerate() {
            if *link != Link::Down {
                actions.push(Action::Disconnect { stream: stream as u8 });
            }
            *link = Link::Down;
        }
        self.stream_calls.fill(None);
        actions.push(Action::Output(b"TNC reset\r\ncmd: ".to_vec()));
        actions
    }
}

impl FrontEnd for Session {
    fn greeting(&self) -> Vec<Action> {
        vec![Action::Paclen(self.paclen), Action::Output(b"cmd: ".to_vec())]
    }

    /// Process raw input bytes from the PTY.
    fn process_input(&mut self, data: &[u8]) -> Vec<Action> {
        let mut actions = Vec::new();

        for (at, &byte) in data.iter().enumerate() {
            if self.mode == Mode::Transparent {
                actions.extend(self.send_transparent(&data[at..]));
                return actions;
            }

            // The stream switch character exits converse mode.
            if self.mode == Mode::Converse && byte == self.stream_switch_char {
                self.return_to_command();
                actions.push(Action::Output(b"cmd: ".to_vec()));
                continue;
            }

            if byte == b'\r' || byte == b'\n' {
                let line = String::from_utf8_lossy(&self.line_buf).to_string();
                self.line_buf.clear();

                if self.mode == Mode::Command {
                    actions.append(&mut self.process_command(&line));
                } else {
                    // In converse mode a line is sent as data unless it is
                    // empty.  If the first part of the line has already been
                    // sent because it reached PACLEN, the rest is sent even
                    // if it is empty.
                    if !line.is_empty() || self.line_sent {
                        let mut data = line.into_bytes();
                        data.push(b'\r');
                        actions.extend(self.sent(&data));
                    }
                    self.line_sent = false;
                }
            } else if byte == CTRL_C {
                // Ctrl-C returns to command mode
                self.return_to_command();
                actions.push(Action::Output(b"\r\ncmd: ".to_vec()));
            } else if byte == 0x08 || byte == 0x7F {
                // Backspace / Delete
                self.line_buf.pop();
                if self.echo {
                    actions.push(Action::Output(vec![0x08, b' ', 0x08]));
                }
            } else {
                self.line_buf.push(byte);
                if self.echo {
                    actions.push(Action::Output(vec![byte]));
                }
                if self.unproto_full() {
                    let data = std::mem::take(&mut self.line_buf);
                    actions.extend(self.sent(&data));
                    self.line_sent = true;
                }
            }
        }

        actions
    }

    fn on_pause(&mut self) -> Vec<Action> {
        let escaped =
            self.mode == Mode::Transparent && self.ctrl_c_since_pause == Some(ESCAPE_LENGTH);
        self.ctrl_c_since_pause = Some(0);
        if !escaped {
            return Vec::new();
        }
        self.return_to_command();
        vec![Action::Output(b"\r\ncmd: ".to_vec())]
    }

    /// Notify the session that a connection was established.
    fn on_connected(&mut self, stream: u8) -> Vec<Action> {
        match self.links.get_mut(stream as usize) {
            Some(link) if *link == Link::Calling => *link = Link::Up,
            _ => return vec![Action::Disconnect { stream }],
        }
        if stream == self.current_stream && self.mode == Mode::Command {
            self.mode = Mode::Converse;
        }
        let call = self.stream_calls.get(stream as usize).map_or_else(String::new, shown);
        vec![self.output_from(stream, format!("*** CONNECTED to {call}\r\n").as_bytes())]
    }

    /// Notify the session that a connection was disconnected.
    fn on_disconnected(&mut self, stream: u8) -> Vec<Action> {
        if let Some(link) = self.links.get_mut(stream as usize) {
            *link = Link::Down;
        }
        let mut actions = vec![self.output_from(stream, b"*** DISCONNECTED\r\n")];
        if stream == self.current_stream && self.mode != Mode::Command {
            self.return_to_command();
            actions.push(Action::Output(b"cmd: ".to_vec()));
        }
        actions
    }

    fn on_lost(&mut self, stream: u8) -> Vec<Action> {
        let call = self.stream_calls.get(stream as usize).map_or_else(String::new, shown);
        vec![self.output_from(stream, format!("*** DATA LOST from {call}\r\n").as_bytes())]
    }

    fn on_monitored(&mut self, frame: &urf::monitor::Frame) -> Vec<Action> {
        if !self.monitor || !frame.carries_information() {
            return Vec::new();
        }
        let via = frame
            .via
            .iter()
            .map(|hop| aprsd_client::Hop { call: hop.id.to_string(), repeated: hop.repeated });
        let mut line = format!("{}>{}{}:", frame.src, frame.dst, aprsd_client::Path(via.collect()))
            .into_bytes();
        let info = &frame.info;
        let end = info.iter().rposition(|&b| b != b'\r' && b != b'\n').map_or(0, |n| n + 1);
        line.extend_from_slice(&info[..end]);
        line.extend_from_slice(b"\r\n");
        vec![Action::Output(line)]
    }

    fn on_monitoring(&mut self) -> Vec<Action> {
        Vec::new()
    }

    fn on_monitor_failed(&mut self, why: &str) -> Vec<Action> {
        vec![Action::Output(format!("*** MONITOR FAILED: {why}\r\n").into_bytes())]
    }

    fn on_connect_failed(&mut self, stream: u8, failure: &packetd::Error) -> Vec<Action> {
        match self.links.get_mut(stream as usize) {
            Some(link) if *link == Link::Calling => *link = Link::Down,
            _ => return Vec::new(),
        }
        let said = format!("*** CONNECT FAILED: {failure}\r\n");
        let mut actions = vec![self.output_from(stream, said.as_bytes())];
        if self.mode == Mode::Command {
            actions.push(Action::Output(b"cmd: ".to_vec()));
        }
        actions
    }

    fn on_outstanding(&mut self, _stream: u8, _outstanding: packetd::Outstanding) -> Vec<Action> {
        Vec::new()
    }

    fn on_unproto_sent(&mut self) -> Vec<Action> {
        Vec::new()
    }

    fn on_unproto_failed(&mut self, why: &str) -> Vec<Action> {
        vec![Action::Output(format!("*** UNPROTO FAILED: {why}\r\n").into_bytes())]
    }

    /// Deliver received data to the PTY.
    fn on_data_received(&mut self, stream: u8, data: &[u8]) -> Vec<Action> {
        vec![self.output_from(stream, data)]
    }

    fn on_reset(&mut self, _stream: u8) -> Vec<Action> {
        Vec::new()
    }
}

fn shown(call: &Option<station::Id>) -> String {
    call.as_ref().map(ToString::to_string).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    fn make_session() -> Session {
        Session::new(id("N7LEM"), Streams::new(4).unwrap())
    }

    fn connect(s: &mut Session, call: &str) {
        s.process_input(format!("C {call}\r").as_bytes());
        s.on_connected(s.current_stream());
        s.process_input(b"\x03");
    }

    /// Collect all Output actions into a single byte vector.
    fn collect_output(actions: &[Action]) -> Vec<u8> {
        actions
            .iter()
            .filter_map(|a| if let Action::Output(d) = a { Some(d.clone()) } else { None })
            .flatten()
            .collect()
    }

    #[test]
    fn initial_state() {
        let s = make_session();
        assert_eq!(*s.mode(), Mode::Command);
        assert_eq!(s.current_stream(), 0);
    }

    #[test]
    fn mycall_query() {
        let mut s = make_session();
        let actions = s.process_input(b"MYCALL\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("N7LEM"));
    }

    #[test]
    fn mycall_set() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        assert_eq!(s.process_input(b"MYCALL w1aw-7\r"), vec![Action::Output(b"cmd: ".to_vec())]);
        let actions = s.process_input(b"MYCALL\r");
        assert_eq!(collect_output(&actions), b"MYCALL W1AW-7\r\ncmd: ");
    }

    #[test]
    fn connect_command() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        let actions = s.process_input(b"C VK2DOT\r");
        assert_eq!(
            actions,
            [
                Action::Output(b"*** CONNECTING to VK2DOT\r\n".to_vec()),
                Action::Connect {
                    stream: 0,
                    path: Path { dst: id("VK2DOT"), via: ax25::wire::Path::DIRECT },
                    user: id("N7LEM")
                },
            ]
        );
    }

    #[test]
    fn connect_to_a_bad_callsign_is_refused_at_the_prompt() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        let actions = s.process_input(b"C 1234567890\r");
        let reason = "1234567890".parse::<station::Id>().unwrap_err();
        assert_eq!(
            actions,
            [Action::Output(
                format!("*** BAD DEST CALL: 1234567890: {reason}\r\ncmd: ").into_bytes()
            )]
        );
    }

    #[test]
    fn a_call_goes_through_the_digipeaters_given() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        assert_eq!(
            s.process_input(b"C w1aw v relay,wide2-1\r"),
            [
                Action::Output(b"*** CONNECTING to W1AW VIA RELAY,WIDE2-1\r\n".to_vec()),
                Action::Connect {
                    stream: 0,
                    path: Path {
                        dst: id("W1AW"),
                        via: ax25::wire::Path::new(vec![id("RELAY"), id("WIDE2-1")]).unwrap()
                    },
                    user: id("N7LEM")
                },
            ]
        );
    }

    #[test]
    fn a_call_that_fails_is_reported_and_frees_its_stream() {
        let mut s = Session::new(id("N7LEM"), Streams::new(2).unwrap());
        s.process_input(b"ECHO OFF\r");
        s.process_input(b"C W1AW\r");
        let failure = packetd::Error::Failed("FAILURE_REASON_TIMEOUT".into());
        assert_eq!(
            collect_output(&s.on_connect_failed(0, &failure)),
            b"*** CONNECT FAILED: the call failed: FAILURE_REASON_TIMEOUT\r\ncmd: "
        );
        assert_eq!(
            collect_output(&s.process_input(b"STATUS\r")),
            b"A: DISCONNECTED W1AW\r\nB: DISCONNECTED \r\ncmd: "
        );
    }

    #[test]
    fn a_call_that_fails_in_converse_or_transparent_mode_is_reported_without_a_prompt() {
        for (command, mode) in [("CONV\r", Mode::Converse), ("TRANS\r", Mode::Transparent)] {
            let mut s = make_session();
            s.process_input(b"ECHO OFF\r");
            s.process_input(b"C W1AW\r");
            s.process_input(command.as_bytes());
            let failure = packetd::Error::Failed("FAILURE_REASON_TIMEOUT".into());
            assert_eq!(
                collect_output(&s.on_connect_failed(0, &failure)),
                b"*** CONNECT FAILED: the call failed: FAILURE_REASON_TIMEOUT\r\n"
            );
            assert_eq!(*s.mode(), mode);
        }
    }

    #[test]
    fn a_call_being_placed_holds_its_stream() {
        let mut s = Session::new(id("N7LEM"), Streams::new(2).unwrap());
        s.process_input(b"ECHO OFF\r");
        s.process_input(b"C W1AW\r");
        s.process_input(b"S B\rC KZ2X\r");
        s.on_connected(1);
        s.process_input(b"\x03S A\r");
        assert_eq!(
            collect_output(&s.process_input(b"STATUS\r")),
            b"A: CONNECTING W1AW\r\nB: CONNECTED KZ2X\r\ncmd: "
        );
        assert_eq!(
            collect_output(&s.process_input(b"C KZ2X\r")),
            b"Link state is: CONNECTING to W1AW\r\ncmd: "
        );
        assert_eq!(
            s.process_input(b"D\r"),
            [
                Action::Output(b"*** DISCONNECTING\r\n".to_vec()),
                Action::Disconnect { stream: 0 },
                Action::Output(b"cmd: ".to_vec()),
            ]
        );
        assert_eq!(s.on_connected(0), [Action::Disconnect { stream: 0 }]);
    }

    #[test]
    fn mycall_must_be_a_callsign() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        let actions = s.process_input(b"MYCALL 1234567890\r");
        let reason = "1234567890".parse::<station::Id>().unwrap_err();
        assert_eq!(
            collect_output(&actions),
            format!("?Bad callsign: {reason}\r\ncmd: ").into_bytes()
        );
        let actions = s.process_input(b"MYCALL\r");
        assert_eq!(collect_output(&actions), b"MYCALL N7LEM\r\ncmd: ");
    }

    #[test]
    fn connect_no_args() {
        let mut s = make_session();
        let actions = s.process_input(b"C\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("Need callsign"));
    }

    #[test]
    fn converse_mode() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        connect(&mut s, "VK2DOT");
        s.process_input(b"CONV\r");
        assert_eq!(*s.mode(), Mode::Converse);

        assert_eq!(
            s.process_input(b"hello world\r"),
            vec![Action::SendData { stream: 0, data: b"hello world\r".to_vec() }],
            "a line goes as a packet ending in the carriage return, as a TNC2 sends it"
        );
    }

    #[test]
    fn a_converse_line_is_sent_as_the_octets_that_were_typed() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\rCONV\r");
        assert_eq!(
            s.process_input(b"caf\xE9\r"),
            [Action::Unproto {
                src: id("N7LEM"),
                path: "CQ".parse::<Path>().unwrap(),
                data: b"caf\xE9\r".to_vec(),
            }]
        );
        s.process_input(b"\x03");
        connect(&mut s, "VK2DOT");
        s.process_input(b"CONV\r");
        assert_eq!(
            s.process_input(b"caf\xE9\r"),
            [Action::SendData { stream: 0, data: b"caf\xE9\r".to_vec() }]
        );
    }

    #[test]
    fn converse_escape_via_stream_switch() {
        let mut s = make_session();
        s.process_input(b"CONV\r");
        assert_eq!(*s.mode(), Mode::Converse);

        let actions = s.process_input(b"|");
        assert_eq!(*s.mode(), Mode::Command);
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("cmd:"));
    }

    #[test]
    fn ctrl_c_returns_to_command() {
        let mut s = make_session();
        s.process_input(b"CONV\r");
        s.process_input(b"\x03");
        assert_eq!(*s.mode(), Mode::Command);
    }

    #[test]
    fn transparent_mode() {
        let mut s = make_session();
        connect(&mut s, "VK2DOT");
        s.process_input(b"TRANS\r");
        assert_eq!(*s.mode(), Mode::Transparent);

        let actions = s.process_input(b"\x00\x01\x02");
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::SendData { data, .. } if data == &[0, 1, 2]))
        );
    }

    #[test]
    fn stream_switch() {
        let mut s = make_session();
        s.process_input(b"STREAMSW B\r");
        assert_eq!(s.current_stream(), 1);
    }

    #[test]
    fn stream_switch_out_of_range() {
        let mut s = make_session();
        let actions = s.process_input(b"STREAMSW Z\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("out of range"));
    }

    #[test]
    fn paclen_get_set() {
        let mut s = make_session();
        let actions = s.process_input(b"PACLEN\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("236"));

        s.process_input(b"PACLEN 128\r");
        let actions = s.process_input(b"PACLEN\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("128"));
    }

    #[test]
    fn paclen_is_packetds_and_the_tnc_sends_a_connected_stream_what_was_typed_whole() {
        let mut s = make_session();
        assert_eq!(
            s.greeting(),
            [Action::Paclen("236".parse::<Paclen>().unwrap()), Action::Output(b"cmd: ".to_vec())]
        );
        s.process_input(b"ECHO OFF\r");
        connect(&mut s, "VK2DOT");
        assert_eq!(
            s.process_input(b"PACLEN 4\r"),
            [Action::Paclen("4".parse::<Paclen>().unwrap()), Action::Output(b"cmd: ".to_vec())]
        );
        s.process_input(b"CONV\r");
        let sent = |data: &[u8]| Action::SendData { stream: 0, data: data.to_vec() };
        assert_eq!(s.process_input(b"hello\r"), [sent(b"hello\r")]);
        assert_eq!(s.process_input(b"abcd"), []);
        assert_eq!(s.process_input(b"\r"), [sent(b"abcd\r")]);
        assert_eq!(s.process_input(b"\r"), []);
        s.process_input(b"\x03TRANS\r");
        assert_eq!(s.process_input(b"0123456789"), [sent(b"0123456789")]);
    }

    #[test]
    fn paclen_is_1_to_255_and_0_is_256() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        connect(&mut s, "VK2DOT");
        assert_eq!(collect_output(&s.process_input(b"PACLEN 256\r")), b"?Bad PACLEN: 256\r\ncmd: ");
        assert_eq!(collect_output(&s.process_input(b"PACLEN x\r")), b"?Bad PACLEN: x\r\ncmd: ");
        assert_eq!(collect_output(&s.process_input(b"PACLEN\r")), b"PACLEN 236\r\ncmd: ");
        assert_eq!(
            s.process_input(b"PACLEN 0\r"),
            [Action::Paclen("0".parse::<Paclen>().unwrap()), Action::Output(b"cmd: ".to_vec())]
        );
        assert_eq!(collect_output(&s.process_input(b"PACLEN\r")), b"PACLEN 0\r\ncmd: ");
        assert_eq!("0".parse::<Paclen>().unwrap().get(), 256);
        assert_eq!("255".parse::<Paclen>().unwrap().get(), 255);
        s.process_input(b"TRANS\r");
        let data = [b'x'; 300];
        assert_eq!(s.process_input(&data), [Action::SendData { stream: 0, data: data.to_vec() }]);
    }

    #[test]
    fn converse_mode_on_a_stream_not_connected_sends_ui_frames_to_the_unproto_path() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        assert_eq!(collect_output(&s.process_input(b"UNPROTO\r")), b"UNPROTO CQ\r\ncmd: ");
        assert_eq!(
            collect_output(&s.process_input(b"UNPROTO aprs via wide1-1,wide2-1\r")),
            b"cmd: "
        );
        assert_eq!(
            collect_output(&s.process_input(b"UNPROTO\r")),
            b"UNPROTO APRS VIA WIDE1-1,WIDE2-1\r\ncmd: "
        );
        let path = Path {
            dst: id("APRS"),
            via: ax25::wire::Path::new(vec![id("WIDE1-1"), id("WIDE2-1")]).unwrap(),
        };
        s.process_input(b"PACLEN 4\r");
        s.process_input(b"CONV\r");
        assert_eq!(
            s.process_input(b"hello\r"),
            [
                Action::Unproto { src: id("N7LEM"), path: path.clone(), data: b"hell".to_vec() },
                Action::Unproto { src: id("N7LEM"), path: path.clone(), data: b"o\r".to_vec() },
            ]
        );
        s.process_input(b"\x03MYCALL KZ2X\r");
        s.process_input(b"TRANS\r");
        assert_eq!(
            s.process_input(b"abc"),
            [Action::Unproto { src: id("KZ2X"), path, data: b"abc".to_vec() }]
        );
    }

    #[test]
    fn unproto_must_be_a_path_and_a_ui_frame_not_sent_is_reported() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        let reason = "1234567890".parse::<station::Id>().unwrap_err();
        assert_eq!(
            collect_output(&s.process_input(b"UNPROTO 1234567890\r")),
            format!("?Bad UNPROTO: 1234567890: {reason}\r\ncmd: ").into_bytes()
        );
        assert_eq!(collect_output(&s.process_input(b"UNPROTO\r")), b"UNPROTO CQ\r\ncmd: ");
        assert_eq!(
            collect_output(&s.on_unproto_failed("there is no port named \"hf\"")),
            b"*** UNPROTO FAILED: there is no port named \"hf\"\r\n"
        );
        assert_eq!(s.on_unproto_sent(), []);
    }

    #[test]
    fn reset_hangs_up_every_stream() {
        let mut s = Session::new(id("N7LEM"), Streams::new(3).unwrap());
        s.process_input(b"ECHO OFF\r");
        s.process_input(b"C W1AW\r");
        s.process_input(b"S B\rC KZ2X\r");
        s.on_connected(1);
        s.process_input(b"\x03");
        assert_eq!(
            s.process_input(b"RESET\r"),
            [
                Action::Disconnect { stream: 0 },
                Action::Disconnect { stream: 1 },
                Action::Output(b"TNC reset\r\ncmd: ".to_vec()),
            ]
        );
        assert_eq!(s.on_connected(0), [Action::Disconnect { stream: 0 }]);
    }

    #[test]
    fn echo_toggle() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        assert!(!s.echo);
        // In echo-off mode, typed chars should not be echoed
        let actions = s.process_input(b"a");
        assert!(actions.iter().all(|a| !matches!(a, Action::Output(d) if d == b"a")));
    }

    #[test]
    fn monitor_toggle() {
        let mut s = make_session();
        s.process_input(b"MON ON\r");
        assert!(s.monitor);
        s.process_input(b"MON OFF\r");
        assert!(!s.monitor);
    }

    #[test]
    fn monitor_prints_information_frames_in_tnc2_format() {
        use crate::tnc::fixtures::{i, sabm, ui};
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        let aprs = ui(
            "W1AW",
            "APRS",
            &[("RELAY", true), ("WIDE2-1", true), ("WIDE3-3", false)],
            b"hello\r",
        );
        assert_eq!(s.on_monitored(&aprs), []);
        assert_eq!(
            s.process_input(b"MON ON\r"),
            [Action::Monitor(true), Action::Output(b"cmd: ".to_vec())]
        );
        assert_eq!(s.on_monitoring(), []);
        assert_eq!(
            collect_output(&s.on_monitored(&aprs)),
            b"W1AW>APRS,RELAY,WIDE2-1*,WIDE3-3:hello\r\n"
        );
        assert_eq!(
            collect_output(&s.on_monitored(&i("KZ2X", "W1AW", 2, 5, b"good morning"))),
            b"KZ2X>W1AW:good morning\r\n"
        );
        assert_eq!(s.on_monitored(&sabm("KZ2X", "W1AW")), []);
        assert_eq!(collect_output(&s.process_input(b"MON\r")), b"MONITOR ON\r\ncmd: ");
        assert_eq!(
            s.process_input(b"MON OFF\r"),
            [Action::Monitor(false), Action::Output(b"cmd: ".to_vec())]
        );
        assert_eq!(s.on_monitored(&aprs), []);
        assert_eq!(
            collect_output(&s.on_monitor_failed("packetd refused")),
            b"*** MONITOR FAILED: packetd refused\r\n"
        );
    }

    #[test]
    fn status_command() {
        let mut s = make_session();
        let actions = s.process_input(b"STATUS\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("DISCONNECTED"));
    }

    #[test]
    fn on_connected() {
        let mut s = make_session();
        s.process_input(b"C VK2DOT\r");
        let actions = s.on_connected(0);
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("CONNECTED"));
    }

    #[test]
    fn a_connect_answered_puts_the_tnc_in_converse_mode() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        s.process_input(b"C VK2DOT\r");
        assert_eq!(collect_output(&s.on_connected(0)), b"*** CONNECTED to VK2DOT\r\n");
        assert_eq!(*s.mode(), Mode::Converse);
        assert_eq!(
            s.process_input(b"L\r"),
            [Action::SendData { stream: 0, data: b"L\r".to_vec() }]
        );
    }

    #[test]
    fn on_disconnected_returns_to_command() {
        let mut s = make_session();
        s.links[0] = Link::Up;
        s.mode = Mode::Converse;
        let actions = s.on_disconnected(0);
        assert_eq!(*s.mode(), Mode::Command);
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("DISCONNECTED"));
    }

    fn on_two_streams() -> Session {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        connect(&mut s, "W1AW");
        s.process_input(b"S B\r");
        connect(&mut s, "KZ2X");
        s
    }

    #[test]
    fn a_disconnect_on_another_stream_leaves_the_mode_and_the_line_being_typed() {
        let mut s = on_two_streams();
        s.process_input(b"CONV\r");
        s.process_input(b"hel");
        assert_eq!(collect_output(&s.on_disconnected(0)), b"|A*** DISCONNECTED\r\n");
        assert_eq!(*s.mode(), Mode::Converse);
        assert_eq!(
            s.process_input(b"lo\r"),
            [Action::SendData { stream: 1, data: b"hello\r".to_vec() }]
        );
    }

    #[test]
    fn a_disconnect_drops_the_line_being_typed_to_the_station() {
        let mut s = on_two_streams();
        s.process_input(b"CONV\r");
        s.process_input(b"hel");
        assert_eq!(collect_output(&s.on_disconnected(1)), b"*** DISCONNECTED\r\ncmd: ");
        assert_eq!(collect_output(&s.process_input(b"MYCALL\r")), b"MYCALL N7LEM\r\ncmd: ");
    }

    #[test]
    fn a_disconnect_leaves_transparent_mode() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        connect(&mut s, "W1AW");
        s.process_input(b"TRANS\r");
        assert_eq!(collect_output(&s.on_disconnected(0)), b"*** DISCONNECTED\r\ncmd: ");
        assert_eq!(*s.mode(), Mode::Command);
    }

    #[test]
    fn a_call_answered_on_another_stream_leaves_command_mode_alone() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        s.process_input(b"C W1AW\rS B\r");
        assert_eq!(collect_output(&s.on_connected(0)), b"*** CONNECTED to W1AW\r\n");
        assert_eq!(*s.mode(), Mode::Command);
    }

    #[test]
    fn output_from_another_stream_starts_with_its_letter() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        s.process_input(b"C W1AW\r");
        s.on_connected(0);
        s.process_input(b"\x03S B\rC KZ2X\r");
        assert_eq!(collect_output(&s.on_connected(1)), b"|B*** CONNECTED to KZ2X\r\n");
        assert_eq!(collect_output(&s.on_data_received(1, b"one\r")), b"one\r");
        assert_eq!(collect_output(&s.on_data_received(0, b"two\r")), b"|Atwo\r");
        assert_eq!(collect_output(&s.on_data_received(0, b"three\r")), b"three\r");
        assert_eq!(collect_output(&s.on_lost(1)), b"|B*** DATA LOST from KZ2X\r\n");
    }

    fn in_transparent_mode() -> Session {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        connect(&mut s, "W1AW");
        s.process_input(b"TRANS\r");
        s
    }

    #[test]
    fn three_ctrl_c_between_pauses_leave_transparent_mode() {
        let mut s = in_transparent_mode();
        assert_eq!(s.on_pause(), []);
        for _ in 0..3 {
            assert_eq!(
                s.process_input(b"\x03"),
                [Action::SendData { stream: 0, data: b"\x03".to_vec() }]
            );
        }
        assert_eq!(*s.mode(), Mode::Transparent);
        assert_eq!(collect_output(&s.on_pause()), b"\r\ncmd: ");
        assert_eq!(*s.mode(), Mode::Command);
    }

    #[test]
    fn ctrl_c_without_both_pauses_or_in_another_number_is_data() {
        let mut s = in_transparent_mode();
        s.process_input(b"\x03\x03\x03");
        assert_eq!(s.on_pause(), [], "no pause came first");
        s.process_input(b"\x03\x03\x03x");
        assert_eq!(s.on_pause(), [], "more data followed");
        s.process_input(b"\x03\x03");
        assert_eq!(s.on_pause(), [], "two");
        s.process_input(b"\x03\x03\x03\x03");
        assert_eq!(s.on_pause(), [], "four");
        assert_eq!(*s.mode(), Mode::Transparent);
    }

    #[test]
    fn what_follows_trans_in_one_read_is_data() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        connect(&mut s, "W1AW");
        assert_eq!(
            s.process_input(b"TRANS\ra\x03\r"),
            [Action::SendData { stream: 0, data: b"a\x03\r".to_vec() }]
        );
    }

    #[test]
    fn data_packetd_lost_is_shown_with_who_sent_it() {
        let mut s = make_session();
        s.process_input(b"ECHO OFF\r");
        connect(&mut s, "W1AW");
        assert_eq!(collect_output(&s.on_lost(0)), b"*** DATA LOST from W1AW\r\n");
    }

    #[test]
    fn help_command() {
        let mut s = make_session();
        let actions = s.process_input(b"HELP\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("CONNECT"));
    }

    #[test]
    fn unknown_command() {
        let mut s = make_session();
        let actions = s.process_input(b"XYZZY\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("Unknown"));
    }
}
