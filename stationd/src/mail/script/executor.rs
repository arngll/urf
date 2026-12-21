// SPDX-License-Identifier: ISC

//! Connect script executor — pure state machine.
//!
//! Driven by external events (line received, timer expired).
//! Produces the lines to send and says what it waits for next.

use std::time::Duration;

use jiff::Timestamp;

use crate::mail::script::types::ScriptCommand;

use crate::mail::script::types::ScriptFlags;

/// Keywords indicating connection failure in remote responses.
const ERROR_KEYWORDS: &[&str] = &[
    "BUSY",
    "FAILURE",
    "SORRY",
    "INVALID",
    "DISCONNECTED",
    "FAILED TO CONNECT",
    "REJECTED",
    "NOT FOUND",
    "TIMEOUT",
    "ERROR",
];

/// Keywords indicating successful connection.
const SUCCESS_KEYWORDS: &[&str] = &[" CONNECTED", "OK", "PACLEN", "###LINK MADE"];

#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    commands: Vec<ScriptCommand>,
}

#[derive(Debug, PartialEq)]
pub enum Running {
    AwaitingLine(AwaitingLine),
    Paused { delay: Duration, then: Ready },
    Interlocked { port: urf::types::port::Num, then: Interlock },
    Done(ScriptFlags),
    Retry { delay: Duration, script: Script },
    Failed(String),
}

#[derive(Debug, PartialEq)]
pub struct AwaitingLine(Run);

#[derive(Debug, PartialEq)]
pub struct Ready(Run);

#[derive(Debug, PartialEq)]
pub struct Interlock(Run);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    /// The interlocked port is free (no active connections).
    Free,
    /// The interlocked port is busy (has active connections).
    Busy,
}

#[derive(Debug, PartialEq)]
struct Run {
    commands: Vec<ScriptCommand>,
    /// Current position in the command list.
    index: usize,
    /// Whether the first Connect has been seen (L4 target).
    first_connect_seen: bool,
    options: Options,
    /// Accumulated flags.
    flags: ScriptFlags,
}

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Options: u8 {
        /// Whether SKIPCON is active.
        const SKIP_CON = 1;
        const SKIP_PROMPT = 1 << 1;
        const NEED_LF = 1 << 2;
    }
}

impl Script {
    pub fn new(commands: Vec<ScriptCommand>) -> Self {
        Self { commands }
    }

    /// Extract the first Connect callsign from the script (the L4 target).
    /// Returns None if no Connect command exists.
    pub fn first_connect_call(&self) -> Option<&str> {
        self.commands.iter().find_map(|cmd| match cmd {
            ScriptCommand::Connect { call } => Some(call.as_str()),
            _ => None,
        })
    }

    /// Start script execution. Checks time bands and emits initial actions.
    ///
    /// `now` is used for TIMES checks.
    pub fn start(self, now: Timestamp) -> (Vec<Vec<u8>>, Running) {
        // Check for TIMES restriction at the start
        for cmd in &self.commands {
            if let ScriptCommand::Times(band) = cmd
                && !band.admits(now)
            {
                return (Vec::new(), Running::Failed("Outside time band".into()));
            }
        }
        Run {
            commands: self.commands,
            index: 0,
            first_connect_seen: false,
            options: Options::empty(),
            flags: ScriptFlags::default(),
        }
        .advance()
    }
}

impl AwaitingLine {
    /// Called when a line of text is received from the remote.
    pub fn line(self, line: &str) -> (Vec<Vec<u8>>, Running) {
        let upper = line.to_ascii_uppercase();

        // Check for error keywords
        for keyword in ERROR_KEYWORDS {
            if upper.contains(keyword) {
                // Look for ELSE DELAY in remaining commands
                return (Vec::new(), self.0.handle_error());
            }
        }

        // Check for success keywords
        for keyword in SUCCESS_KEYWORDS {
            if upper.contains(keyword) {
                return self.0.advance();
            }
        }

        // Neither error nor success — keep waiting
        (Vec::new(), Running::AwaitingLine(self))
    }
}

impl Ready {
    /// Called when a timer expires (from PAUSE or retry delay).
    pub fn elapsed(self) -> (Vec<Vec<u8>>, Running) {
        self.0.advance()
    }
}

impl Interlock {
    pub fn found(self, port: Port) -> (Vec<Vec<u8>>, Running) {
        match port {
            Port::Free => self.0.advance(),
            Port::Busy => (Vec::new(), Running::Failed("Interlocked port is busy".into())),
        }
    }
}

impl Run {
    /// Advance through commands, producing actions until we need to wait.
    fn advance(mut self) -> (Vec<Vec<u8>>, Running) {
        let mut sends = Vec::new();

        while self.index < self.commands.len() {
            let cmd = self.commands[self.index].clone();
            self.index += 1;

            match cmd {
                ScriptCommand::Times(_) => {
                    // Already checked in start(), skip
                }

                ScriptCommand::Connect { call } => {
                    if self.first_connect_seen {
                        // Subsequent connect = send as raw text through session
                        sends.push(self.line(&format!("C {call}")));
                        if self.options.contains(Options::SKIP_CON) {
                            // SKIPCON — don't wait for response
                            continue;
                        }
                        return (sends, Running::AwaitingLine(AwaitingLine(self)));
                    } else {
                        // First connect = L4 target (already connected by caller)
                        self.first_connect_seen = true;
                    }
                }

                ScriptCommand::ElseDelay { .. } => {
                    // ELSE DELAY is only triggered on error, skip during normal flow
                }

                ScriptCommand::Pause { delay } => {
                    return (sends, Running::Paused { delay, then: Ready(self) });
                }

                ScriptCommand::MsgType(filter) => {
                    self.flags.msg_filter = Some(filter);
                }

                ScriptCommand::SkipCon => {
                    self.options.insert(Options::SKIP_CON);
                }

                ScriptCommand::SkipPrompt => {
                    self.options.insert(Options::SKIP_PROMPT);
                }

                ScriptCommand::TextForwarding => {
                    self.flags.text_forwarding = true;
                }

                ScriptCommand::Interlock { port } => {
                    return (sends, Running::Interlocked { port, then: Interlock(self) });
                }

                ScriptCommand::IdleTime { idle } => {
                    self.flags.idle_time = Some(idle);
                }

                ScriptCommand::NeedLf => {
                    self.options.insert(Options::NEED_LF);
                }

                ScriptCommand::Raw { text } => {
                    if !text.is_empty() {
                        sends.push(self.line(&text));
                        if self.options.contains(Options::SKIP_PROMPT) {
                            continue;
                        }
                        // Wait for response after sending raw text
                        return (sends, Running::AwaitingLine(AwaitingLine(self)));
                    }
                }
            }
        }

        // All commands processed — script is done
        (sends, Running::Done(self.flags))
    }

    fn line(&self, text: &str) -> Vec<u8> {
        let ending = if self.options.contains(Options::NEED_LF) { "\r\n" } else { "\r" };
        format!("{text}{ending}").into_bytes()
    }

    /// Handle an error response — look for ELSE DELAY, otherwise abort.
    fn handle_error(mut self) -> Running {
        // Search forward for ELSE DELAY
        while self.index < self.commands.len() {
            let cmd = &self.commands[self.index];
            self.index += 1;

            if let ScriptCommand::ElseDelay { delay } = cmd {
                return Running::Retry {
                    delay: *delay,
                    script: Script { commands: self.commands },
                };
            }
        }

        // No ELSE DELAY found — abort
        Running::Failed("Connection failed, no ELSE DELAY".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::script::parser::parse_script;
    use crate::mail::script::types::MsgTypeFilter;

    const NOON: Timestamp = Timestamp::constant(12 * 3600, 0);

    fn script(lines: &[&str]) -> Script {
        Script::new(parse_script(&lines.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>()))
    }

    fn started(lines: &[&str]) -> (Vec<Vec<u8>>, Running) {
        script(lines).start(NOON)
    }

    fn waiting(running: Running) -> AwaitingLine {
        match running {
            Running::AwaitingLine(waiting) => waiting,
            other => panic!("not waiting for a line: {other:?}"),
        }
    }

    fn ready(running: Running) -> Ready {
        match running {
            Running::Paused { then, .. } => then,
            other => panic!("not paused: {other:?}"),
        }
    }

    fn interlocked(running: Running) -> Interlock {
        match running {
            Running::Interlocked { then, .. } => then,
            other => panic!("not interlocked: {other:?}"),
        }
    }

    #[test]
    fn an_empty_script_is_done_at_once() {
        assert_eq!(started(&[]), (vec![], Running::Done(ScriptFlags::default())));
    }

    #[test]
    fn the_first_connect_is_the_call_the_runner_places() {
        let one = script(&["C W1AW"]);
        assert_eq!(one.first_connect_call(), Some("W1AW"));
        assert_eq!(one.start(NOON), (vec![], Running::Done(ScriptFlags::default())));
        assert_eq!(script(&[]).first_connect_call(), None);
        assert_eq!(script(&["NEEDLF", "TEXTFORWARDING"]).first_connect_call(), None);
    }

    #[test]
    fn a_later_connect_is_sent_and_answered() {
        let two = script(&["C RELAY", "C W1AW"]);
        assert_eq!(two.first_connect_call(), Some("RELAY"));
        let (sends, running) = two.start(NOON);
        assert_eq!(sends, [b"C W1AW\r".to_vec()]);
        assert_eq!(
            waiting(running).line("W1AW CONNECTED to RELAY"),
            (vec![], Running::Done(ScriptFlags::default()))
        );
    }

    #[test]
    fn an_error_line_retries_after_else_delay_or_fails_without_one() {
        let (_, running) = started(&["C RELAY", "C W1AW", "ELSE DELAY 300"]);
        let (sends, retry) = waiting(running).line("BUSY from W1AW");
        assert_eq!(sends, Vec::<Vec<u8>>::new());
        assert_eq!(
            retry,
            Running::Retry {
                delay: Duration::from_secs(300),
                script: script(&["C RELAY", "C W1AW", "ELSE DELAY 300"])
            }
        );

        let (_, running) = started(&["C RELAY", "C W1AW"]);
        assert_eq!(
            waiting(running).line("FAILURE connecting to W1AW"),
            (vec![], Running::Failed("Connection failed, no ELSE DELAY".into()))
        );
    }

    #[test]
    fn a_retry_starts_the_script_over() {
        let (_, running) = started(&["C RELAY", "C W1AW", "ELSE DELAY 30"]);
        let Running::Retry { delay, script } = waiting(running).line("BUSY").1 else {
            panic!("no retry")
        };
        assert_eq!(delay, Duration::from_secs(30));
        let (sends, running) = script.start(NOON);
        assert_eq!(sends, [b"C W1AW\r".to_vec()]);
        assert!(matches!(running, Running::AwaitingLine(_)));
    }

    #[test]
    fn times_admits_the_band_and_refuses_outside_it() {
        assert!(matches!(started(&["TIMES 0800 2300", "C W1AW"]).1, Running::Done(_)));
        assert_eq!(
            script(&["TIMES 0800 2300", "C W1AW"]).start(Timestamp::constant(3 * 3600, 0)),
            (vec![], Running::Failed("Outside time band".into()))
        );
    }

    #[test]
    fn pause_waits_then_goes_on() {
        let (sends, running) = started(&["C RELAY", "PAUSE 5", "C W1AW"]);
        assert_eq!(sends, Vec::<Vec<u8>>::new());
        assert!(
            matches!(running, Running::Paused { delay, .. } if delay == Duration::from_secs(5))
        );
        let (sends, running) = ready(running).elapsed();
        assert_eq!(sends, [b"C W1AW\r".to_vec()]);
        assert!(matches!(running, Running::AwaitingLine(_)));
    }

    #[test]
    fn skipcon_sends_the_connect_without_waiting() {
        assert_eq!(
            started(&["C RELAY", "SKIPCON", "C W1AW"]),
            (vec![b"C W1AW\r".to_vec()], Running::Done(ScriptFlags::default()))
        );
    }

    #[test]
    fn the_flags_accumulate_and_msgtype_r_means_nothing() {
        assert_eq!(
            started(&[
                "C W1AW",
                "TEXTFORWARDING",
                "NEEDLF",
                "MSGTYPE B P",
                "IDLETIME 300",
                "SKIPPROMPT"
            ]),
            (
                vec![],
                Running::Done(ScriptFlags {
                    text_forwarding: true,
                    msg_filter: Some(MsgTypeFilter::from_letters("BP")),
                    idle_time: Some(Duration::from_secs(300)),
                })
            )
        );
        assert_eq!(
            started(&["C W1AW", "MSGTYPE B P T R"]),
            (
                vec![],
                Running::Done(ScriptFlags {
                    text_forwarding: false,
                    msg_filter: Some(MsgTypeFilter::from_letters("BPT")),
                    idle_time: None,
                })
            )
        );
    }

    #[test]
    fn needlf_ends_the_lines_the_script_sends_with_crlf() {
        let (sends, _) = started(&["C RELAY", "NEEDLF", "C W1AW"]);
        assert_eq!(sends, [b"C W1AW\r\n".to_vec()]);
    }

    #[test]
    fn a_raw_line_is_sent_and_waits_unless_skipprompt() {
        let (sends, running) = started(&["C RELAY", "BBS"]);
        assert_eq!(sends, [b"BBS\r".to_vec()]);
        assert_eq!(
            waiting(running).line("OK connected to BBS"),
            (vec![], Running::Done(ScriptFlags::default()))
        );
        assert_eq!(
            started(&["C RELAY", "SKIPPROMPT", "BBS"]),
            (vec![b"BBS\r".to_vec()], Running::Done(ScriptFlags::default()))
        );
    }

    #[test]
    fn success_and_error_keywords_are_told_apart_and_anything_else_is_ignored() {
        for keyword in [" CONNECTED", "OK", "PACLEN", "###LINK MADE"] {
            let (_, running) = started(&["C RELAY", "C W1AW"]);
            assert!(
                matches!(waiting(running).line(&format!("W1AW{keyword}")).1, Running::Done(_)),
                "{keyword}"
            );
        }
        for keyword in ["BUSY", "FAILURE", "SORRY", "DISCONNECTED", "REJECTED"] {
            let (_, running) = started(&["C RELAY", "C W1AW"]);
            assert!(
                matches!(waiting(running).line(&format!("W1AW {keyword}")).1, Running::Failed(_)),
                "{keyword}"
            );
        }
        let (_, running) = started(&["C RELAY", "C W1AW"]);
        let (sends, running) = waiting(running).line("Welcome to RELAY node");
        assert_eq!(sends, Vec::<Vec<u8>>::new());
        assert!(matches!(running, Running::AwaitingLine(_)));
    }

    #[test]
    fn a_multi_hop_script_pauses_between_connects() {
        let (sends, running) = started(&[
            "TIMES 0800 2300",
            "C RELAY",
            "PAUSE 2",
            "C NODE2",
            "PAUSE 2",
            "C W1AW",
            "ELSE DELAY 300",
        ]);
        assert_eq!(sends, Vec::<Vec<u8>>::new());
        assert!(
            matches!(running, Running::Paused { delay, .. } if delay == Duration::from_secs(2))
        );
        let (sends, running) = ready(running).elapsed();
        assert_eq!(sends, [b"C NODE2\r".to_vec()]);
        let (sends, running) = waiting(running).line("NODE2 CONNECTED to RELAY");
        assert_eq!(sends, Vec::<Vec<u8>>::new());
        assert!(
            matches!(running, Running::Paused { delay, .. } if delay == Duration::from_secs(2))
        );
        let (sends, running) = ready(running).elapsed();
        assert_eq!(sends, [b"C W1AW\r".to_vec()]);
        assert_eq!(
            waiting(running).line("W1AW CONNECTED"),
            (vec![], Running::Done(ScriptFlags::default()))
        );
    }

    #[test]
    fn an_interlock_goes_on_when_the_port_is_free_and_fails_when_busy() {
        let (sends, running) = started(&["C RELAY", "INTERLOCK 2", "C W1AW"]);
        assert_eq!(sends, Vec::<Vec<u8>>::new());
        assert!(
            matches!(running, Running::Interlocked { port, .. } if port == urf::types::port::Num::new(2).unwrap())
        );
        let (sends, running) = interlocked(running).found(Port::Free);
        assert_eq!(sends, [b"C W1AW\r".to_vec()]);
        assert!(matches!(running, Running::AwaitingLine(_)));

        let (_, running) = started(&["C RELAY", "INTERLOCK 2", "C W1AW"]);
        assert_eq!(
            interlocked(running).found(Port::Busy),
            (vec![], Running::Failed("Interlocked port is busy".into()))
        );
    }
}
