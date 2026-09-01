// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Forwarding — outgoing session driver and forward engine task.
//!
//! This module contains:
//! - [`session`]: drives an individual outgoing forward session over L4.
//! - [`task`]: the long-lived forward engine task (timer loop, command
//!   processing, session spawning, housekeeping).

mod session;
pub mod task;

pub use session::run_forward_session;
