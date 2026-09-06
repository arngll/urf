// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The protocol engine, attached.
//!
//! Design: [session-interface](/docs/design/session-interface.md)
//!
//! [`crate::core::transport::Connector`] declares what usrv asks of
//! the protocol engine; [`crate::core::transport::Unattached`] is the
//! answer when there is no engine.  This module is the other answer:
//! a client of ukza's `Sessions` service, which registers listeners,
//! accepts the circuits they answer, opens circuits outbound, and
//! sends datagrams.
//!
//! The wire messages stay at this boundary.  [`address`] converts
//! them to and from usrv's parsed types, and nothing outside this
//! module names a `usession` message.

pub mod address;
