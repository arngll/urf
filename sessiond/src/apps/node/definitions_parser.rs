// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! A parser in the command stack built from command definitions:
//! they are what the stack reads a line against, and an operation
//! registered for each verb's name is what evaluates a call to it.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::collections::HashMap;

use async_trait::async_trait;

use super::command::{CommandParser, HelpEntry};
use super::lex::Token;
use super::text_ui::Response;
use crate::apps::command::definitions::{Command, Definitions, Diagnostic, Invocation};
use crate::apps::command::eval::{Evaluated, Operation};
use crate::apps::session::State;

/// Definitions and an operation per verb.
pub struct DefinitionsParser {
    definitions: Definitions,
    operations: HashMap<String, Operation>,
}

impl DefinitionsParser {
    /// A parser over `definitions`; every verb in it must be given an
    /// operation before the parser is used.
    pub fn new(definitions: Definitions) -> Self {
        Self { definitions, operations: HashMap::new() }
    }

    /// The operation for `verb`, by its full name.
    pub fn on(mut self, verb: &str, operation: Operation) -> Self {
        self.operations.insert(verb.to_ascii_uppercase(), operation);
        self
    }
}

#[async_trait]
impl CommandParser for DefinitionsParser {
    async fn dispatch(
        &mut self,
        _tokens: &[Token],
        _line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        None
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        self.definitions.help()
    }

    fn abbrev(&self, word: &str) -> Option<String> {
        self.definitions.abbrev(word).map(str::to_owned)
    }

    fn command(&self, word: &str) -> Option<Command> {
        self.definitions.command(word).cloned()
    }

    async fn evaluate(
        &mut self,
        bound: &Invocation<'_>,
        state: &mut State,
    ) -> Option<Result<Evaluated, Diagnostic>> {
        self.definitions.command(&bound.verb.name)?;
        let Some(operation) = self.operations.get_mut(&bound.verb.name) else {
            return Some(Err(Diagnostic::Unknown(bound.verb.name.clone())));
        };
        Some(operation.perform(bound, state).await)
    }
}
