// SPDX-License-Identifier: MIT

//! The CONVERS conference, as NOS and JNOS speak it.
//!
//! Design: [convers](/docs/design/convers.md)

pub mod engine;
pub mod protocol;
pub mod types;

pub use engine::Conference;
pub use protocol::{Channel, Host, User};
pub use types::{DEFAULT, Id, Member, Say};
