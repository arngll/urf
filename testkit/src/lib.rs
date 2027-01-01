// SPDX-License-Identifier: ISC

//! Shared support for the live tests of packetd and of the stations built
//! on it: child processes that are killed when the test ends and whose
//! output is kept, ports that no other test run is using, a log directory
//! that can be kept after a failure, a telnet client that records the
//! whole conversation, a serial line connected to a TCP port, and the
//! packetd processes that a station test starts.

#[cfg(feature = "services")]
pub mod files;
pub mod ipmodemd;
pub mod jnos2;
pub mod linbpq;
pub mod logs;
#[cfg(feature = "services")]
pub mod messagesd;
#[cfg(any(
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "illumos",
    target_os = "linux",
    target_os = "netbsd",
    target_os = "openbsd"
))]
pub mod netns;
pub mod packetd;
pub mod ports;
pub mod process;
pub mod pty;
#[cfg(feature = "services")]
pub mod simulation;
#[cfg(feature = "services")]
pub mod stationd;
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
