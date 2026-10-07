// SPDX-License-Identifier: ISC

//! Dialling a tonic service: `http://host:port`, or `unix:/path` for
//! a socket on this host.  The `call` binary and the tests reach the
//! session interface this way; the modem adapter reaches a modem
//! over its Unix socket with [`unix`].

pub use urf::dial::{dial, unix};
