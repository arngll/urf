// SPDX-License-Identifier: ISC

//! The session daemon: it terminates telnet and SSH and offers their
//! circuits on the session interface.

pub(crate) mod telnet;
pub mod terminals;
