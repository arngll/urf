// SPDX-License-Identifier: MIT

//! Connect script executor — pure state machine.
//!
//! Driven by external events (connected, line received, timer expired).
//! Produces actions for the caller to dispatch (send data, timers, and so on).

use crate::mail::script::parser::check_time_band;
use crate::mail::script::types::{MsgTypeFilter, ScriptCommand, ScriptFlags};

/// Script executor states.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptState {
    /// Not yet started.
    Init,
    /// Waiting for a response line (success or error detection).
    WaitingResponse,
    /// Paused — waiting for timer to expire.
    Paused,
    /// Script completed successfully.
    Done,
    /// Script failed.
    Failed,
    /// Script skipped (e.g., time band restriction).
    Skipped,
}

/// Actions produced by the script executor.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptAction {
    /// Send raw data through the session.
    Send(Vec<u8>),
    /// Start a timer (seconds). On expiry, call `on_timer_expired()`.
    StartTimer(u32),
    /// Script wants to retry after a delay. Caller should wait, then restart.
    RetryAfterDelay { seconds: u32 },
    /// Script completed — flags accumulated during execution.
    ScriptDone { flags: ScriptFlags },
    /// Script failed — abort the session.
    Abort { reason: String },
    /// Check if a port has active connections (INTERLOCK command).
    /// Caller should check the port and call on_interlock_free() or on_interlock_busy().
    CheckInterlock { port: u16 },
}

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

/// The script executor state machine.
pub struct ScriptExecutor {
    commands: Vec<ScriptCommand>,
    state: ScriptState,
    /// Current position in the command list.
    index: usize,
    /// Whether the first Connect has been seen (L4 target).
    first_connect_seen: bool,
    /// Whether SKIPCON is active.
    skip_con: bool,
    skip_prompt: bool,
    need_lf: bool,
    /// Accumulated flags.
    flags: ScriptFlags,
}

impl ScriptExecutor {
    /// Create a new executor with parsed commands.
    pub fn new(commands: Vec<ScriptCommand>) -> Self {
        Self {
            commands,
            state: ScriptState::Init,
            index: 0,
            first_connect_seen: false,
            skip_con: false,
            skip_prompt: false,
            need_lf: false,
            flags: ScriptFlags::default(),
        }
    }

    /// Get the current state.
    pub fn state(&self) -> &ScriptState {
        &self.state
    }

    /// Get the accumulated flags.
    pub fn flags(&self) -> &ScriptFlags {
        &self.flags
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
    /// `now_secs_since_midnight` is used for TIMES checks.
    pub fn start(&mut self, now_secs_since_midnight: u32) -> Vec<ScriptAction> {
        self.state = ScriptState::Init;
        self.index = 0;
        self.first_connect_seen = false;
        self.skip_con = false;
        self.skip_prompt = false;
        self.need_lf = false;
        self.flags = ScriptFlags::default();

        // Check for TIMES restriction at the start
        for cmd in &self.commands {
            if let ScriptCommand::Times { start_hhmm, end_hhmm } = cmd
                && !check_time_band(*start_hhmm, *end_hhmm, now_secs_since_midnight)
            {
                self.state = ScriptState::Skipped;
                return vec![ScriptAction::Abort { reason: "Outside time band".into() }];
            }
        }

        // Process commands until we need to wait
        self.advance()
    }

    /// Called when a line of text is received from the remote.
    pub fn on_line_received(&mut self, line: &str) -> Vec<ScriptAction> {
        if self.state != ScriptState::WaitingResponse {
            return Vec::new();
        }

        let upper = line.to_ascii_uppercase();

        // Check for error keywords
        for keyword in ERROR_KEYWORDS {
            if upper.contains(keyword) {
                // Look for ELSE DELAY in remaining commands
                return self.handle_error();
            }
        }

        // Check for success keywords
        for keyword in SUCCESS_KEYWORDS {
            if upper.contains(keyword) {
                return self.advance();
            }
        }

        // Neither error nor success — keep waiting
        Vec::new()
    }

    /// Called when the interlocked port is free (no active connections).
    pub fn on_interlock_free(&mut self) -> Vec<ScriptAction> {
        if self.state != ScriptState::WaitingResponse {
            return Vec::new();
        }
        self.advance()
    }

    /// Called when the interlocked port is busy (has active connections).
    pub fn on_interlock_busy(&mut self) -> Vec<ScriptAction> {
        self.state = ScriptState::Failed;
        vec![ScriptAction::Abort { reason: "Interlocked port is busy".into() }]
    }

    /// Called when a timer expires (from PAUSE or retry delay).
    pub fn on_timer_expired(&mut self) -> Vec<ScriptAction> {
        if self.state != ScriptState::Paused {
            return Vec::new();
        }
        self.advance()
    }

    /// Advance through commands, producing actions until we need to wait.
    fn advance(&mut self) -> Vec<ScriptAction> {
        let mut actions = Vec::new();

        while self.index < self.commands.len() {
            let cmd = self.commands[self.index].clone();
            self.index += 1;

            match cmd {
                ScriptCommand::Times { .. } => {
                    // Already checked in start(), skip
                    continue;
                }

                ScriptCommand::Connect { call } => {
                    if !self.first_connect_seen {
                        // First connect = L4 target (already connected by caller)
                        self.first_connect_seen = true;
                        // The caller already did L4Connect, just continue
                        continue;
                    } else {
                        // Subsequent connect = send as raw text through session
                        actions.push(ScriptAction::Send(self.line(&format!("C {call}"))));
                        if self.skip_con {
                            // SKIPCON — don't wait for response
                            continue;
                        }
                        self.state = ScriptState::WaitingResponse;
                        return actions;
                    }
                }

                ScriptCommand::ElseDelay { .. } => {
                    // ELSE DELAY is only triggered on error, skip during normal flow
                    continue;
                }

                ScriptCommand::Pause { seconds } => {
                    self.state = ScriptState::Paused;
                    actions.push(ScriptAction::StartTimer(seconds));
                    return actions;
                }

                ScriptCommand::MsgType { send_b, send_p, send_t } => {
                    self.flags.msg_filter = Some(MsgTypeFilter { send_b, send_p, send_t });
                    continue;
                }

                ScriptCommand::SkipCon => {
                    self.skip_con = true;
                    continue;
                }

                ScriptCommand::SkipPrompt => {
                    self.skip_prompt = true;
                    continue;
                }

                ScriptCommand::TextForwarding => {
                    self.flags.text_forwarding = true;
                    continue;
                }

                ScriptCommand::Interlock { port } => {
                    // Emit a CheckInterlock action — the caller must check if
                    // the specified port has active connections. If it does,
                    // the caller should call on_interlock_busy() to abort.
                    // If not, the caller should call on_interlock_free() to continue.
                    self.state = ScriptState::WaitingResponse;
                    actions.push(ScriptAction::CheckInterlock { port });
                    return actions;
                }

                ScriptCommand::IdleTime { seconds } => {
                    self.flags.idle_time = Some(seconds);
                    continue;
                }

                ScriptCommand::NeedLf => {
                    self.need_lf = true;
                    continue;
                }

                ScriptCommand::Raw { text } => {
                    if !text.is_empty() {
                        actions.push(ScriptAction::Send(self.line(&text)));
                        if self.skip_prompt {
                            continue;
                        }
                        // Wait for response after sending raw text
                        self.state = ScriptState::WaitingResponse;
                        return actions;
                    }
                    continue;
                }
            }
        }

        // All commands processed — script is done
        self.state = ScriptState::Done;
        actions.push(ScriptAction::ScriptDone { flags: self.flags.clone() });
        actions
    }

    fn line(&self, text: &str) -> Vec<u8> {
        let ending = if self.need_lf { "\r\n" } else { "\r" };
        format!("{text}{ending}").into_bytes()
    }

    /// Handle an error response — look for ELSE DELAY, otherwise abort.
    fn handle_error(&mut self) -> Vec<ScriptAction> {
        // Search forward for ELSE DELAY
        while self.index < self.commands.len() {
            let cmd = &self.commands[self.index];
            self.index += 1;

            if let ScriptCommand::ElseDelay { seconds } = cmd {
                self.state = ScriptState::Failed;
                return vec![ScriptAction::RetryAfterDelay { seconds: *seconds }];
            }
        }

        // No ELSE DELAY found — abort
        self.state = ScriptState::Failed;
        vec![ScriptAction::Abort { reason: "Connection failed, no ELSE DELAY".into() }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::script::parser::parse_script;

    #[test]
    fn empty_script() {
        let mut exec = ScriptExecutor::new(vec![]);
        let actions = exec.start(12 * 3600);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::ScriptDone { .. }));
        assert_eq!(*exec.state(), ScriptState::Done);
    }

    #[test]
    fn single_connect_script() {
        let cmds = parse_script(&["C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        // first_connect_call should return W1AW
        assert_eq!(exec.first_connect_call(), Some("W1AW"));

        let actions = exec.start(12 * 3600);
        // First connect is consumed (caller handles L4), so script is done
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::ScriptDone { .. }));
    }

    #[test]
    fn multi_hop_connect() {
        let cmds = parse_script(&["C RELAY".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        assert_eq!(exec.first_connect_call(), Some("RELAY"));

        let actions = exec.start(12 * 3600);
        // First connect consumed; second sends "C W1AW\r" and waits
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::Send(_)));
        assert_eq!(*exec.state(), ScriptState::WaitingResponse);

        // Simulate success response
        let actions = exec.on_line_received("W1AW CONNECTED to RELAY");
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::ScriptDone { .. }));
    }

    #[test]
    fn error_triggers_else_delay() {
        let cmds = parse_script(&["C RELAY".into(), "C W1AW".into(), "ELSE DELAY 300".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        exec.start(12 * 3600);

        // Simulate error
        let actions = exec.on_line_received("BUSY from W1AW");
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::RetryAfterDelay { seconds: 300 }));
    }

    #[test]
    fn error_no_else_aborts() {
        let cmds = parse_script(&["C RELAY".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        exec.start(12 * 3600);

        let actions = exec.on_line_received("FAILURE connecting to W1AW");
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::Abort { .. }));
    }

    #[test]
    fn times_in_band() {
        let cmds = parse_script(&["TIMES 0800 2300".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        let actions = exec.start(12 * 3600); // noon
        // Should proceed
        assert!(matches!(actions.last(), Some(ScriptAction::ScriptDone { .. })));
    }

    #[test]
    fn times_out_of_band() {
        let cmds = parse_script(&["TIMES 0800 2300".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        let actions = exec.start(3 * 3600); // 3 AM
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::Abort { .. }));
        assert_eq!(*exec.state(), ScriptState::Skipped);
    }

    #[test]
    fn pause_command() {
        let cmds = parse_script(&["C RELAY".into(), "PAUSE 5".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        let actions = exec.start(12 * 3600);
        // First connect consumed, then PAUSE
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::StartTimer(5)));
        assert_eq!(*exec.state(), ScriptState::Paused);

        // Timer expires
        let actions = exec.on_timer_expired();
        // Should send C W1AW
        assert!(!actions.is_empty());
        assert!(matches!(actions[0], ScriptAction::Send(_)));
    }

    #[test]
    fn skipcon_flag() {
        let cmds = parse_script(&["C RELAY".into(), "SKIPCON".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        let actions = exec.start(12 * 3600);
        // With SKIPCON, the second Connect sends but doesn't wait for response
        // So we get Send + ScriptDone
        assert_eq!(actions.len(), 2);
        assert!(matches!(actions[0], ScriptAction::Send(_)));
        assert!(matches!(actions[1], ScriptAction::ScriptDone { .. }));
    }

    #[test]
    fn flag_accumulation() {
        let cmds = parse_script(&[
            "C W1AW".into(),
            "TEXTFORWARDING".into(),
            "NEEDLF".into(),
            "MSGTYPE B P".into(),
            "IDLETIME 300".into(),
            "SKIPPROMPT".into(),
        ]);
        let mut exec = ScriptExecutor::new(cmds);
        let actions = exec.start(12 * 3600);

        // All flags are immediate, so done
        assert!(matches!(actions.last(), Some(ScriptAction::ScriptDone { .. })));

        if let ScriptAction::ScriptDone { flags } = &actions.last().unwrap() {
            assert!(flags.text_forwarding);
            assert_eq!(flags.idle_time, Some(300));
            let filter = flags.msg_filter.as_ref().unwrap();
            assert!(filter.send_b);
            assert!(filter.send_p);
            assert!(!filter.send_t);
        }
    }

    #[test]
    fn msgtype_r_is_accepted_and_the_turn_is_given_anyway() {
        let cmds = parse_script(&["C W1AW".into(), "MSGTYPE B P T R".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        let actions = exec.start(12 * 3600);
        let Some(ScriptAction::ScriptDone { flags }) = actions.last() else {
            panic!("{actions:?}")
        };
        assert_eq!(
            flags.msg_filter,
            Some(MsgTypeFilter { send_b: true, send_p: true, send_t: true })
        );
    }

    #[test]
    fn needlf_ends_the_lines_the_script_sends_with_crlf() {
        let cmds = parse_script(&["C RELAY".into(), "NEEDLF".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        assert_eq!(exec.start(12 * 3600), vec![ScriptAction::Send(b"C W1AW\r\n".to_vec())]);
    }

    #[test]
    fn skipprompt_sends_raw_text_without_waiting() {
        let cmds = parse_script(&["C RELAY".into(), "SKIPPROMPT".into(), "BBS".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        assert_eq!(
            exec.start(12 * 3600),
            vec![
                ScriptAction::Send(b"BBS\r".to_vec()),
                ScriptAction::ScriptDone { flags: ScriptFlags::default() }
            ]
        );
    }

    #[test]
    fn a_retry_starts_the_script_over() {
        let cmds = parse_script(&["C RELAY".into(), "C W1AW".into(), "ELSE DELAY 30".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        assert_eq!(exec.start(12 * 3600), vec![ScriptAction::Send(b"C W1AW\r".to_vec())]);
        assert_eq!(
            exec.on_line_received("BUSY from W1AW"),
            vec![ScriptAction::RetryAfterDelay { seconds: 30 }]
        );
        assert_eq!(exec.start(12 * 3600), vec![ScriptAction::Send(b"C W1AW\r".to_vec())]);
        assert_eq!(*exec.state(), ScriptState::WaitingResponse);
    }

    #[test]
    fn raw_command_sends_and_waits() {
        let cmds = parse_script(&["C RELAY".into(), "BBS".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        let actions = exec.start(12 * 3600);
        // Sends "BBS\r" and waits for response
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::Send(_)));
        assert_eq!(*exec.state(), ScriptState::WaitingResponse);

        // Success response
        let actions = exec.on_line_received("OK connected to BBS");
        assert!(matches!(actions.last(), Some(ScriptAction::ScriptDone { .. })));
    }

    #[test]
    fn success_keywords() {
        let cmds = parse_script(&["C RELAY".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        exec.start(12 * 3600);

        // Test various success keywords
        for keyword in &[" CONNECTED", "OK", "PACLEN", "###LINK MADE"] {
            let mut exec2 = ScriptExecutor::new(parse_script(&["C RELAY".into(), "C W1AW".into()]));
            exec2.start(12 * 3600);
            let actions = exec2.on_line_received(&format!("W1AW{}", keyword));
            assert!(!actions.is_empty(), "Should advance on '{}'", keyword);
        }
    }

    #[test]
    fn error_keywords() {
        for keyword in &["BUSY", "FAILURE", "SORRY", "DISCONNECTED", "REJECTED"] {
            let mut exec = ScriptExecutor::new(parse_script(&["C RELAY".into(), "C W1AW".into()]));
            exec.start(12 * 3600);
            let actions = exec.on_line_received(&format!("W1AW {}", keyword));
            assert!(!actions.is_empty(), "Should handle error on '{}'", keyword);
        }
    }

    #[test]
    fn unrecognized_line_ignored() {
        let cmds = parse_script(&["C RELAY".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        exec.start(12 * 3600);

        // Random text — not error or success
        let actions = exec.on_line_received("Welcome to RELAY node");
        assert!(actions.is_empty());
        assert_eq!(*exec.state(), ScriptState::WaitingResponse);
    }

    #[test]
    fn multi_hop_with_pause() {
        let cmds = parse_script(&[
            "TIMES 0800 2300".into(),
            "C RELAY".into(),
            "PAUSE 2".into(),
            "C NODE2".into(),
            "PAUSE 2".into(),
            "C W1AW".into(),
            "ELSE DELAY 300".into(),
        ]);
        let mut exec = ScriptExecutor::new(cmds);

        // Start at noon
        let actions = exec.start(12 * 3600);
        // TIMES ok, first connect consumed, PAUSE 2
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::StartTimer(2)));

        // Timer expires → sends "C NODE2\r", waits
        let actions = exec.on_timer_expired();
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::Send(_)));

        // Success → PAUSE 2
        let actions = exec.on_line_received("NODE2 CONNECTED to RELAY");
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::StartTimer(2)));

        // Timer expires → sends "C W1AW\r", waits
        let actions = exec.on_timer_expired();
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::Send(_)));

        // Success → done (ELSE DELAY skipped in normal flow)
        let actions = exec.on_line_received("W1AW CONNECTED");
        assert!(matches!(actions.last(), Some(ScriptAction::ScriptDone { .. })));
    }

    #[test]
    fn first_connect_call_empty_script() {
        let exec = ScriptExecutor::new(vec![]);
        assert_eq!(exec.first_connect_call(), None);
    }

    #[test]
    fn first_connect_call_no_connect() {
        let cmds = parse_script(&["NEEDLF".into(), "TEXTFORWARDING".into()]);
        let exec = ScriptExecutor::new(cmds);
        assert_eq!(exec.first_connect_call(), None);
    }

    #[test]
    fn interlock_port_free_continues() {
        let cmds = parse_script(&["C RELAY".into(), "INTERLOCK 2".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        let actions = exec.start(12 * 3600);
        // Should emit CheckInterlock
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::CheckInterlock { port: 2 }));

        // Port is free — continue
        let actions = exec.on_interlock_free();
        // Should send "C W1AW\r" and wait
        assert!(!actions.is_empty());
        assert!(matches!(actions[0], ScriptAction::Send(_)));
    }

    #[test]
    fn interlock_port_busy_aborts() {
        let cmds = parse_script(&["C RELAY".into(), "INTERLOCK 2".into(), "C W1AW".into()]);
        let mut exec = ScriptExecutor::new(cmds);
        exec.start(12 * 3600);

        // Port is busy — abort
        let actions = exec.on_interlock_busy();
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], ScriptAction::Abort { .. }));
        if let ScriptAction::Abort { reason } = &actions[0] {
            assert!(reason.contains("busy"));
        }
        assert_eq!(*exec.state(), ScriptState::Failed);
    }
}
