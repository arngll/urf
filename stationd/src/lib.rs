// SPDX-License-Identifier: ISC

pub mod finger;
pub mod ftp;
pub mod imap;
pub mod nntp;
pub mod pop3;
pub mod relay;
pub mod servers;
pub mod sftp;
pub mod smtp;
pub mod table;

#[cfg(feature = "fuzz")]
pub mod fuzz;

#[cfg(test)]
pub(crate) mod test_helpers;
