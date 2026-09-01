// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! TNC2 command-mode state machine.
//!
//! Implements the TNC2 command set for external software compatibility.
//! Pure state machine with no I/O.

/// TNC operating mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Command mode -- user types TNC commands.
    Command,
    /// Converse mode -- all input sent as data.
    Converse,
    /// Transparent mode -- raw binary pass-through.
    Transparent,
}

/// Actions produced by the TNC2 session.
#[derive(Debug, Clone)]
pub enum Action {
    /// Send text to the PTY (back to the user/application).
    Output(Vec<u8>),
    /// Initiate a connection to a remote station.
    Connect { stream: u8, call: String },
    /// Disconnect the current stream.
    Disconnect { stream: u8 },
    /// Send data on the current stream.
    SendData { stream: u8, data: Vec<u8> },
    /// Transmit a UI frame.
    SendUnproto { data: Vec<u8> },
}

/// A TNC2 session with multi-stream support.
pub struct Session {
    mode: Mode,
    /// MYCALL setting.
    my_id: String,
    /// Number of streams (1..=26, mapped to A..Z).
    num_streams: u8,
    /// Current stream (0-based).
    current_stream: u8,
    /// PACLEN setting.
    paclen: u16,
    /// Stream switch character (default '|' = 0x7C).
    stream_switch_char: u8,
    /// ECHO setting.
    echo: bool,
    /// MONITOR flag.
    monitor: bool,
    /// UNPROTO destination.
    unproto_dest: String,
    /// Per-stream callsign.
    stream_calls: Vec<String>,
    /// Per-stream connected state.
    stream_connected: Vec<bool>,
    /// Line buffer for command/converse mode.
    line_buf: Vec<u8>,
}

impl Session {
    pub fn new(my_id: &str, num_streams: u8) -> Self {
        let num = num_streams.clamp(1, 26) as usize;
        Self {
            mode: Mode::Command,
            my_id: my_id.to_uppercase(),
            num_streams: num as u8,
            current_stream: 0,
            paclen: 236,
            stream_switch_char: b'|',
            echo: true,
            monitor: false,
            unproto_dest: "CQ".into(),
            stream_calls: vec![String::new(); num],
            stream_connected: vec![false; num],
            line_buf: Vec::new(),
        }
    }

    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    pub fn current_stream(&self) -> u8 {
        self.current_stream
    }

    /// Process raw input bytes from the PTY.
    pub fn process_input(&mut self, data: &[u8]) -> Vec<Action> {
        let mut actions = Vec::new();

        if self.mode == Mode::Transparent {
            if !data.is_empty() {
                actions.push(Action::SendData { stream: self.current_stream, data: data.to_vec() });
            }
            return actions;
        }

        for &byte in data {
            // Stream switch character exits converse mode
            if self.mode == Mode::Converse && byte == self.stream_switch_char {
                self.mode = Mode::Command;
                actions.push(Action::Output(b"cmd: ".to_vec()));
                self.line_buf.clear();
                continue;
            }

            if byte == b'\r' || byte == b'\n' {
                let line = String::from_utf8_lossy(&self.line_buf).to_string();
                self.line_buf.clear();

                if self.mode == Mode::Command {
                    actions.append(&mut self.process_command(&line));
                } else {
                    // Converse mode -- send non-empty lines as data
                    if !line.is_empty() {
                        actions.push(Action::SendData {
                            stream: self.current_stream,
                            data: line.into_bytes(),
                        });
                    }
                }
            } else if byte == 0x03 {
                // Ctrl-C returns to command mode
                self.mode = Mode::Command;
                actions.push(Action::Output(b"\r\ncmd: ".to_vec()));
                self.line_buf.clear();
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
            }
        }

        actions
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

        // Commands that handle their own prompt
        match cmd.as_str() {
            "CONNECT" | "C" => return self.cmd_connect(args),
            "DISCONNECT" | "D" => return self.cmd_disconnect(),
            "CONVERS" | "CONV" | "K" => {
                self.mode = Mode::Converse;
                return Vec::new();
            }
            "TRANS" | "T" => {
                self.mode = Mode::Transparent;
                return Vec::new();
            }
            _ => {}
        }

        // Commands that return a response string followed by the prompt
        let response = match cmd.as_str() {
            "MYCALL" | "MY" => self.cmd_mycall(args),
            "MONITOR" | "MON" => self.cmd_monitor(args),
            "ECHO" => self.cmd_echo(args),
            "PACLEN" => self.cmd_paclen(args),
            "UNPROTO" => self.cmd_unproto(args),
            "USERS" => format!("USERS {}\r\n", self.num_streams),
            "STREAMCALL" | "SC" => self.cmd_streamcall(args),
            "STREAMSW" | "S" => self.cmd_streamsw(args),
            "STATUS" => self.cmd_status(),
            "RESET" => self.cmd_reset(),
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
        if args.is_empty() {
            return vec![Action::Output(b"?Need callsign\r\ncmd: ".to_vec())];
        }
        let call = args.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        self.stream_calls[self.current_stream as usize] = call.clone();
        vec![
            Action::Output(format!("*** CONNECTING to {call}\r\n").into_bytes()),
            Action::Connect { stream: self.current_stream, call },
        ]
    }

    fn cmd_disconnect(&mut self) -> Vec<Action> {
        let s = self.current_stream;
        if !self.stream_connected[s as usize] {
            return vec![Action::Output(b"?Not connected\r\ncmd: ".to_vec())];
        }
        self.stream_connected[s as usize] = false;
        vec![
            Action::Output(b"*** DISCONNECTING\r\n".to_vec()),
            Action::Disconnect { stream: s },
            Action::Output(b"cmd: ".to_vec()),
        ]
    }

    fn cmd_mycall(&mut self, args: &str) -> String {
        if args.is_empty() {
            format!("MYCALL {}\r\n", self.my_id)
        } else {
            self.my_id = args.to_ascii_uppercase();
            String::new()
        }
    }

    fn cmd_monitor(&mut self, args: &str) -> String {
        if args.is_empty() {
            let state = if self.monitor { "ON" } else { "OFF" };
            format!("MONITOR {state}\r\n")
        } else {
            self.monitor = args.eq_ignore_ascii_case("ON") || args == "1";
            String::new()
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

    fn cmd_paclen(&mut self, args: &str) -> String {
        if args.is_empty() {
            format!("PACLEN {}\r\n", self.paclen)
        } else {
            self.paclen = args.parse().unwrap_or(self.paclen);
            String::new()
        }
    }

    fn cmd_unproto(&mut self, args: &str) -> String {
        if args.is_empty() {
            format!("UNPROTO {}\r\n", self.unproto_dest)
        } else {
            self.unproto_dest = args.to_ascii_uppercase();
            String::new()
        }
    }

    fn cmd_streamcall(&mut self, args: &str) -> String {
        let s = self.current_stream as usize;
        if s >= self.stream_calls.len() {
            return "?Stream error\r\n".into();
        }
        if args.is_empty() {
            format!("STREAMCALL {}\r\n", self.stream_calls[s])
        } else {
            self.stream_calls[s] = args.to_ascii_uppercase();
            String::new()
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
            let state = if self.stream_connected[i] { "CONNECTED" } else { "DISCONNECTED" };
            out.push_str(&format!("{}: {} {}\r\n", ch, state, self.stream_calls[i]));
        }
        out
    }

    fn cmd_reset(&mut self) -> String {
        for i in 0..self.num_streams as usize {
            self.stream_connected[i] = false;
            self.stream_calls[i].clear();
        }
        "TNC reset\r\n".into()
    }

    /// Notify the session that a connection was established.
    pub fn on_connected(&mut self, stream: u8) -> Vec<Action> {
        if (stream as usize) < self.stream_connected.len() {
            self.stream_connected[stream as usize] = true;
        }
        let call = self.stream_calls.get(stream as usize).cloned().unwrap_or_default();
        vec![Action::Output(format!("*** CONNECTED to {call}\r\n").into_bytes())]
    }

    /// Notify the session that a connection was disconnected.
    pub fn on_disconnected(&mut self, stream: u8) -> Vec<Action> {
        if (stream as usize) < self.stream_connected.len() {
            self.stream_connected[stream as usize] = false;
        }
        let mut actions = vec![Action::Output(b"*** DISCONNECTED\r\n".to_vec())];
        if self.mode == Mode::Converse {
            self.mode = Mode::Command;
            actions.push(Action::Output(b"cmd: ".to_vec()));
        }
        actions
    }

    /// Deliver received data to the PTY.
    pub fn on_data_received(&mut self, _stream: u8, data: &[u8]) -> Vec<Action> {
        vec![Action::Output(data.to_vec())]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_session() -> Session {
        Session::new("N7LEM", 4)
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
        s.process_input(b"MYCALL W1AW\r");
        let actions = s.process_input(b"MYCALL\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("W1AW"));
    }

    #[test]
    fn connect_command() {
        let mut s = make_session();
        let actions = s.process_input(b"C VK2DOT\r");
        assert!(
            actions.iter().any(|a| matches!(a, Action::Connect { call, .. } if call == "VK2DOT"))
        );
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
        s.process_input(b"CONV\r");
        assert_eq!(*s.mode(), Mode::Converse);

        let actions = s.process_input(b"hello world\r");
        assert!(actions.iter().any(|a| matches!(a, Action::SendData { .. })));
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
    fn status_command() {
        let mut s = make_session();
        let actions = s.process_input(b"STATUS\r");
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("DISCONNECTED"));
    }

    #[test]
    fn on_connected() {
        let mut s = make_session();
        s.stream_calls[0] = "VK2DOT".into();
        let actions = s.on_connected(0);
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("CONNECTED"));
    }

    #[test]
    fn on_disconnected_returns_to_command() {
        let mut s = make_session();
        s.stream_connected[0] = true;
        s.mode = Mode::Converse;
        let actions = s.on_disconnected(0);
        assert_eq!(*s.mode(), Mode::Command);
        let output = collect_output(&actions);
        assert!(String::from_utf8_lossy(&output).contains("DISCONNECTED"));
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
