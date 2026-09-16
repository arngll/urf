// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The session's own commands, defined in `definitions/base.kdl`:
//! leaving (BYE, QUIT), the session's settings (LISTEN, PACLEN,
//! IDLETIME), what the node knows about itself (VERSION, CAL, USERS,
//! INFO, STATS, DUMP, TELSTATUS, LINKED), and CONNECT.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use jiff::Timestamp;

use super::connect::Target;
use super::definitions_parser::DefinitionsParser;
use crate::apps::command::definitions::{Definitions, Diagnostic, Invocation, Value};
use crate::apps::command::eval::{Control, Evaluated, Operation};
use crate::apps::commands;
use crate::apps::format::ResponseFormat;
use crate::apps::session::State;
use crate::apps::session::mode::Next;
use crate::core::sessions::SessionsView;
use crate::core::transport::Endpoint;
use crate::types::station;

/// The session's own commands, as definitions.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/base.kdl");

fn text(text: String) -> Result<Evaluated, Diagnostic> {
    Ok(Evaluated::value(Value::Text(text)))
}

fn shown<T: ResponseFormat>(data: T) -> Result<Evaluated, Diagnostic> {
    text(data.format())
}

/// LISTEN's words: OFF, or the ports to listen on, as a mask.
fn listen_mask(bound: &Invocation<'_>) -> Result<Option<u16>, Diagnostic> {
    let words: Vec<String> = bound.params.iter().map(ToString::to_string).collect();
    if words.is_empty() {
        return Ok(None);
    }
    let mut mask = 0u16;
    for word in words.iter().flat_map(|w| w.split(',')).filter(|w| !w.is_empty()) {
        if word.eq_ignore_ascii_case("off") || word == "0" {
            return Ok(Some(0));
        }
        let port = word.parse::<u16>().ok().filter(|p| (1..=16).contains(p)).ok_or_else(|| {
            Diagnostic::Malformed {
                verb: "LISTEN".to_owned(),
                what: format!("{word} is not a port (1-16) or OFF"),
            }
        })?;
        mask |= 1 << (port - 1);
    }
    Ok(Some(mask))
}

/// The definitions parser for the session's own commands.
#[allow(clippy::too_many_arguments)]
pub(crate) fn parser(
    my_id: station::Id,
    my_alias: String,
    config: &'static station::Config,
    monitor_log: crate::core::monitor::MonitorLog,
    started_at: Timestamp,
    sessions: SessionsView,
    mheard: crate::store::mheard::Handle,
) -> DefinitionsParser {
    let calling_as = config.station.ax25_callsign.clone().unwrap_or_else(|| my_id.clone());
    let (id, view) = (my_id.clone(), sessions.clone());
    let users = Operation::sync(move |_, _| shown(commands::query_users(&id, &view)));
    let (id, alias, view) = (my_id.clone(), my_alias.clone(), sessions.clone());
    let info = Operation::sync(move |_, _| {
        shown(commands::cmd_info(&id, &alias, &config.station.info, &view))
    });
    let view = sessions.clone();
    let stats = Operation::sync(move |_, _| {
        let secs = Timestamp::now().as_second() - started_at.as_second();
        shown(commands::cmd_stats(jiff::SignedDuration::from_secs(secs.max(0)), &view))
    });
    let (id, alias, view) = (my_id, my_alias, sessions.clone());
    let dump = Operation::sync(move |_, _| {
        shown(commands::cmd_dump(&id, &alias, &monitor_log, &view, &mheard))
    });
    let view = sessions.clone();
    let telstatus = Operation::sync(move |_, _| {
        text(format!("Telnet sessions: {}\n", commands::cmd_telstatus(&view)))
    });
    let view = sessions;
    let linked = Operation::sync(move |_, _| shown(commands::cmd_linked(&view)));
    let connect = Operation::sync(move |bound, state: &mut State| {
        let target = bound.params.first().map_or("", |v| match v {
            Value::Text(text) => text.as_str(),
            _ => "",
        });
        let endpoint = match Target::parse(target)? {
            Target::Netrom { dst } => Endpoint::Netrom { dst, user: state.id.clone() },
            Target::Ax25 { port, dst, via } => {
                Endpoint::Ax25 { port, dst, via, src: calling_as.clone() }
            }
            Target::Rose { dst, called } => Endpoint::Rose { dst, user: state.id.clone(), called },
        };
        Ok(Evaluated {
            value: Some(Value::Text(format!("Connecting to {endpoint}...\n"))),
            control: Control::Transition(Next::Call(endpoint)),
        })
    });
    DefinitionsParser::new(
        Definitions::parse(DEFINITIONS).expect("the session definitions are checked by their test"),
    )
    .on("BYE", Operation::sync(|_, _| Ok(Evaluated::then(Control::Exit))))
    .on("QUIT", Operation::sync(|_, _| Ok(Evaluated::then(Control::Exit))))
    .on(
        "LISTEN",
        Operation::sync(|bound, state: &mut State| match listen_mask(bound)? {
            None => text(state.listen_status()),
            Some(mask) => text(state.apply_listen_mask(mask)),
        }),
    )
    .on(
        "PACLEN",
        Operation::sync(|bound, state: &mut State| match bound.params.first() {
            Some(Value::Int(n)) => text(state.apply_paclen(*n as u16)),
            _ => text(format!("Paclen: {}\n", state.paclen)),
        }),
    )
    .on(
        "IDLETIME",
        Operation::sync(|bound, state: &mut State| match bound.params.first() {
            Some(Value::Int(n)) => text(state.apply_idletime(*n as u16)),
            _ => text(format!("Idle timeout: {} seconds\n", state.idle_timeout_secs)),
        }),
    )
    .on("CONNECT", connect)
    .on("VERSION", Operation::sync(|_, _| text("ubpq 1.0\n".to_owned())))
    .on("CAL", Operation::sync(|_, _| text(format!("{}\n", commands::cmd_cal()))))
    .on("USERS", users)
    .on("INFO", info)
    .on("STATS", stats)
    .on("DUMP", dump)
    .on("TELSTATUS", telstatus)
    .on("LINKED", linked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::node::command::CommandStack;
    use crate::apps::node::text_ui::Response;
    use crate::types::port;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    fn stack_with(config: station::Config) -> CommandStack {
        let (ts, cancel) = crate::apps::test_helpers::spawn_station_with_config(config);
        std::mem::forget(cancel);
        let mheard = crate::apps::test_helpers::make_mheard();
        CommandStack::new(vec![Box::new(parser(
            ts.my_id.clone(),
            ts.my_alias.clone(),
            ts.config,
            ts.monitor_log.clone(),
            ts.started_at,
            ts.sessions.view(),
            mheard,
        ))])
    }

    fn session_stack() -> CommandStack {
        stack_with(crate::test_util::test_config())
    }

    async fn say(stack: &mut CommandStack, state: &mut State, line: &str) -> Vec<Response> {
        stack.dispatch(&[], line, state).await
    }

    #[test]
    fn the_definitions_parse_and_name_every_session_command() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "BYE",
                "QUIT",
                "LISTEN",
                "PACLEN",
                "IDLETIME",
                "CONNECT",
                "VERSION",
                "CAL",
                "USERS",
                "INFO",
                "STATS",
                "DUMP",
                "TELSTATUS",
                "LINKED"
            ]
        );
        assert_eq!(defs.abbrev("nc"), Some("connect"));
        assert_eq!(defs.command("c").unwrap().usage(), "C[ONNECT] [target]");
        assert_eq!(defs.command("lis").unwrap().usage(), "LIS[TEN] [port...]");
        assert_eq!(defs.command("pac").unwrap().usage(), "PAC[LEN] [length]");
        assert!(defs.command("l").is_none(), "L is no session command");
        assert_eq!(defs.command("linked").unwrap().name, "LINKED");
        let help = defs.help();
        let connect = help.iter().find(|e| e.command == "C[ONNECT]").unwrap();
        assert_eq!(
            (connect.category.as_ref(), connect.description.as_ref()),
            ("Session", "Connect to a station or X.121 address")
        );
        let nc = help.iter().find(|e| e.command == "NC").unwrap();
        assert_eq!((nc.category.as_ref(), nc.description.as_ref()), ("Abbreviations", "connect"));
    }

    #[tokio::test]
    async fn bye_and_quit_exit() {
        let mut stack = session_stack();
        let mut state = test_state();
        assert_eq!(say(&mut stack, &mut state, "bye").await, vec![Response::Disconnect]);
        assert_eq!(say(&mut stack, &mut state, "Q").await, vec![Response::Disconnect]);
    }

    #[tokio::test]
    async fn the_information_commands_are_worth_their_text() {
        let mut stack = session_stack();
        let mut state = test_state();
        assert_eq!(
            say(&mut stack, &mut state, "version").await,
            vec![Response::Output("ubpq 1.0\n".into()), Response::Prompt]
        );
        let [Response::Output(cal), Response::Prompt] =
            &say(&mut stack, &mut state, "cal").await[..]
        else {
            panic!("cal")
        };
        assert!(cal.ends_with(" UTC\n"), "{cal}");
        assert_eq!(
            say(&mut stack, &mut state, "tels").await,
            vec![Response::Output("Telnet sessions: 0\n".into()), Response::Prompt]
        );
        for line in ["users", "info", "stats", "dump", "linked"] {
            let responses = say(&mut stack, &mut state, line).await;
            assert!(
                matches!(&responses[..], [Response::Output(text), Response::Prompt] if text.ends_with('\n') && !text.ends_with("\n\n")),
                "{line}: {responses:?}"
            );
        }
        assert_eq!(
            say(&mut stack, &mut state, "version x").await,
            vec![Response::Output("*** Usage: VER[SION]\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn the_session_settings_are_shown_and_set() {
        let mut stack = session_stack();
        let mut state = test_state();
        assert_eq!(
            say(&mut stack, &mut state, "paclen").await,
            vec![Response::Output("Paclen: 0\n".into()), Response::Prompt]
        );
        assert_eq!(
            say(&mut stack, &mut state, "pac 128").await,
            vec![Response::Output("Paclen: 128\n".into()), Response::Prompt]
        );
        assert_eq!(state.paclen, 128);
        assert_eq!(
            say(&mut stack, &mut state, "paclen x").await,
            vec![
                Response::Output("*** PACLEN: length takes an integer, not \"x\"\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "paclen 0").await,
            vec![
                Response::Output("*** PACLEN: length takes 1..256, not \"0\"\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "idletime").await,
            vec![Response::Output("Idle timeout: 0 seconds\n".into()), Response::Prompt]
        );
        assert_eq!(
            say(&mut stack, &mut state, "idle 60").await,
            vec![Response::Output("Idle timeout: 60 seconds\n".into()), Response::Prompt]
        );
        assert_eq!(state.idle_timeout_secs, 60);
        assert_eq!(
            say(&mut stack, &mut state, "listen").await,
            vec![Response::Output("Listen mode OFF\n".into()), Response::Prompt]
        );
        assert_eq!(
            say(&mut stack, &mut state, "listen 1,3 5").await,
            vec![
                Response::Output("Listen mode ON for port(s): 1, 3, 5\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(state.listen_mask, 0b10101);
        assert_eq!(
            say(&mut stack, &mut state, "listen").await,
            vec![
                Response::Output("Listen mode ON for port(s): 1, 3, 5\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "listen off").await,
            vec![Response::Output("Listen mode OFF\n".into()), Response::Prompt]
        );
        assert_eq!(state.listen_mask, 0);
        assert_eq!(
            say(&mut stack, &mut state, "listen 17").await,
            vec![
                Response::Output("*** LISTEN: 17 is not a port (1-16) or OFF\n".into()),
                Response::Prompt
            ]
        );
    }

    #[tokio::test]
    async fn connect_names_where_it_goes_and_leaves_for_it() {
        let mut stack = session_stack();
        let mut state = test_state();
        let n7lem = station::Id::parse("N7LEM").unwrap();
        let vk2dot = station::Id::parse("VK2DOT").unwrap();
        assert_eq!(
            say(&mut stack, &mut state, "connect VK2DOT").await,
            vec![
                Response::Output("Connecting to VK2DOT...\n".into()),
                Response::Transition(Next::Call(Endpoint::Netrom {
                    dst: vk2dot.clone(),
                    user: n7lem.clone()
                }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "nc 1 vk2dot via n1abc,n2abc").await,
            vec![
                Response::Output("Connecting to VK2DOT on port 1 via N1ABC, N2ABC...\n".into()),
                Response::Transition(Next::Call(Endpoint::Ax25 {
                    port: port::Num::new(1).unwrap(),
                    dst: vk2dot,
                    via: vec![
                        station::Id::parse("N1ABC").unwrap(),
                        station::Id::parse("N2ABC").unwrap()
                    ],
                    src: n7lem.clone(),
                }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "C 2043651001 N0CALL").await,
            vec![
                Response::Output("Connecting to N0CALL at 2043651001...\n".into()),
                Response::Transition(Next::Call(Endpoint::Rose {
                    dst: crate::types::rose::Address::parse("2043651001").unwrap(),
                    user: n7lem,
                    called: Some(station::Id::parse("N0CALL").unwrap()),
                }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "c").await,
            vec![
                Response::Output(format!("*** Usage: {}\n", crate::apps::node::connect::USAGE)),
                Response::Prompt
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "c 70000 N0CALL").await,
            vec![
                Response::Output(
                    "*** CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)\n"
                        .into()
                ),
                Response::Prompt
            ]
        );
    }

    #[tokio::test]
    async fn an_ax25_link_names_the_configured_source_or_the_node() {
        let mut config = crate::test_util::test_config();
        config.station.ax25_callsign = Some(station::Id::parse("N7LEM-5").unwrap());
        let mut stack = stack_with(config);
        let mut state = test_state();
        let [_, Response::Transition(Next::Call(Endpoint::Ax25 { src, .. }))] =
            &say(&mut stack, &mut state, "c 1 VK2DOT").await[..]
        else {
            panic!("an AX.25 link")
        };
        assert_eq!(src, &station::Id::parse("N7LEM-5").unwrap());
        let mut stack = session_stack();
        let [_, Response::Transition(Next::Call(Endpoint::Ax25 { src, .. }))] =
            &say(&mut stack, &mut state, "c 1 VK2DOT").await[..]
        else {
            panic!("an AX.25 link")
        };
        assert_eq!(src, &station::Id::parse("N7LEM").unwrap());
    }
}
