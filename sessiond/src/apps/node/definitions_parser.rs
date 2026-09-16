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
use crate::apps::command::definitions::{Command, Definitions, Diagnostic, Invocation};
use crate::apps::command::eval::{Commands, Evaluated, Operation};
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

/// Definitions and the command set their operations are bound to.
pub struct CommandsParser<C: Commands> {
    definitions: Definitions,
    context: C::Context,
}

impl<C: Commands> CommandsParser<C> {
    /// A parser over `definitions`, whose operations run against
    /// `context`; the definitions are held to `C`'s signatures.
    pub fn new(definitions: Definitions, context: C::Context) -> Result<Self, String> {
        match definitions.binds() {
            Some(set) if set == C::NAME => {}
            Some(set) => return Err(format!("the definitions bind {set}, not {}", C::NAME)),
            None => return Err(format!("the definitions bind no set; {} was expected", C::NAME)),
        }
        definitions.aligned_with(C::signatures())?;
        Ok(Self { definitions, context })
    }
}

#[async_trait]
impl<C: Commands> CommandParser for CommandsParser<C> {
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
        let command = self.definitions.command(&bound.verb.name)?;
        let operation = command.bind.clone();
        Some(match C::bind(&operation, bound) {
            Ok(commands) => commands.run(&mut self.context, state).await,
            Err(e) => Err(e),
        })
    }
}
