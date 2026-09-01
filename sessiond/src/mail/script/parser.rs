// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Connect script parser — converts raw script strings into typed commands.

use crate::mail::script::types::ScriptCommand;

/// Parse a list of raw script lines into typed commands.
pub fn parse_script(lines: &[String]) -> Vec<ScriptCommand> {
    lines.iter().map(|line| parse_line(line)).collect()
}

/// Parse a single script line into a command.
fn parse_line(line: &str) -> ScriptCommand {
    let line = line.trim();
    let upper = line.to_ascii_uppercase();
    let parts: Vec<&str> = line.split_whitespace().collect();

    if parts.is_empty() {
        return ScriptCommand::Raw { text: String::new() };
    }

    let cmd = parts[0].to_ascii_uppercase();

    // TIMES start end (HHMM format)
    if cmd == "TIMES"
        && parts.len() >= 3
        && let (Ok(start), Ok(end)) = (parts[1].parse::<u16>(), parts[2].parse::<u16>())
    {
        return ScriptCommand::Times { start_hhmm: start, end_hhmm: end };
    }

    // C or CONNECT call
    if (cmd == "C" || cmd == "CONNECT") && parts.len() >= 2 {
        return ScriptCommand::Connect { call: parts[1].to_ascii_uppercase() };
    }

    // ELSE DELAY seconds (or just ELSE n)
    if cmd == "ELSE" && parts.len() >= 2 {
        let delay_str = if parts[1].eq_ignore_ascii_case("DELAY") && parts.len() >= 3 {
            parts[2]
        } else {
            parts[1]
        };
        if let Ok(seconds) = delay_str.parse::<u32>() {
            return ScriptCommand::ElseDelay { seconds };
        }
    }

    // PAUSE seconds
    if cmd == "PAUSE"
        && parts.len() >= 2
        && let Ok(seconds) = parts[1].parse::<u32>()
    {
        return ScriptCommand::Pause { seconds };
    }

    // MSGTYPE B P T R (any combination of flags)
    if cmd == "MSGTYPE" {
        let flags =
            if parts.len() >= 2 { parts[1..].join("").to_ascii_uppercase() } else { String::new() };
        return ScriptCommand::MsgType {
            send_b: flags.contains('B'),
            send_p: flags.contains('P'),
            send_t: flags.contains('T'),
            do_reverse: flags.contains('R'),
        };
    }

    // SKIPCON
    if upper == "SKIPCON" {
        return ScriptCommand::SkipCon;
    }

    // SKIPPROMPT
    if upper == "SKIPPROMPT" {
        return ScriptCommand::SkipPrompt;
    }

    // TEXTFORWARDING
    if upper == "TEXTFORWARDING" {
        return ScriptCommand::TextForwarding;
    }

    // INTERLOCK port
    if cmd == "INTERLOCK"
        && parts.len() >= 2
        && let Ok(port) = parts[1].parse::<u16>()
    {
        return ScriptCommand::Interlock { port };
    }

    // IDLETIME seconds
    if cmd == "IDLETIME"
        && parts.len() >= 2
        && let Ok(seconds) = parts[1].parse::<u32>()
    {
        return ScriptCommand::IdleTime { seconds };
    }

    // NEEDLF
    if upper == "NEEDLF" {
        return ScriptCommand::NeedLf;
    }

    // Anything else is raw text passthrough
    ScriptCommand::Raw { text: line.to_string() }
}

/// Check if the current time falls within a time band.
///
/// Times are in HHMM format (e.g., 0800 = 8:00 AM, 2300 = 11:00 PM).
/// `now_secs` is seconds since midnight.
///
/// If start <= end: time must be in [start, end)
/// If start > end: wraps around midnight — time must be >= start OR < end
pub fn check_time_band(start_hhmm: u16, end_hhmm: u16, now_secs: u32) -> bool {
    let start_secs = hhmm_to_secs(start_hhmm);
    let end_secs = hhmm_to_secs(end_hhmm);

    if start_secs <= end_secs {
        now_secs >= start_secs && now_secs < end_secs
    } else {
        // Wraps around midnight
        now_secs >= start_secs || now_secs < end_secs
    }
}

/// Convert HHMM to seconds since midnight.
fn hhmm_to_secs(hhmm: u16) -> u32 {
    let h = (hhmm / 100) as u32;
    let m = (hhmm % 100) as u32;
    h * 3600 + m * 60
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_connect() {
        let cmds = parse_script(&["C W1AW".into()]);
        assert_eq!(cmds, vec![ScriptCommand::Connect { call: "W1AW".into() }]);
    }

    #[test]
    fn parse_connect_long() {
        let cmds = parse_script(&["CONNECT VK2DOT".into()]);
        assert_eq!(cmds, vec![ScriptCommand::Connect { call: "VK2DOT".into() }]);
    }

    #[test]
    fn parse_times() {
        let cmds = parse_script(&["TIMES 0800 2300".into()]);
        assert_eq!(cmds, vec![ScriptCommand::Times { start_hhmm: 800, end_hhmm: 2300 }]);
    }

    #[test]
    fn parse_else_delay() {
        let cmds = parse_script(&["ELSE DELAY 300".into()]);
        assert_eq!(cmds, vec![ScriptCommand::ElseDelay { seconds: 300 }]);
    }

    #[test]
    fn parse_else_short() {
        let cmds = parse_script(&["ELSE 120".into()]);
        assert_eq!(cmds, vec![ScriptCommand::ElseDelay { seconds: 120 }]);
    }

    #[test]
    fn parse_pause() {
        let cmds = parse_script(&["PAUSE 5".into()]);
        assert_eq!(cmds, vec![ScriptCommand::Pause { seconds: 5 }]);
    }

    #[test]
    fn parse_msgtype() {
        let cmds = parse_script(&["MSGTYPE B P".into()]);
        assert_eq!(
            cmds,
            vec![ScriptCommand::MsgType {
                send_b: true,
                send_p: true,
                send_t: false,
                do_reverse: false,
            }]
        );
    }

    #[test]
    fn parse_skipcon() {
        let cmds = parse_script(&["SKIPCON".into()]);
        assert_eq!(cmds, vec![ScriptCommand::SkipCon]);
    }

    #[test]
    fn parse_skipprompt() {
        let cmds = parse_script(&["SKIPPROMPT".into()]);
        assert_eq!(cmds, vec![ScriptCommand::SkipPrompt]);
    }

    #[test]
    fn parse_textforwarding() {
        let cmds = parse_script(&["TEXTFORWARDING".into()]);
        assert_eq!(cmds, vec![ScriptCommand::TextForwarding]);
    }

    #[test]
    fn parse_interlock() {
        let cmds = parse_script(&["INTERLOCK 2".into()]);
        assert_eq!(cmds, vec![ScriptCommand::Interlock { port: 2 }]);
    }

    #[test]
    fn parse_idletime() {
        let cmds = parse_script(&["IDLETIME 300".into()]);
        assert_eq!(cmds, vec![ScriptCommand::IdleTime { seconds: 300 }]);
    }

    #[test]
    fn parse_needlf() {
        let cmds = parse_script(&["NEEDLF".into()]);
        assert_eq!(cmds, vec![ScriptCommand::NeedLf]);
    }

    #[test]
    fn parse_raw() {
        let cmds = parse_script(&["BBS".into()]);
        assert_eq!(cmds, vec![ScriptCommand::Raw { text: "BBS".into() }]);
    }

    #[test]
    fn parse_empty_script() {
        let cmds = parse_script(&[]);
        assert!(cmds.is_empty());
    }

    #[test]
    fn time_band_normal() {
        // 08:00 to 23:00
        assert!(check_time_band(800, 2300, 8 * 3600)); // 08:00 — in band
        assert!(check_time_band(800, 2300, 12 * 3600)); // 12:00 — in band
        assert!(!check_time_band(800, 2300, 7 * 3600)); // 07:00 — before
        assert!(!check_time_band(800, 2300, 23 * 3600)); // 23:00 — at end (exclusive)
    }

    #[test]
    fn time_band_midnight_wrap() {
        // 22:00 to 06:00 (overnight)
        assert!(check_time_band(2200, 600, 23 * 3600)); // 23:00 — in band
        assert!(check_time_band(2200, 600, 3600)); // 01:00 — in band
        assert!(!check_time_band(2200, 600, 12 * 3600)); // 12:00 — not in band
    }

    #[test]
    fn parse_multi_line_script() {
        let lines: Vec<String> = vec![
            "TIMES 0800 2300".into(),
            "C RELAY".into(),
            "PAUSE 2".into(),
            "C W1AW".into(),
            "ELSE DELAY 300".into(),
        ];
        let cmds = parse_script(&lines);
        assert_eq!(cmds.len(), 5);
        assert!(matches!(cmds[0], ScriptCommand::Times { .. }));
        assert!(matches!(cmds[1], ScriptCommand::Connect { .. }));
        assert!(matches!(cmds[2], ScriptCommand::Pause { .. }));
        assert!(matches!(cmds[3], ScriptCommand::Connect { .. }));
        assert!(matches!(cmds[4], ScriptCommand::ElseDelay { .. }));
    }
}
