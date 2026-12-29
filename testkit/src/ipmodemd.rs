// SPDX-License-Identifier: ISC

//! Starts `ipmodemd` for the live tests.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::logs::socket_beside;
use crate::packetd::{Address, Bins};
use crate::process::{ChildGuard, level, spawn_publishing};

/// The sockets and channels of one station's `ipmodemd`.
pub struct Config {
    sockets: String,
    channels: String,
}

impl Config {
    /// Serve the modem interface on a Unix socket beside the log.
    pub fn serving() -> Self {
        Self { sockets: String::new(), channels: String::new() }
    }

    /// The UDP port to send from and receive on.
    #[must_use]
    pub fn bind(self, port: u16) -> Self {
        self.socket("udp", "udp", port)
    }

    /// A channel and its UDP peer.  Every frame transmitted on the
    /// channel for `station` goes to the peer, and every datagram from
    /// the peer is a frame received on the channel.
    #[must_use]
    pub fn peer(self, channel: &str, station: &str, port: u16) -> Self {
        self.channel(channel, station, &format!("udp \"udp\" \"127.0.0.1\" {port}"))
    }

    /// A channel whose peer listens for TCP: this end connects, as
    /// LinBPQ's `TCP-Master` does.
    #[must_use]
    pub fn tcp_connect(self, channel: &str, station: &str, port: u16) -> Self {
        self.channel(channel, station, &format!("tcp connect \"127.0.0.1\" {port}"))
    }

    /// A channel whose peer connects over TCP, as LinBPQ's `TCP-Slave`
    /// does.
    #[must_use]
    pub fn tcp_listen(self, channel: &str, station: &str, port: u16) -> Self {
        self.listen("tcp", channel, station, port)
    }

    /// A channel whose peer is a KISS host that connects over TCP, as a
    /// KISS TNC's TCP port does.
    #[must_use]
    pub fn kiss_listen(self, channel: &str, station: &str, port: u16) -> Self {
        self.listen("kiss", channel, station, port)
    }

    /// Start `ipmodemd`, logging to `log`, and wait until its modem
    /// interface is listening.  Returns the process and that interface's
    /// address.
    pub fn start(self, bins: &Bins, log: &Path) -> (ChildGuard, Address) {
        Self::start_with_file(bins, log, &self.sockets_and_channels())
    }

    pub fn start_with_file(
        bins: &Bins,
        log: &Path,
        sockets_and_channels: &str,
    ) -> (ChildGuard, Address) {
        let socket = socket_beside(log);
        let config = log.with_extension("kdl");
        write_config(&config, &socket, sockets_and_channels);
        serving_on(socket, bins, &[config.to_str().expect("a path in UTF-8")], log)
    }

    pub fn write(self, config: &Path, modem: &Path) {
        write_config(config, modem, &self.sockets_and_channels());
    }

    fn sockets_and_channels(&self) -> String {
        format!("{}{}", self.sockets, self.channels)
    }

    fn listen(self, framing: &str, channel: &str, station: &str, port: u16) -> Self {
        self.socket(channel, "tcp", port).channel(
            channel,
            station,
            &format!("{framing} listen \"{channel}\" \"127.0.0.1\""),
        )
    }

    fn socket(mut self, name: &str, transport: &str, port: u16) -> Self {
        self.sockets += &format!("socket \"{name}\" bind {transport} \"127.0.0.1\" {port}\n");
        self
    }

    fn channel(mut self, name: &str, station: &str, reach: &str) -> Self {
        self.channels += &format!(
            "channel \"{name}\" {{\n    broadcast \"NODES\" \"QST\"\n    route \"{station}\" {reach}\n}}\n"
        );
        self
    }
}

fn write_config(config: &Path, modem: &Path, sockets_and_channels: &str) {
    let kdl = format!("listen unix \"{}\"\n{sockets_and_channels}", modem.display());
    std::fs::write(config, kdl).unwrap_or_else(|e| panic!("write {}: {e}", config.display()));
}

fn serving_on(socket: PathBuf, bins: &Bins, args: &[&str], log: &Path) -> (ChildGuard, Address) {
    let child = spawn_publishing(&bins.bin("ipmodemd"), args, log, &[("RUST_LOG", &level())]);
    crate::wait::wait_for_socket("ipmodemd", &socket, Duration::from_secs(10));
    (child, Address::Unix(socket))
}
