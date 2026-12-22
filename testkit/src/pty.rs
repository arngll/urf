// SPDX-License-Identifier: ISC

//! A serial line connected to a TCP port, for a program that can reach
//! its TNC only through a serial device.
//!
//! JNOS2's network interfaces use only its own TCP/IP stack, so on a host
//! without a tun device its only way out is a serial port.  A
//! pseudo-terminal stands in for that port.  The program opens the slave
//! as it would a TNC's device, and bytes are copied unchanged in both
//! directions between the master and a TCP connection.

use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::time::Duration;

use rustix::fs::{Mode, OFlags};
use rustix::pty::OpenptFlags;
use rustix::termios::OptionalActions;

/// A pseudo-terminal whose master is connected to a TCP connection.
///
/// The slave is held open in raw mode from the start, so that nothing
/// written to it before the program opens it is echoed back or read as
/// lines.  The copying stops when the TCP connection closes.  It does not
/// stop when the program closes the slave, because the slave is still held
/// open here.
pub struct SerialLine {
    slave: PathBuf,
    /// Held open because reading a master whose slave nobody has open
    /// returns an error instead of waiting for the program to open it.
    _held: OwnedFd,
}

impl SerialLine {
    /// Connect a line to the TCP listener on `port`, retrying for up to
    /// `timeout`.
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
