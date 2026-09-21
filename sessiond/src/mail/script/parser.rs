// SPDX-License-Identifier: MIT

//! Connect script parser — converts raw script strings into typed commands.

use crate::mail::script::types::ScriptCommand;
use crate::types::config::TimeBand;

/// Parse a list of raw script lines into typed commands.
pub(crate) fn parse_script(lines: &[String]) -> Vec<ScriptCommand> {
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
        && let Ok(band) = TimeBand::hhmm(parts[1], parts[2])
    {
        return ScriptCommand::Times(band);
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
        assert_eq!(cmds, vec![ScriptCommand::Times(TimeBand::parse("0800-2300").unwrap())]);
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
            vec![ScriptCommand::MsgType { send_b: true, send_p: true, send_t: false }]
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
        assert!(matches!(cmds[0], ScriptCommand::Times(_)));
        assert!(matches!(cmds[1], ScriptCommand::Connect { .. }));
        assert!(matches!(cmds[2], ScriptCommand::Pause { .. }));
        assert!(matches!(cmds[3], ScriptCommand::Connect { .. }));
        assert!(matches!(cmds[4], ScriptCommand::ElseDelay { .. }));
    }
}
