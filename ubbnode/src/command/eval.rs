//! Evaluates a parsed command and returns its value.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)
//
// SPDX-License-Identifier: ISC

use std::future::Future;
use std::pin::Pin;

use crate::bbs::Composition;
use crate::definitions::bind::Bound;
use crate::definitions::read::Form;
use crate::definitions::{Command, Diagnostic, Value};
use crate::session::State;
use crate::session::mode::Next;
use urf_mail::message;

/// Outcome of the command on the session
///
/// Some commands have side-effects on the session itself; a
/// call to `EXIT`, for example, will stop the REPL, while a
/// call from the BBS to the node will transition into a new
/// mode.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Control {
    Stay,
    Exit,
    Transition(Next),
    Compose(Box<Composition>),
}

impl Control {
    pub(crate) fn leaves(&self) -> bool {
        match self {
            Self::Stay | Self::Compose(_) => false,
            Self::Exit | Self::Transition(_) => true,
        }
    }
}

/// The evaluated body of the "call".
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    Value(Evaluated),
    Expanded(Expansion),
}

/// A fully expanded command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Expansion {
    pub body: Vec<Form>,
    pub scope: Vec<(Command, Option<Value>)>,
}

/// The command's fully evaluated value, and a side-effect on the session,
/// if any.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Evaluated {
    pub value: Option<Value>,
    pub control: Control,
}

impl Evaluated {
    pub(crate) fn value(value: Value) -> Self {
        Self { value: Some(value), control: Control::Stay }
    }

    pub(crate) fn nothing() -> Self {
        Self { value: None, control: Control::Stay }
    }

    pub(crate) fn text(text: impl Into<String>) -> Self {
        Self::value(Value::Text(text.into()))
    }

    pub(crate) fn then(control: Control) -> Self {
        Self { value: None, control }
    }
}

pub(crate) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A command set whose operations the stack can run, given a context.
#[async_trait::async_trait]
pub(crate) trait Commands: Bound {
    /// What the operations run against: the controller, or the
    /// handles the set needs.
    type Context: Send + Sync;

    fn area(context: &Self::Context) -> Option<message::Area> {
        let _ = context;
        None
    }

    /// Run the operation, and return its value and its effect on the
    /// session.
    async fn run(
        self,
        context: &mut Self::Context,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic>;
}
