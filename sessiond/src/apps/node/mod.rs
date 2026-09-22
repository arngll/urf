// SPDX-License-Identifier: MIT

//! Node command dispatch.
//!
//! Design: [node-mvc](/docs/design/node-mvc.md)
//!
//! Composable parsers handle command dispatch directly — each parser
//! holds the specific handles it needs and calls into `usrv_core`
//! functions.  [`TextUi`] wraps the parser stack and handles sysop
//! authentication (PASSWORD challenge/response).

pub(crate) mod command;
pub(crate) mod connect;
pub(crate) mod definitions_parser;
pub(crate) mod mode;
pub(crate) mod node_commands;
pub(crate) mod service_commands;
pub(crate) mod station_commands;
pub(crate) mod sysop_commands;
pub(crate) mod text_ui;

pub(crate) use command::{CommandParser, CommandStack};
pub(crate) use text_ui::{Response, TextUi};
