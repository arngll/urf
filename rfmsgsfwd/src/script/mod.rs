// SPDX-License-Identifier: ISC

//! Connect scripts, which make multi-hop connections, restrict them to
//! time bands, and retry them.
//!
//! Scripts are parsed from configuration and executed by the forward
//! session to establish connections through intermediate nodes.

pub mod executor;
pub mod parser;
pub mod types;

pub use executor::Script;
pub use parser::parse_script;
pub use types::ScriptFlags;
