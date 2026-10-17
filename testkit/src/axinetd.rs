// SPDX-License-Identifier: ISC

//! `axinetd`, as the live tests stand it up.

use std::path::Path;
use std::time::Duration;

use crate::packetd::Bins;
use crate::process::{ChildGuard, spawn};
use crate::wait::wait_for_port;

/// One `axinetd` for a station.
pub struct Axinetd {
    modem: u16,
    args: Vec<String>,
}

impl Axinetd {
    /// The modem interface served on `modem` at 127.0.0.1.
    pub fn serving(modem: u16) -> Self {
        Self { modem, args: vec!["--listen".to_owned(), loopback(modem)] }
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

    /// Start it, logging to `log`; ready when the modem interface
    /// listens.
    pub fn start(self, bins: &Bins, log: &Path) -> ChildGuard {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let child = spawn(&bins.bin("axinetd"), &args, log);
        wait_for_port("axinetd", self.modem, Duration::from_secs(10));
        child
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
