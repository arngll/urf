// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! A parser in the command stack built from a command table: its
//! rows are what the stack reads a line against, and a handler
//! registered for each verb's name is what evaluates a call to it.
//!
//! Design: [command-table](/docs/design/command-table.md)

use std::collections::HashMap;

use async_trait::async_trait;

use super::command::{CommandParser, HelpEntry};
use super::lex::Token;
use super::text_ui::Response;
use crate::apps::command::eval::{Evaluated, Handler};
use crate::apps::command::table::{Diagnostic, Invocation, Table, Verb};
use crate::apps::session::State;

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
        _line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        None
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        self.table.help()
    }

    fn row(&self, word: &str) -> Option<Verb> {
        self.table.row(word).cloned()
    }

    fn evaluate(
        &mut self,
        bound: &Invocation<'_>,
        state: &mut State,
    ) -> Option<Result<Evaluated, Diagnostic>> {
        self.table.row(&bound.verb.name)?;
        let Some(handler) = self.handlers.get_mut(&bound.verb.name) else {
            return Some(Err(Diagnostic::Unknown(bound.verb.name.clone())));
        };
        Some(handler(bound, state))
    }
}
