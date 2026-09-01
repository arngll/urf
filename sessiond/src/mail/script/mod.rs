// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Connect script system — multi-hop connections, time bands, retry logic.
//!
//! Scripts are parsed from configuration and executed by the forward
//! session to establish connections through intermediate nodes.

pub mod executor;
pub mod parser;
pub mod types;

pub use executor::ScriptExecutor;
pub use parser::{check_time_band, parse_script};
pub use types::{MsgTypeFilter, ScriptCommand, ScriptFlags};
