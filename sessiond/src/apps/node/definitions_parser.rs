// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! A parser in the command stack built from command definitions and
//! the command set they bind: the definitions are what the stack
//! reads a line against, and the set is what a call is bound to and
//! run as.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use async_trait::async_trait;

use super::command::{CommandParser, HelpEntry};
use crate::apps::command::definitions::{Command, Definitions, Diagnostic, Invocation};
use crate::apps::command::eval::{Commands, Evaluated};
use crate::apps::session::State;

/// Definitions and the command set their operations are bound to.
pub struct DefinitionsParser<C: Commands> {
    definitions: Definitions,
    context: C::Context,
}

impl<C: Commands> DefinitionsParser<C> {
    /// A parser over `definitions`, whose operations run against
    /// `context`; the definitions must bind `C` and are held to its
    /// signatures.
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
impl<C: Commands> CommandParser for DefinitionsParser<C> {
    fn help_entries(&self) -> Vec<HelpEntry> {
        self.definitions.help()
    }

    fn names(&self) -> Vec<String> {
        self.definitions.commands().iter().map(|c| c.name.clone()).collect()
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
