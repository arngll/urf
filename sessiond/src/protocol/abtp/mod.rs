// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Authenticated Block Transfer Protocol (ABTP).
//!
//! A modern, authenticated file and stream transfer protocol featuring:
//!
//! - **COBS framing**: Consistent Overhead Byte Stuffing for efficient,
//!   constant-overhead framing via the [`cobs`] crate.
//! - **HMAC-SHA256 authentication**: Per-frame integrity verification using
//!   session keys derived from SRP-6a exchanges.
//! - **Selective retransmission**: Block-oriented recovery of missing frames
//!   without restarting the entire transfer.
//! - **Dual-mode operation**: Supports both file transfer and authenticated
//!   interactive command/response sessions.
//!
//! # Protocol Overview
//!
//! ```text
//! [COBS-encoded frame] 0x00  (delimiter)
//!
//! Frame layout (inside COBS envelope):
//! ┌───────┬─────┬─────┬──────┬─────┬──────┬─────┬─────────┬──────┐
//! │ Flags │ Ver │ Dir │ Type │ Seq │ Retx │ Len │ Payload │ HMAC │
//! │  1B   │ 1B  │ 1B  │ 1B   │ 2B  │  2B  │ 2B  │ 0-64k  │ 16B  │
//! └───────┴─────┴─────┴──────┴─────┴──────┴─────┴─────────┴──────┘
//! ```
//!
//! # Modules
//!
//! - [`frame`] — Frame encoding, decoding, and types.
//! - [`framing`] — COBS framing and stream reassembly.
//! - [`handshake`] — SRP-6a key exchange before the first frame.
//! - [`session`] — Session state machine and transfer context.

pub mod frame;
pub mod framing;
pub mod handshake;
pub mod session;
