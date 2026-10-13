// SPDX-License-Identifier: ISC

//! What the live tests share, across packetd and the stations built on
//! it: a child process that dies with the test and keeps what it
//! said, ports nothing else holds, a log directory that survives a
//! failure when asked, a telnet client that shows the whole
//! conversation, a serial line to a TCP port, and the packetd processes
//! a station test stands up.
//!
//! A test spawns processes and asks them questions; what this crate
//! holds is the asking, so each suite says only what it is testing.

#![warn(
    missing_docs,
    clippy::return_self_not_must_use,
    clippy::cast_lossless,
    clippy::manual_let_else,
    clippy::map_unwrap_or,
    clippy::single_match_else,
    clippy::unused_self,
    clippy::unnecessary_wraps,
    clippy::struct_excessive_bools,
    clippy::needless_pass_by_value
)]

pub mod logs;
pub mod packetd;
pub mod ports;
pub mod process;
pub mod pty;
pub mod telnet;
pub mod wait;

pub use logs::{LogDir, log_dir, socket_at};
pub use ports::free_ports;
pub use process::{ChildGuard, log_says, plain, spawn, tail, write_file};
pub use pty::SerialLine;
pub use telnet::{Telnet, strip_telnet};
pub use wait::{
    connect, polled, tried, tried_async, until, until_async, wait_for_port, wait_for_socket,
};
