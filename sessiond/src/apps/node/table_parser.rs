// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! A parser in the command stack built from a command table: the
//! table resolves the line, and a handler registered for the verb's
//! name does the work.
//!
//! Design: [command-table](/docs/design/command-table.md)

use std::collections::HashMap;

use async_trait::async_trait;

use super::command::{CommandParser, HelpEntry};
use super::lex::Token;
use super::text_ui::Response;
use crate::apps::command::table::{Diagnostic, Invocation, Table, Who};
use crate::apps::session::State;

/// What a verb does: the resolved line and the session, to responses.
pub type Handler = Box<dyn FnMut(&Invocation<'_>, &mut State) -> Vec<Response> + Send>;

/// A table and a handler per verb.
pub struct TableParser {
    table: Table,
    handlers: HashMap<String, Handler>,
}

impl TableParser {
    /// A parser over `table`; every verb in it must be given a
    /// handler before the parser is used.
    pub fn new(table: Table) -> Self {
        Self { table, handlers: HashMap::new() }
    }

    /// The handler for `verb`, by its full name.
    pub fn on(mut self, verb: &str, handler: Handler) -> Self {
        self.handlers.insert(verb.to_ascii_uppercase(), handler);
        self
    }
}

#[async_trait]
impl CommandParser for TableParser {
    async fn dispatch(
        &mut self,
        _tokens: &[Token],
        line: &str,
        state: &mut State,
    ) -> Option<Vec<Response>> {
        let who = if state.sysop { Who::Sysop } else { Who::Anyone };
        let call = match self.table.resolve(line, who) {
            Ok(call) => call,
            Err(Diagnostic::Unknown(_)) => return None,
            Err(shown) => {
                return Some(vec![Response::Output(format!("{shown}\n")), Response::Prompt]);
            }
        };
        let Some(handler) = self.handlers.get_mut(&call.verb.name) else {
            return Some(vec![
                Response::Output(format!("*** {}: nothing does this yet\n", call.verb.name)),
                Response::Prompt,
            ]);
        };
        Some(handler(&call, state))
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        self.table.help(Who::Sysop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::table::Value;
    use crate::types::station;

    fn state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    fn echo() -> TableParser {
        let table = Table::parse(
            "verb \"e*cho\" category=\"Test\" help=\"Say it back\" { param \"what\" type=\"text\" }\n\
             verb \"w*ho\" category=\"Test\" help=\"Who is asking\" needs=\"sysop\"",
        )
        .unwrap();
        TableParser::new(table)
            .on(
                "ECHO",
                Box::new(|call, _| {
                    let Value::Text(what) = &call.params[0] else { panic!("text") };
                    vec![Response::Output(format!("{what}\n")), Response::Prompt]
                }),
            )
            .on("WHO", Box::new(|_, state| vec![Response::Output(format!("{}\n", state.id))]))
    }

    #[tokio::test]
    async fn a_line_its_table_resolves_goes_to_the_verbs_handler() {
        let mut parser = echo();
        let mut state = state();
        assert_eq!(
            parser.dispatch(&[], "echo hi there", &mut state).await,
            Some(vec![Response::Output("hi there\n".into()), Response::Prompt])
        );
    }

    #[tokio::test]
    async fn a_word_no_row_answers_to_falls_through_the_stack() {
        let mut parser = echo();
        let mut state = state();
        assert_eq!(parser.dispatch(&[], "zz", &mut state).await, None);
        assert_eq!(parser.dispatch(&[], "who", &mut state).await, None, "not a sysop");
        state.sysop = true;
        assert_eq!(
            parser.dispatch(&[], "who", &mut state).await,
            Some(vec![Response::Output("N7LEM\n".into())])
        );
    }

    #[tokio::test]
    async fn a_line_that_does_not_fit_its_row_is_answered_with_the_usage() {
        let mut parser = echo();
        let mut state = state();
        assert_eq!(
            parser.dispatch(&[], "echo", &mut state).await,
            Some(vec![Response::Output("*** Usage: E[CHO] what\n".into()), Response::Prompt])
        );
    }

    #[test]
    fn help_is_what_the_table_says() {
        let parser = echo();
        let entries = parser.help_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            (
                entries[0].command.as_ref(),
                entries[0].category.as_ref(),
                entries[0].description.as_ref()
            ),
            ("E[CHO]", "Test", "Say it back")
        );
    }
}
