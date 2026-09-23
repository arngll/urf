// SPDX-License-Identifier: MIT

//! Forwarding — outgoing session driver and forward engine task.
//!
//! This module contains:
//! - `session`: drives an individual outgoing forward session over L4.
//! - [`task`]: the long-lived forward engine task (timer loop, command
//!   processing, session spawning, housekeeping).

pub(crate) mod abtp;
pub(crate) mod session;
pub mod task;

pub(crate) use abtp::run_abtp_session;
pub(crate) use session::run_forward_session;
