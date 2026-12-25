// SPDX-License-Identifier: ISC

//! NET/ROM types: node aliases and route quality.

mod addresses;
pub(crate) mod alias;
pub mod codec;
pub mod routing;
#[cfg(feature = "packet-api")]
pub mod wire;

pub use addresses::Addresses;
pub use alias::{Alias, InvalidAlias};

pub fn label(id: &crate::station::Id, alias: Option<&Alias>) -> String {
    match alias {
        Some(alias) => format!("{id} ({alias})"),
        None => id.to_string(),
    }
}

#[cfg(any(test, feature = "test-util"))]
pub mod testing;
