// SPDX-License-Identifier: ISC

//! Node command dispatch.
//!
//! Design: [composable-commands](/docs/ubbnode/design/composable-commands.md)
//!
//! Composable parsers handle command dispatch directly — each parser
//! holds the specific handles it needs.  [`TextUi`] wraps the parser
//! stack and handles sysop authentication (PASSWORD
//! challenge/response).

pub(crate) mod connect;
pub(crate) mod mode;
pub(crate) mod node_commands;
pub(crate) mod service_commands;
pub(crate) mod station_commands;
pub(crate) mod sysop_commands;
pub(crate) mod text_ui;

pub(crate) use text_ui::{Response, TextUi};
