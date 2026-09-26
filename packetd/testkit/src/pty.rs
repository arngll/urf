// SPDX-License-Identifier: MIT

//! A serial line to a TCP port, for a program that reaches its TNC
//! only by a serial device.
//!
//! JNOS2's own TCP/IP stack is the only one its network interfaces
//! see, so on a host without a tun device the one way out of it is a
//! serial port.  A pseudo-terminal is that port: the program opens its
//! slave as it would a TNC's device, and what it writes is copied from
//! the master to a TCP connection, and what the connection brings to
//! the master, both ways, byte for byte.

use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::time::Duration;

use rustix::fs::{Mode, OFlags};
use rustix::pty::OpenptFlags;
use rustix::termios::OptionalActions;

/// A pseudo-terminal whose master is joined to a TCP connection.
///
/// The slave is held open and raw from the start, so nothing written
/// to it before the program opens it is echoed back or read as lines;
/// the copying stops when the connection or the program goes.
pub struct SerialLine {
    slave: PathBuf,
    /// Held open, since a master whose slave nobody holds reads an
    /// error rather than waiting for the program to open it.
    _held: OwnedFd,
}

impl SerialLine {
    /// A line whose far end is the TCP listener on `port`, connected
    /// to within `timeout`.
    pub fn to_port(port: u16, timeout: Duration) -> Self {
        let master = rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)
            .expect("open a pseudo-terminal");
        rustix::pty::grantpt(&master).expect("grant the pseudo-terminal");
        rustix::pty::unlockpt(&master).expect("unlock the pseudo-terminal");
        let slave = PathBuf::from(
            rustix::pty::ptsname(&master, Vec::new())
                .expect("name the slave")
                .into_string()
                .expect("a slave name in UTF-8"),
        );
        let held = rustix::fs::open(&slave, OFlags::RDWR | OFlags::NOCTTY, Mode::empty())
            .expect("open the slave");
        let mut termios = rustix::termios::tcgetattr(&held).expect("read the slave's modes");
        termios.make_raw();
        rustix::termios::tcsetattr(&held, OptionalActions::Now, &termios)
            .expect("make the slave raw");

        let stream = super::wait::connect(port, timeout);
        let master = std::fs::File::from(master);
        copy(
            master.try_clone().expect("clone the master"),
            stream.try_clone().expect("clone the stream"),
        );
        copy(stream, master);
        Self { slave, _held: held }
    }

    /// The slave's path, `/dev/pts/N`.
    pub fn slave(&self) -> &std::path::Path {
        &self.slave
    }
}

/// Copy `from` to `to` on a thread of its own until either ends.
fn copy(mut from: impl Read + Send + 'static, mut to: impl Write + Send + 'static) {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n @ 1..) = from.read(&mut chunk) {
            if to.write_all(&chunk[..n]).is_err() {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests;
