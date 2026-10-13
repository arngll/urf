// SPDX-License-Identifier: ISC

//! Web-based configuration interface for ubbnode.
//!
//! Provides HTML forms for editing node, port, BBS, and chat configuration.
//! All routes require sysop authentication (Basic auth checked against
//! the node's sysop password).

pub(crate) mod pages;
pub(crate) mod routes;
