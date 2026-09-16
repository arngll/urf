// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Service command parsers — mode transitions and service queries.
//!
//! Design: [composable-commands](/docs/design/composable-commands.md)
//!
//! Config-gated parsers for optional subsystems.  Each parser is only
//! added to the command stack when its subsystem is configured:
//!
//! - [`ChatParser`] — CHAT mode transition (chat handle present)
//! - [`MailParser`] — BBS/MAIL mode transition (mail configured)
//! - [`WpParser`] — WP lookup (WP store present)
//! - [`AprsParser`] — APRS status query (APRS handle present)

use async_trait::async_trait;

use crate::apps::command;
use crate::apps::commands;
use crate::core::services::aprs::AprsHandle;
use crate::types::{port, station};

use super::command::{CommandParser, HelpEntry};
use super::lex::Token;
use super::text_ui::{Response, freeform_text};
use crate::apps::format::ResponseFormat;
use crate::apps::session::State;
use crate::apps::session::mode::Next;

// ── ChatParser ──────────────────────────────────────────────────────

/// Chat mode transition parser.
///
/// Only present in the stack when the chat subsystem is configured.
/// Handles the CHAT command, producing a mode transition to Chat.
pub(crate) struct ChatParser;

#[async_trait]
impl CommandParser for ChatParser {
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        _line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        match &tokens[0] {
            Token::Chat => Some(vec![Response::Transition(Next::Chat)]),
            _ => None,
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![HelpEntry::new("CHAT", "Enter chat mode", "Services")]
    }
}

// ── MailParser ──────────────────────────────────────────────────────

/// Mail/BBS mode transition parser.
///
/// Only present in the stack when mail/BBS is configured.
/// Handles BBS and MAIL commands, producing a mode transition to BBS.
pub(crate) struct MailParser;

#[async_trait]
impl CommandParser for MailParser {
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        _line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        match &tokens[0] {
            Token::Bbs | Token::Mail => Some(vec![Response::Transition(Next::Bbs)]),
            _ => None,
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![
            HelpEntry::new("BBS", "Enter BBS/mail mode", "Mail"),
            HelpEntry::new("MAIL", "Enter BBS/mail mode", "Mail"),
        ]
    }
}

// ── WpParser ────────────────────────────────────────────────────────

/// White Pages lookup parser.
///
/// Always present (WP store is always available).
pub(crate) struct WpParser {
    my_id: station::Id,
    wp: crate::store::wp::Handle,
}

impl WpParser {
    /// Create a new WP parser.
    pub(crate) fn new(my_id: station::Id, wp: crate::store::wp::Handle) -> Self {
        Self { my_id, wp }
    }
}

#[async_trait]
impl CommandParser for WpParser {
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        match &tokens[0] {
            Token::Wp => {
                let query = freeform_text(line);
                match commands::cmd_wp(&self.my_id, &self.wp, &query) {
                    Ok(data) => Some(vec![Response::Output(data.format()), Response::Prompt]),
                    Err(e) => Some(vec![Response::Output(format!("{e}\n")), Response::Prompt]),
                }
            }
            _ => None,
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![HelpEntry::new("WP", "White Pages lookup", "Services")]
    }
}

// ── AprsParser ──────────────────────────────────────────────────────

/// APRS status query parser.
///
/// Only present when the APRS subsystem is configured.
pub(crate) struct AprsParser {
    aprs: AprsHandle,
}

impl AprsParser {
    /// Create a new APRS parser.
    pub(crate) fn new(aprs: AprsHandle) -> Self {
        Self { aprs }
    }
}

#[async_trait]
impl CommandParser for AprsParser {
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        _line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        match &tokens[0] {
            Token::Aprs => {
                let data = match self.query().await {
                    Ok(d) => d,
                    Err(e) => {
                        return Some(vec![Response::Output(format!("{e}\n")), Response::Prompt]);
                    }
                };
                Some(vec![Response::Output(data.format()), Response::Prompt])
            }
            _ => None,
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![HelpEntry::new("APRS", "APRS status", "Services")]
    }
}

impl AprsParser {
    /// Query APRS status data.
    async fn query(&self) -> Result<command::AprsData, command::error::AprsDisabled> {
        let Some(data) = self.aprs.query_command_data().await else {
            return Ok(command::AprsData {
                station_count: 0,
                messages_pending: 0,
                stations: vec![],
            });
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
                    last_port: port::Num::try_from(st.last_port)
                        .unwrap_or(port::Num::new(1).unwrap()),
                })
            })
            .collect();
        Ok(command::AprsData {
            station_count: data.station_count,
            messages_pending: data.messages_pending,
            stations,
        })
    }
}

// ── CmsParser ───────────────────────────────────────────────────────

/// CMS and FLMSG status parser.
///
/// Handles CMS and FLMSG status queries.  These are stubs that
/// always report "not running" / "not configured" until the CMS
/// and FLMSG subsystems are implemented.
pub(crate) struct CmsParser;

#[async_trait]
impl CommandParser for CmsParser {
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        _line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        match &tokens[0] {
            Token::Cms => {
                Some(vec![Response::Output("CMS status: not running\n".into()), Response::Prompt])
            }
            Token::Flmsg => {
                Some(vec![Response::Output("FLMSG: not configured\n".into()), Response::Prompt])
            }
            _ => None,
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![
            HelpEntry::new("CMS", "CMS server status", "Services"),
            HelpEntry::new("FLMSG", "FLMSG integration status", "Services"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::station;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    #[tokio::test]
    async fn chat_dispatches_transition() {
        let mut parser = ChatParser;
        let mut state = test_state();
        let tokens = super::super::lex::lex("CHAT");
        let result = parser.dispatch(&tokens, "CHAT", &mut state).await;
        let responses = result.unwrap();
        assert_eq!(responses, vec![Response::Transition(Next::Chat)]);
    }

    #[tokio::test]
    async fn chat_unknown_returns_none() {
        let mut parser = ChatParser;
        let mut state = test_state();
        let tokens = vec![Token::Ident("XYZZY".into())];
        assert!(parser.dispatch(&tokens, "XYZZY", &mut state).await.is_none());
    }

    #[tokio::test]
    async fn mail_dispatches_bbs_transition() {
        let mut parser = MailParser;
        let mut state = test_state();
        let tokens = super::super::lex::lex("BBS");
        let result = parser.dispatch(&tokens, "BBS", &mut state).await;
        let responses = result.unwrap();
        assert_eq!(responses, vec![Response::Transition(Next::Bbs)]);
    }

    #[tokio::test]
    async fn mail_alias_dispatches() {
        let mut parser = MailParser;
        let mut state = test_state();
        let tokens = super::super::lex::lex("MAIL");
        let result = parser.dispatch(&tokens, "MAIL", &mut state).await;
        let responses = result.unwrap();
        assert_eq!(responses, vec![Response::Transition(Next::Bbs)]);
    }

    #[tokio::test]
    async fn cms_dispatches() {
        let mut parser = CmsParser;
        let mut state = test_state();
        let tokens = super::super::lex::lex("CMS");
        let result = parser.dispatch(&tokens, "CMS", &mut state).await;
        let responses = result.unwrap();
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("not running")));
    }

    #[tokio::test]
    async fn flmsg_dispatches() {
        let mut parser = CmsParser;
        let mut state = test_state();
        let tokens = super::super::lex::lex("FLMSG");
        let result = parser.dispatch(&tokens, "FLMSG", &mut state).await;
        let responses = result.unwrap();
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("not configured")));
    }

    #[tokio::test]
    async fn wp_dispatches() {
        let (shared, _cancel) = crate::apps::test_helpers::spawn_station();
        let config = crate::test_util::test_config();
        let config = Box::leak(Box::new(config));
        let (_profiles, wp, _hadr, _mheard, _messages) =
            crate::store::open_stores(config).expect("open test stores");
        let mut parser = WpParser::new(shared.my_id.clone(), wp);
        let mut state = test_state();
        let tokens = super::super::lex::lex("WP");
        let result = parser.dispatch(&tokens, "WP", &mut state).await;
        assert!(result.is_some());
    }

    #[test]
    fn chat_help_entries() {
        let entries = ChatParser.help_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].command, "CHAT");
    }

    #[test]
    fn mail_help_entries() {
        let entries = MailParser.help_entries();
        assert_eq!(entries.len(), 2);
    }
}

// ── As definitions ──────────────────────────────────────────────────

#[allow(dead_code)]
pub(crate) mod defined {
    use super::super::definitions_parser::DefinitionsParser;
    use crate::apps::command::definitions::Definitions;
    use crate::core::services::aprs::AprsHandle;
    use crate::types::station;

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

    /// WP, over the White Pages store.
    pub(crate) fn wp(my_id: station::Id, wp: crate::store::wp::Handle) -> DefinitionsParser {
        let _ = (my_id, wp);
        over(WP)
    }

    /// CMS and FLMSG, which report their subsystems absent.
    pub(crate) fn cms() -> DefinitionsParser {
        over(CMS)
    }

    /// BBS and MAIL, which enter mail mode.
    pub(crate) fn mail() -> DefinitionsParser {
        over(MAIL)
    }

    /// CHAT, which enters chat mode.
    pub(crate) fn chat() -> DefinitionsParser {
        over(CHAT)
    }

    /// APRS, over the APRS service.
    pub(crate) fn aprs(aprs: AprsHandle) -> DefinitionsParser {
        let _ = aprs;
        over(APRS)
    }
}

#[cfg(test)]
mod defined_tests {
    use super::defined::*;
    use crate::apps::command::definitions::Definitions;
    use crate::apps::format::ResponseFormat;
    use crate::apps::node::command::CommandStack;
    use crate::apps::node::text_ui::Response;
    use crate::apps::session::State;
    use crate::apps::session::mode::Next;
    use crate::types::station;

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
    #[ignore = "usrv-6dh.5.4"]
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
    #[ignore = "usrv-6dh.5.4"]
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
