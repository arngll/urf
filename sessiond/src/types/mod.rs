// SPDX-License-Identifier: MIT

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
//! - [`message`] — Message identity and classification types.
//! - [`mheard`] — Heard-stations table types.
//! - [`user`] — User profile and permission flags.
//! - [`wp`] — White Pages record types.

pub mod abtp;
pub(crate) mod arngll;
pub mod config;
pub mod crypto;
pub(crate) mod duration;
pub mod fwd_history;
pub(crate) mod keys;
pub mod message;
pub(crate) mod mheard;
pub mod netrom;
pub mod port;
pub(crate) mod rose;
pub mod station;
pub(crate) mod time;
pub(crate) mod user;
pub(crate) mod wp;
