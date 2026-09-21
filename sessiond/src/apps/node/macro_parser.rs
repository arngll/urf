// SPDX-License-Identifier: MIT

//! The session's macros as a parser on the stack: their definitions
//! are read like any list's, and a call to one is worth its body
//! evaluated in its scope.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use super::command::{CommandParser, HelpEntry};
use crate::apps::command::definitions::{Command, Diagnostic, Invocation};
use crate::apps::command::eval::{Evaluated, Expansion};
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
    fn help_entries(&self) -> Vec<HelpEntry> {
        self.macros().help()
    }

    fn names(&self) -> Vec<String> {
        self.macros().names()
    }

    fn command(&self, word: &str) -> Option<Command> {
        self.macros().command(word).cloned()
    }

    fn expansion(&self, bound: &Invocation<'_>) -> Option<Expansion> {
        self.macros().expansion(bound)
    }

    async fn evaluate(
        &mut self,
        _bound: &Invocation<'_>,
        _state: &mut State,
    ) -> Option<Result<Evaluated, Diagnostic>> {
        None
    }
}
