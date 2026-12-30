// SPDX-License-Identifier: ISC

//! Node command dispatch.
//!
//! Design: [composable-commands](/docs/ubbnode/design/composable-commands.md)
//!
//! Commands are dispatched by a stack of parsers, each of which holds the
//! handles its commands need.  [`TextUi`] wraps the stack, and also
//! authenticates the sysop through the PASSWORD challenge and response.

pub(crate) mod connect;
pub(crate) mod mode;
pub(crate) mod network_commands;
pub(crate) mod network_listings;
pub(crate) mod node_commands;
pub(crate) mod service_commands;
pub(crate) mod station_commands;
pub(crate) mod sysop_commands;
pub(crate) mod text_ui;

pub(crate) use text_ui::{Response, TextUi};
