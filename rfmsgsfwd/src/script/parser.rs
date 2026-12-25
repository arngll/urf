// SPDX-License-Identifier: ISC

//! Connect script parser, which converts raw script strings into typed
//! commands.

use std::time::Duration;

use crate::script::types::MsgTypeFilter;

use crate::script::types::ScriptCommand;
use urf_config::TimeBand;
use winnow::ascii::{Caseless, dec_uint, space1};
use winnow::combinator::{eof, opt, preceded};
use winnow::error::{ContextError, ErrMode};
use winnow::prelude::*;
use winnow::token::{rest, take_while};

/// Parse a list of raw script lines into typed commands.
pub fn parse_script(lines: &[String]) -> Vec<ScriptCommand> {
    lines.iter().map(|line| parse_line(line)).collect()
}

/// Parse a single script line into a command.
fn parse_line(line: &str) -> ScriptCommand {
    let line = line.trim();
    let mut input = line;
    command.parse_next(&mut input).unwrap_or_else(|_| ScriptCommand::Raw { text: line.to_owned() })
}

fn word<'a>(input: &mut &'a str) -> ModalResult<&'a str> {
    take_while(1.., |c: char| !c.is_whitespace()).parse_next(input)
}

fn command(input: &mut &str) -> ModalResult<ScriptCommand> {
    let keyword = word.parse_next(input)?.to_ascii_uppercase();
    let seconds = |input: &mut &str| {
        preceded(space1, dec_uint::<_, u32, _>)
            .map(|seconds| Duration::from_secs(seconds.into()))
            .parse_next(input)
    };
    match keyword.as_str() {
        "TIMES" => (preceded(space1, word), preceded(space1, word))
            .verify_map(|(start, end)| TimeBand::hhmm(start, end).ok())
            .map(ScriptCommand::Times)
            .parse_next(input),
        "C" | "CONNECT" => preceded(space1, word)
            .map(|call| ScriptCommand::Connect { call: call.to_ascii_uppercase() })
            .parse_next(input),
        "ELSE" => preceded((space1, opt((Caseless("DELAY"), space1))), dec_uint)
            .map(|seconds: u32| ScriptCommand::ElseDelay {
                delay: Duration::from_secs(seconds.into()),
            })
            .parse_next(input),
        "PAUSE" => seconds(input).map(|delay| ScriptCommand::Pause { delay }),
        "MSGTYPE" => rest
            .map(|flags: &str| ScriptCommand::MsgType(MsgTypeFilter::from_letters(flags)))
            .parse_next(input),
        "INTERLOCK" => preceded(space1, dec_uint::<_, u16, _>.try_map(urf::port::Num::try_from))
            .map(|port| ScriptCommand::Interlock { port })
            .parse_next(input),
        "IDLETIME" => seconds(input).map(|idle| ScriptCommand::IdleTime { idle }),
        "SKIPCON" => eof.value(ScriptCommand::SkipCon).parse_next(input),
        "SKIPPROMPT" => eof.value(ScriptCommand::SkipPrompt).parse_next(input),
        "TEXTFORWARDING" => eof.value(ScriptCommand::TextForwarding).parse_next(input),
        "NEEDLF" => eof.value(ScriptCommand::NeedLf).parse_next(input),
        _ => Err(ErrMode::Backtrack(ContextError::new())),
    }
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
    fn a_connect_keeps_every_word_after_its_keyword_as_typed() {
        let cmds = parse_script(&[
            "C 2 W1AW".into(),
            "connect  vhf0 W1AW-3 VIA RELAY".into(),
            "C W1AW".into(),
        ]);
        assert_eq!(
            cmds,
            vec![
                ScriptCommand::Connect { call: "2 W1AW".into() },
                ScriptCommand::Connect { call: "vhf0 W1AW-3 VIA RELAY".into() },
                ScriptCommand::Connect { call: "W1AW".into() },
            ]
        );
    }

    #[test]
    fn a_line_with_more_than_its_keyword_takes_is_raw_text() {
        let lines = [
            "TIMES 0800 1000 1400 1600",
            "ELSE DELAY 300 seconds",
            "PAUSE 5 10",
            "INTERLOCK 2 3",
            "IDLETIME 300s",
            "SKIPCON 1",
        ];
        let raw = lines.map(|line| ScriptCommand::Raw { text: line.into() });
        assert_eq!(parse_script(&lines.map(String::from)), raw);
    }

    #[test]
    fn parse_times() {
        let cmds = parse_script(&["TIMES 0800 2300".into()]);
        assert_eq!(cmds, vec![ScriptCommand::Times(TimeBand::parse("0800-2300").unwrap())]);
    }

    #[test]
    fn parse_else_delay() {
        let cmds = parse_script(&["ELSE DELAY 300".into()]);
        assert_eq!(cmds, vec![ScriptCommand::ElseDelay { delay: Duration::from_secs(300) }]);
    }

    #[test]
    fn parse_else_short() {
        let cmds = parse_script(&["ELSE 120".into()]);
        assert_eq!(cmds, vec![ScriptCommand::ElseDelay { delay: Duration::from_secs(120) }]);
    }

    #[test]
    fn parse_pause() {
        let cmds = parse_script(&["PAUSE 5".into()]);
        assert_eq!(cmds, vec![ScriptCommand::Pause { delay: Duration::from_secs(5) }]);
    }

    #[test]
    fn parse_msgtype() {
        let cmds = parse_script(&["MSGTYPE B P".into()]);
        assert_eq!(cmds, vec![ScriptCommand::MsgType(MsgTypeFilter::from_letters("BP"))]);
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
        assert_eq!(cmds, vec![ScriptCommand::Interlock { port: urf::port::Num::new(2).unwrap() }]);
        assert_eq!(
            parse_script(&["INTERLOCK 0".into()]),
            vec![ScriptCommand::Raw { text: "INTERLOCK 0".into() }],
            "port 0 is no port to interlock on"
        );
    }

    #[test]
    fn parse_idletime() {
        let cmds = parse_script(&["IDLETIME 300".into()]);
        assert_eq!(cmds, vec![ScriptCommand::IdleTime { idle: Duration::from_secs(300) }]);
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
        assert_eq!(
            parse_script(&lines),
            vec![
                ScriptCommand::Times(TimeBand::parse("0800-2300").unwrap()),
                ScriptCommand::Connect { call: "RELAY".into() },
                ScriptCommand::Pause { delay: Duration::from_secs(2) },
                ScriptCommand::Connect { call: "W1AW".into() },
                ScriptCommand::ElseDelay { delay: Duration::from_secs(300) },
            ]
        );
    }
}
