// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The session's macros as a parser on the stack: their rows are read
//! like any table's, and a call to one is worth its lines run.
//!
//! Design: [command-table](/docs/design/command-table.md)

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use super::command::{CommandParser, HelpEntry};
use super::lex::Token;
use super::text_ui::Response;
use crate::apps::command::definitions::{Command, Diagnostic, Invocation};
use crate::apps::command::eval::{Control, Evaluated};
use crate::apps::command::macros::Macros;
use crate::apps::session::State;

/// The macros, shared with the text UI that defines them.
pub struct MacroParser {
    macros: Arc<Mutex<Macros>>,
}

impl MacroParser {
    pub fn new(macros: Arc<Mutex<Macros>>) -> Self {
        Self { macros }
    }

    fn macros(&self) -> std::sync::MutexGuard<'_, Macros> {
        self.macros.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl CommandParser for MacroParser {
    async fn dispatch(
        &mut self,
        _tokens: &[Token],
        _line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        None
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        self.macros().help()
    }

    fn command(&self, word: &str) -> Option<Command> {
        self.macros().command(word).cloned()
    }

    fn evaluate(
        &mut self,
        bound: &Invocation<'_>,
        _state: &mut State,
    ) -> Option<Result<Evaluated, Diagnostic>> {
        let lines = self.macros().lines(bound)?;
        Some(Ok(Evaluated::then(Control::Run(lines))))
    }
}
