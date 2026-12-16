// SPDX-License-Identifier: ISC

//! NET/ROM types surviving in the session server: node aliases
//! and route quality.

pub(crate) mod alias;
pub mod routing;

pub use alias::{Alias, InvalidAlias};

pub fn label(id: &crate::types::station::Id, alias: Option<&Alias>) -> String {
    match alias {
        Some(alias) => format!("{id} ({alias})"),
        None => id.to_string(),
    }
}

#[cfg(any(test, feature = "test-util"))]
pub mod testing;
