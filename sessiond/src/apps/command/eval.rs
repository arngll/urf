//! Evaluates a parsed command and returns its value.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)
//
// SPDX-License-Identifier: ISC

use std::future::Future;
use std::pin::Pin;

use super::definitions::{Command, Diagnostic, Invocation, Value, ValueType};
use super::read::Form;
use crate::apps::session::State;
use crate::apps::session::mode::Next;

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

/// A set a definitions file binds: what each operation reads of its
/// call, and how a call is bound to one.  CLD's ROUTINE, typed.
pub(crate) trait Bound: Sized + Send + 'static {
    /// The set's name, which a definitions file binding it states.
    const NAME: &'static str;

    /// The operations in the set, each with what it reads of its
    /// call; a definitions list is held to these.
    fn signatures() -> &'static [Signature];

    /// The operation `operation` names, bound to what the call gave.
    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic>;
}

/// A bound set whose operations run on the stack, against a context.
#[async_trait::async_trait]
pub(crate) trait Commands: Bound {
    /// What the operations run against: the controller, or the
    /// handles the set needs.
    type Context: Send;

    /// Run, for what the call is worth and what it asks of the session.
    async fn run(
        self,
        context: &mut Self::Context,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic>;
}

/// What an operation reads of the call it is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signature {
    pub operation: &'static str,
    pub params: &'static [Reads],
    pub quals: &'static [Reads],
}

/// One parameter or qualifier an operation reads: its declared name
/// and type, and whether the operation takes its absence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reads {
    pub name: &'static str,
    pub ty: ValueType,
    pub optional: bool,
}

impl Reads {
    pub(crate) const fn required(name: &'static str, ty: ValueType) -> Self {
        Self { name, ty, optional: false }
    }

    pub(crate) const fn optional(name: &'static str, ty: ValueType) -> Self {
        Self { name, ty, optional: true }
    }
}
