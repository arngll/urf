// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Node command dispatch.
//!
//! Design: [node-mvc](/docs/design/node-mvc.md)
//!
//! Composable parsers handle command dispatch directly — each parser
//! holds the specific handles it needs and calls into `usrv_core`
//! functions.  [`TextUi`] wraps the parser stack and handles sysop
//! authentication (PASSWORD challenge/response).

pub(crate) mod base_parser;
pub mod command;
pub mod connect;
pub mod definitions_parser;
pub(crate) mod engine_parser;
pub(crate) mod lex;
pub mod macro_parser;
pub(crate) mod mode;
pub(crate) mod port_parser;
pub(crate) mod service_parsers;
pub(crate) mod sysop_parser;
pub mod text_ui;

pub use command::{CommandParser, CommandStack, HelpEntry};
pub use text_ui::{Response, TextUi};
