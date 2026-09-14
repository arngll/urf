// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Shared type definitions for the usrv session server.
//!
//! Provides the foundational types used across crates:
//!
//! - [`station`] — Station identifiers: [`station::Callsign`], [`station::Ssid`],
//!   [`station::Id`] (identity).
//! - [`config`] — Configuration data types (`station::Config` and sub-configs).
//! - [`netrom`] — Surviving NET/ROM types (route [`netrom::routing::Quality`]).
//! - [`port`] — Validated port numbers ([`port::Num`]).
//! - [`keys`] — SlotMap arena keys ([`keys::SessionKey`]).
//! - [`crypto`] — Cryptographic primitives for authentication.
//! - [`fwd_history`] — Forwarding history types for dynamic path selection.
//! - [`bid`] — BID deduplication entry type.
//! - [`message`] — Message identity and classification types.
//! - [`mheard`] — Heard-stations table types.
//! - [`user`] — User profile and permission flags.
//! - [`wp`] — White Pages record types.

pub mod abtp;
pub mod arngll;
pub mod bid;
pub mod config;
pub mod crypto;
pub mod fwd_history;
pub mod keys;
pub mod message;
pub mod mheard;
pub mod netrom;
pub mod port;
pub mod rose;
pub mod station;
pub mod user;
pub mod wp;
