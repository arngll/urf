// SPDX-License-Identifier: ISC

use super::{Diagnostic, Invocation, ValueType};

/// A command set that a definitions file can bind: the parameters each
/// operation reads, and how a call is converted to an operation.  This is a
/// typed form of CLD's ROUTINE.
pub(crate) trait Bound: Sized + Send + 'static {
    /// The set's name, as a definitions file gives it in `binds`.
    const NAME: &'static str;

    /// The operations in the set and what each reads from its call.  The
    /// definitions that bind the set are checked against these.
    fn signatures() -> &'static [Signature];

    /// Convert a call to the operation named `operation`.
    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic>;
}

/// The parameters and qualifiers an operation reads from its call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signature {
    pub operation: &'static str,
    pub params: &'static [Reads],
    pub quals: &'static [Reads],
}

/// One parameter or qualifier that an operation reads: its declared name
/// and type, and whether it may be left out.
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
