// SPDX-License-Identifier: ISC

//! Connect script system — multi-hop connections, time bands, retry logic.
//!
//! Scripts are parsed from configuration and executed by the forward
//! session to establish connections through intermediate nodes.

pub mod executor;
pub mod parser;
pub mod types;

pub use executor::Script;
pub use parser::parse_script;
pub use types::ScriptFlags;
