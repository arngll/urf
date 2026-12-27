// SPDX-License-Identifier: ISC

use std::time::Duration;

pub mod answering;
pub mod child;
pub mod command;
pub mod program;
pub mod programs;
pub mod pty;
pub mod session;
pub mod station_socket;
pub mod tty;
pub mod ttylink;

pub const IDLE_LIMIT: Duration = Duration::from_secs(300);
