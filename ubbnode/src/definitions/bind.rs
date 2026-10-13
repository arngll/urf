// SPDX-License-Identifier: ISC

use super::{Diagnostic, Invocation, ValueType};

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
