// SPDX-License-Identifier: ISC

//! A parser in the command stack built from command definitions and
//! the command set they bind: the definitions are what the stack
//! reads a line against, and the set is what a call is bound to and
//! run as.
//!
//! Design: [command-definitions](/docs/sessiond/design/command-definitions.md)

use async_trait::async_trait;

use super::stack::{CommandParser, HelpEntry};
use crate::command::definitions::Binding;
use crate::command::definitions::Command;
use crate::command::definitions::Diagnostic;
use crate::command::definitions::Invocation;
use crate::command::eval::Commands;
use crate::command::eval::Evaluated;
use crate::session::State;

/// Definitions and the command set their operations are bound to.
pub(crate) struct DefinitionsParser<C: Commands> {
    definitions: Binding<C>,
    context: C::Context,
}

impl<C: Commands> DefinitionsParser<C> {
    /// A parser over `definitions`, whose operations run against
    /// `context`; the definitions must bind `C` and are held to its
    /// signatures.
    pub(crate) fn new(definitions: Binding<C>, context: C::Context) -> Self {
        Self { definitions, context }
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
