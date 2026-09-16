// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The service commands, one definitions list per subsystem so each
//! is on the stack only when its subsystem is: CHAT and BBS/MAIL
//! leave for their mode, WP looks a station up, APRS asks its
//! service, and CMS and FLMSG report their subsystems absent.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use super::definitions_parser::DefinitionsParser;
use crate::apps::command;
use crate::apps::command::definitions::{Definitions, Diagnostic, Value};
use crate::apps::command::eval::{Control, Evaluated, Operation};
use crate::apps::commands;
use crate::apps::format::ResponseFormat;
use crate::apps::session::mode::Next;
use crate::core::services::aprs::AprsHandle;
use crate::types::{port, station};

pub(crate) const WP: &str = include_str!("definitions/wp.kdl");
pub(crate) const CMS: &str = include_str!("definitions/cms.kdl");
pub(crate) const MAIL: &str = include_str!("definitions/mail.kdl");
pub(crate) const CHAT: &str = include_str!("definitions/chat.kdl");
pub(crate) const APRS: &str = include_str!("definitions/aprs.kdl");

fn over(kdl: &str) -> DefinitionsParser {
    DefinitionsParser::new(
        Definitions::parse(kdl).expect("the service definitions are checked by their test"),
    )
}

fn text(text: String) -> Result<Evaluated, Diagnostic> {
    Ok(Evaluated::value(Value::Text(text)))
}

fn says(what: &'static str) -> Operation {
    Operation::sync(move |_, _| text(format!("{what}\n")))
}

fn enters(next: Next) -> Operation {
    Operation::sync(move |_, _| Ok(Evaluated::then(Control::Transition(next.clone()))))
}

/// WP, over the White Pages store.
pub(crate) fn wp(my_id: station::Id, wp: crate::store::wp::Handle) -> DefinitionsParser {
    over(WP).on(
        "WP",
        Operation::sync(move |bound, _| {
            let query = bound.params.first().map_or("", |v| match v {
                Value::Text(text) => text.as_str(),
                _ => "",
            });
            text(match commands::cmd_wp(&my_id, &wp, query) {
                Ok(data) => data.format(),
                Err(e) => format!("{e}\n"),
            })
        }),
    )
}

/// CMS and FLMSG, which report their subsystems absent.
pub(crate) fn cms() -> DefinitionsParser {
    over(CMS).on("CMS", says("CMS status: not running")).on("FLMSG", says("FLMSG: not configured"))
}

/// BBS and MAIL, which enter mail mode.
pub(crate) fn mail() -> DefinitionsParser {
    over(MAIL).on("BBS", enters(Next::Bbs)).on("MAIL", enters(Next::Bbs))
}

/// CHAT, which enters chat mode.
pub(crate) fn chat() -> DefinitionsParser {
    over(CHAT).on("CHAT", enters(Next::Chat))
}

/// APRS, over the APRS service.
pub(crate) fn aprs(aprs: AprsHandle) -> DefinitionsParser {
    over(APRS).on(
        "APRS",
        Operation::query(move |_| {
            let aprs = aprs.clone();
            async move { text(status(&aprs).await.format()) }
        }),
    )
}

/// What the APRS service knows, as the command shows it.
async fn status(aprs: &AprsHandle) -> command::AprsData {
    let Some(data) = aprs.query_command_data().await else {
        return command::AprsData { station_count: 0, messages_pending: 0, stations: vec![] };
    };
    let stations = data
        .stations
        .into_iter()
        .filter_map(|st| {
            let id = station::Id::parse(&st.call).ok()?;
            Some(command::AprsStation {
                id,
                pos: st.pos,
                packet_count: st.packet_count,
                last_port: port::Num::try_from(st.last_port).unwrap_or(port::Num::new(1).unwrap()),
            })
        })
        .collect();
    command::AprsData {
        station_count: data.station_count,
        messages_pending: data.messages_pending,
        stations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::node::command::CommandStack;
    use crate::apps::node::text_ui::Response;
    use crate::apps::session::State;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    #[test]
    fn the_definitions_name_each_service_command() {
        let names = |kdl: &str| -> Vec<String> {
            Definitions::parse(kdl).unwrap().commands().iter().map(|c| c.name.clone()).collect()
        };
        assert_eq!(names(WP), ["WP"]);
        assert_eq!(names(CMS), ["CMS", "FLMSG"]);
        assert_eq!(names(MAIL), ["BBS", "MAIL"]);
        assert_eq!(names(CHAT), ["CHAT"]);
        assert_eq!(names(APRS), ["APRS"]);
        let mail = Definitions::parse(MAIL).unwrap();
        assert_eq!(mail.command("bb").unwrap().name, "BBS");
        assert_eq!(mail.command("ma").unwrap().name, "MAIL");
        assert!(mail.command("m").is_none());
        assert_eq!(Definitions::parse(WP).unwrap().command("wp").unwrap().usage(), "WP [query]");
        assert_eq!(Definitions::parse(CHAT).unwrap().command("ch").unwrap().name, "CHAT");
    }

    #[tokio::test]
    async fn the_mode_commands_leave_for_their_mode() {
        let mut stack = CommandStack::new(vec![Box::new(mail()), Box::new(chat())]);
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "bbs", &mut state).await,
            vec![Response::Transition(Next::Bbs)]
        );
        assert_eq!(
            stack.dispatch(&[], "MA", &mut state).await,
            vec![Response::Transition(Next::Bbs)]
        );
        assert_eq!(
            stack.dispatch(&[], "chat", &mut state).await,
            vec![Response::Transition(Next::Chat)]
        );
    }

    #[tokio::test]
    async fn the_status_commands_are_worth_their_text() {
        let (shared, cancel) = crate::apps::test_helpers::spawn_station();
        std::mem::forget(cancel);
        let mut stack = CommandStack::new(vec![
            Box::new(cms()),
            Box::new(wp(shared.my_id.clone(), shared.wp.clone())),
        ]);
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "cms", &mut state).await,
            vec![Response::Output("CMS status: not running\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "flmsg", &mut state).await,
            vec![Response::Output("FLMSG: not configured\n".into()), Response::Prompt]
        );
        let summary = crate::apps::commands::cmd_wp(&shared.my_id, &shared.wp, "")
            .map_or_else(|e| format!("{e}\n"), |data| data.format());
        assert_eq!(
            stack.dispatch(&[], "wp", &mut state).await,
            vec![Response::Output(summary), Response::Prompt]
        );
        let looked_up = crate::apps::commands::cmd_wp(&shared.my_id, &shared.wp, "K1ABC")
            .map_or_else(|e| format!("{e}\n"), |data| data.format());
        assert_eq!(
            stack.dispatch(&[], "wp k1abc", &mut state).await,
            vec![Response::Output(looked_up), Response::Prompt]
        );
    }
}
