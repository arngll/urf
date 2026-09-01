// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Application layer for ubpq.
//!
//! - Shared auth/session layer used by all interactive servers
//! - HTTP web UI: Status pages via axum
//! - Telnet server: Async TCP access with login/auth and command processing
//! - SSH server: Secure shell access via russh
//! - AGW API: (future)

pub mod aprs_is;
pub mod auth;
pub mod bbs;
pub mod command;
pub mod commands;
pub mod fbb_receive;
pub mod finger;
pub mod format;
pub mod forward;
pub mod ftp;
pub mod http;
pub mod imap;
pub mod isp;
pub mod mail_admin;
pub mod mqtt;
pub mod nntp;
pub mod node;
pub mod pop3;
pub mod radio;
pub mod relay;
pub mod rhp;
pub mod session;
pub mod session_policy;
pub mod smtp;
pub mod ssh;
pub mod telnet;
pub mod tls;
pub mod tnc_emu;
pub mod tty;
pub mod upnp;
pub mod util;
pub mod webconfig;
pub mod webmail;

#[cfg(test)]
pub(crate) mod test_helpers;
