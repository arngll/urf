// SPDX-License-Identifier: ISC

//! A parser for the command stack, built from command definitions and the
//! command set they bind.  The stack reads a line against the definitions,
//! and each call is then bound to an operation in the set and run.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use async_trait::async_trait;
use bstr::BStr;

use super::stack::CommandParser;
use crate::command::eval::Commands;
use crate::command::eval::Evaluated;
use crate::definitions::Abbrev;
use crate::definitions::Binding;
use crate::definitions::Command;
use crate::definitions::Diagnostic;
use crate::definitions::HelpEntry;
use crate::definitions::Invocation;
use crate::session::State;
use urf_mail::message;

/// Definitions and the command set their operations are bound to.
pub(crate) struct DefinitionsParser<C: Commands> {
    definitions: Binding<C>,
    context: C::Context,
}

impl<C: Commands> DefinitionsParser<C> {
    /// Create a parser over `definitions`, whose operations run against
    /// `context`.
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

    fn abbrev(&self, word: &BStr) -> Option<Abbrev> {
        self.definitions.abbrev(word).cloned()
    }

    fn command(&self, word: &BStr) -> Option<Command> {
        self.definitions.command(word).cloned()
    }

    fn area(&self) -> Option<message::Area> {
        C::area(&self.context)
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
