// SPDX-License-Identifier: ISC

pub mod bid;
pub mod files;
pub mod finger;
pub mod ftp;
pub mod imap;
pub mod nntp;
pub mod pop3;
pub mod relay;
pub mod rfc822;
pub mod servers;
pub mod sftp;
pub mod smtp;
pub mod table;
pub mod telnet;
pub mod wire;

#[cfg(feature = "fuzz")]
pub mod fuzz;
