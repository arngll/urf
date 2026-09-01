// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! ISP email gateway — SMTP/POP3 client for internet mail relay.

pub mod config;
pub mod gateway;
pub mod mime;
pub mod pop3_client;
pub mod smtp_client;
