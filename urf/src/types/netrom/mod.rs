// SPDX-License-Identifier: ISC

//! NET/ROM types surviving in the session server: node aliases
//! and route quality.

pub(crate) mod alias;
pub mod routing;

pub use alias::{Alias, InvalidAlias};
