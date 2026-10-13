// SPDX-License-Identifier: ISC

//! The CONVERS conference, as NOS and JNOS speak it.
//!
//! Design: [convers](/docs/ubbnode/design/convers.md)

pub(crate) mod engine;
pub(crate) mod protocol;
pub(crate) mod types;

pub(crate) use engine::Conference;
pub(crate) use types::{Id, Say};
