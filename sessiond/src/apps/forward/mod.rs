// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Forwarding — outgoing session driver and forward engine task.
//!
//! This module contains:
//! - [`session`]: drives an individual outgoing forward session over L4.
//! - [`task`]: the long-lived forward engine task (timer loop, command
//!   processing, session spawning, housekeeping).

mod abtp;
mod session;
pub mod task;

pub use abtp::run_abtp_session;
pub use session::run_forward_session;
