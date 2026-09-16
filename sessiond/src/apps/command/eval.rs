// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Eval: what an operation gives back.  A call is worth a value, which
//! Print renders, and may ask for something the session does with
//! the line: to end, or to change mode.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use super::definitions::{Command, Diagnostic, Invocation, Value, ValueType};
use super::read::Form;
use crate::apps::session::State;
use crate::apps::session::mode::Next;

/// What a call asks of the session besides its value.
#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    Stay,
    Exit,
    Transition(Next),
    /// The body this call stands for: the stack evaluates it in the
    /// call's scope, and the call is worth the last.
    Run(Expansion),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expansion {
    pub body: Vec<Form>,
    pub scope: Vec<(Command, Option<Value>)>,
}

/// A call's value and what it asks of the session.
#[derive(Debug, Clone, PartialEq)]
pub struct Evaluated {
    pub value: Option<Value>,
    pub control: Control,
}

impl Evaluated {
    pub fn value(value: Value) -> Self {
        Self { value: Some(value), control: Control::Stay }
    }

    pub fn nothing() -> Self {
        Self { value: None, control: Control::Stay }
    }

    pub fn then(control: Control) -> Self {
        Self { value: None, control }
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

type Bound = Box<dyn FnMut(&Invocation<'_>, &mut State) -> Result<Evaluated, Diagnostic> + Send>;
type Asked = Box<dyn FnMut(Values) -> BoxFuture<'static, Result<Evaluated, Diagnostic>> + Send>;

/// The values a call was bound to, owned, for an operation that
/// outlives the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Values {
    pub params: Vec<Value>,
    pub quals: BTreeMap<String, Value>,
}

/// What a verb does: the bound call and the session, to its value.
/// A `Sync` operation may change the session; a `Query` takes the
/// values and awaits what it asks of the engine or a service.
pub enum Operation {
    Sync(Bound),
    Query(Asked),
}

impl Operation {
    pub fn sync<F>(f: F) -> Self
    where
        F: FnMut(&Invocation<'_>, &mut State) -> Result<Evaluated, Diagnostic> + Send + 'static,
    {
        Self::Sync(Box::new(f))
    }

    pub fn query<F, Fut>(mut f: F) -> Self
    where
        F: FnMut(Values) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Evaluated, Diagnostic>> + Send + 'static,
    {
        Self::Query(Box::new(move |values| Box::pin(f(values))))
    }

    pub async fn perform(
        &mut self,
        bound: &Invocation<'_>,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Sync(f) => f(bound, state),
            Self::Query(f) => {
                f(Values { params: bound.params.clone(), quals: bound.quals.clone() }).await
            }
        }
    }
}

/// A set of commands as an operation each: bound from the call its
/// definition reads, run for its value.  CLD's ROUTINE, typed.
pub trait Commands: Sized + Send + 'static {
    /// What the operations run against: the controller, or the
    /// handles the set needs.
    /// The set's name, which a definitions file binding it states.
    const NAME: &'static str;

    type Context: Send;

    /// The operations in the set, each with what it reads of its
    /// call; a definitions list is held to these.
    fn signatures() -> &'static [Signature];

    /// The operation `operation` names, bound to what the call gave.
    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic>;

    /// Run, for what the call is worth and what it asks of the session.
    fn run<'a>(
        self,
        context: &'a mut Self::Context,
        state: &'a mut State,
    ) -> BoxFuture<'a, Result<Evaluated, Diagnostic>>;
}

/// What an operation reads of the call it is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub operation: &'static str,
    pub params: &'static [Reads],
    pub quals: &'static [Reads],
}

/// One parameter or qualifier an operation reads: its declared name
/// and type, and whether the operation takes its absence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reads {
    pub name: &'static str,
    pub ty: ValueType,
    pub optional: bool,
}

impl Reads {
    pub const fn required(name: &'static str, ty: ValueType) -> Self {
        Self { name, ty, optional: false }
    }

    pub const fn optional(name: &'static str, ty: ValueType) -> Self {
        Self { name, ty, optional: true }
    }
}
