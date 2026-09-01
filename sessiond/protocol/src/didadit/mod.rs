// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! DIDADIT file transfer protocol.
//!
//! Implements the standard "Data Is Data And Data Is Transferable"
//! protocol for interoperability with OpenBCM, LinKT, Paxon, and
//! WinSTOP BBS systems.
//!
//! # Protocol Overview
//!
//! DIDADIT provides reliable binary file transfer over packet radio
//! links using SLIP framing, CRC-16 integrity checks, and a simple
//! block-oriented state machine with selective retransmission.
//!
//! ```text
//! Sender                         Receiver
//!   │                                │
//!   │──── \n#DIDADIT#\n ──────────►  │
//!   │◄─── \n#OK#\n ──────────────   │
//!   │                                │
//!   │──── [INFO block] ──────────►  │
//!   │◄─── [START block] ─────────   │
//!   │                                │
//!   │──── [DATA block]* ─────────►  │
//!   │──── [FIN block] ──────────►   │
//!   │                                │
//!   │◄─── [FINACK] or [REQ] ─────   │
//!   │                                │
//! ```
//!
//! # Modules
//!
//! - [`framing`] — SLIP byte-stuffing and stream reassembly.
//! - [`block`] — Block encoding, decoding, CRC-16, and field types.
//! - [`session`] — Sans-IO session state machine.

pub mod block;
pub mod framing;
pub mod session;
