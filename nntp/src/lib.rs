// SPDX-License-Identifier: ISC

//! NNTP server — newsgroup access to BBS bulletins.

pub(crate) mod article;
pub(crate) mod groups;
pub mod server;
pub(crate) mod session;
mod wildmat;

#[cfg(feature = "fuzz")]
pub mod fuzz;
