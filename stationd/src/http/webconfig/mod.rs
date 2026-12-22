// SPDX-License-Identifier: ISC

//! Web-based configuration interface for the station.
//!
//! Provides an editor for the configuration file and a page that shows
//! chat status.  All routes require sysop authentication by HTTP Basic
//! auth.

pub(crate) mod pages;
pub(crate) mod routes;
