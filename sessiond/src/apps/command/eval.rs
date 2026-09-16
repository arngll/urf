// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Eval: what an operation gives back.  A call is worth a value, which
//! Print renders, and may ask for something the session does with
//! the line: to end, or to change mode.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use super::definitions::{Command, Diagnostic, Invocation, Value};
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

/// What a verb does: the bound call and the session, to its value.
pub type Operation =
    Box<dyn FnMut(&Invocation<'_>, &mut State) -> Result<Evaluated, Diagnostic> + Send>;
