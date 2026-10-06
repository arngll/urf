// SPDX-License-Identifier: ISC

//! Session-server core: registries, engine interfaces, and service
//! tasks.
//!
//! Design: [extraction](/docs/design/extraction.md)
//!
//! - [`transport`] — the control-plane interface to the protocol engine
//!   ([`transport::Connector`], with [`transport::Unattached`] as
//!   the null backend).
//! - [`engine`] — that interface spoken to ukza over gRPC.
//! - [`sessions`] — the session registry.
//! - [`session`] — routing for incoming engine sessions.
//! - [`monitor`] — frame monitor: decode-to-text, ring buffer, log.
//! - [`services`] — chat, mail forwarding, mail maintenance.
//! - [`events`] — shared event vocabulary.

pub(crate) use urf::backoff;
pub use urf::engine;
pub(crate) use urf::events;
pub mod monitor;
pub mod services;
pub use urf::session;
pub use urf::sessions;
pub use urf::transport;
