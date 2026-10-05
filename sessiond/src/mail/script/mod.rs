// SPDX-License-Identifier: MIT

//! Connect script system — multi-hop connections, time bands, retry logic.
//!
//! Scripts are parsed from configuration and executed by the forward
//! session to establish connections through intermediate nodes.

pub(crate) mod executor;
pub(crate) mod parser;
pub(crate) mod types;

pub(crate) use executor::Script;
pub(crate) use parser::parse_script;
pub(crate) use types::ScriptFlags;
