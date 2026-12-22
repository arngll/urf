// SPDX-License-Identifier: ISC

//! Starts `axinetd` for the live tests.

use std::path::Path;
use std::time::Duration;

use crate::packetd::{Address, Bins};
use crate::process::{ChildGuard, level, spawn_publishing};

/// The arguments for one station's `axinetd`.
pub struct Axinetd {
    args: Vec<String>,
}

impl Axinetd {
    /// Serve the modem interface on a port of 127.0.0.1 that the kernel
    /// picks.
    pub fn serving() -> Self {
        Self { args: vec!["--listen".to_owned(), loopback(0)] }
    }

    /// The UDP port to send from and receive on.
    #[must_use]
    pub fn bind(self, port: u16) -> Self {
        self.arg("--bind", loopback(port))
    }

    /// A channel and its UDP peer.  Every frame transmitted on the
    /// channel goes to the peer, and every datagram from the peer is a
    /// frame received on the channel.
    #[must_use]
    pub fn peer(self, channel: &str, port: u16) -> Self {
        self.channel("--peer", channel, port)
    }

    /// A channel whose peer listens for TCP: this end connects, as
    /// LinBPQ's `TCP-Master` does.
    #[must_use]
    pub fn tcp_connect(self, channel: &str, port: u16) -> Self {
        self.channel("--tcp-connect", channel, port)
    }

    /// A channel whose peer connects over TCP, as LinBPQ's `TCP-Slave`
    /// does.
    #[must_use]
    pub fn tcp_listen(self, channel: &str, port: u16) -> Self {
        self.channel("--tcp-listen", channel, port)
    }

    /// A channel whose peer is a KISS host that connects over TCP, as a
    /// KISS TNC's TCP port does.
    #[must_use]
    pub fn kiss_listen(self, channel: &str, port: u16) -> Self {
        self.channel("--kiss-listen", channel, port)
    }

    /// Start `axinetd`, logging to `log`, and wait until its modem
    /// interface is listening.  Returns the process and that interface's
    /// address.
    pub fn start(self, bins: &Bins, log: &Path) -> (ChildGuard, Address) {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let mut child =
            spawn_publishing(&bins.bin("axinetd"), &args, log, &[("RUST_LOG", &level())]);
        let modem = Address::Tcp(child.bound("modem", Duration::from_secs(10)));
        (child, modem)
    }

    fn channel(self, flag: &str, channel: &str, port: u16) -> Self {
        self.arg(flag, format!("{channel}={}", loopback(port)))
    }

    fn arg(mut self, flag: &str, value: String) -> Self {
        self.args.extend([flag.to_owned(), value]);
        self
    }
}

fn loopback(port: u16) -> String {
    format!("127.0.0.1:{port}")
}
