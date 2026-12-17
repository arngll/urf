// SPDX-License-Identifier: ISC

//! The packetd processes a station test stands up: an ether, one or
//! more packetd, and `call`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::process::{ChildGuard, env_path, level, spawn_publishing, write_file};

/// Where the built packetd binaries are.
pub struct Bins {
    dir: PathBuf,
}

impl Bins {
    /// The directory `PACKETD_BIN` names, which must hold `packetd`, `ether`
    /// and `call`.
    pub fn from_env() -> Self {
        Self::at(env_path("PACKETD_BIN"))
    }

    /// The binaries in `dir`, which must hold all three.
    pub fn at(dir: PathBuf) -> Self {
        for binary in ["packetd", "ether", "call", "packetctl"] {
            assert!(
                dir.join(binary).is_file(),
                "{} holds no built {binary}; run tools/interop.sh",
                dir.display()
            );
        }
        Self { dir }
    }

    /// The `packetd` binary.
    pub fn packetd(&self) -> PathBuf {
        self.dir.join("packetd")
    }

    /// The `ether` binary.
    pub fn ether(&self) -> PathBuf {
        self.dir.join("ether")
    }

    /// The `call` binary.
    pub fn call(&self) -> PathBuf {
        self.dir.join("call")
    }

    /// The `packetctl` binary.
    pub fn packetctl(&self) -> PathBuf {
        self.dir.join("packetctl")
    }

    /// Another binary built beside them, `axinetd` say.
    pub fn bin(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Run `call` with these arguments: whether it succeeded, and its
    /// stdout and stderr.
    pub fn place_call(&self, args: &[&str]) -> (bool, String, String) {
        let output = Command::new(self.call()).args(args).output().expect("run call");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }
}

/// Where a gRPC service is: a packetd's session interface, or the modem
/// a packetd is told to reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// At a TCP address.
    Tcp(std::net::SocketAddr),
    /// At a unix socket.
    Unix(PathBuf),
}

impl Address {
    /// At `port` on 127.0.0.1, where a test's `axinetd` serves its modem.
    pub fn loopback(port: u16) -> Self {
        Self::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], port)))
    }

    /// The address as a client dials it.
    pub fn url(&self) -> String {
        match self {
            Self::Tcp(addr) => format!("http://{addr}"),
            Self::Unix(path) => format!("unix:{}", path.display()),
        }
    }

    /// The address as a station's configuration spells it, after
    /// `address`.
    pub fn kdl(&self) -> String {
        match self {
            Self::Tcp(addr) => format!("url \"http://{addr}\""),
            Self::Unix(path) => format!("unix \"{}\"", path.display()),
        }
    }

    /// The address as a `--listen` argument names it.
    pub fn listen(&self) -> String {
        match self {
            Self::Tcp(addr) => addr.to_string(),
            Self::Unix(path) => path.display().to_string(),
        }
    }
}

/// How long a process has to say what it bound.
const TO_BIND: Duration = Duration::from_secs(20);

/// An ether: a modem with no radio in it, on the channels given.
pub struct Ether {
    /// The process.
    pub child: ChildGuard,
    /// Where a packetd reaches it.
    pub at: Address,
}

impl Ether {
    /// Start an ether listening on a port of its own, logging under
    /// `dir` as `ether.log`; ready when it has published what it bound.
    pub fn start(bins: &Bins, dir: &Path, channels: &[&str]) -> Self {
        Self::start_with(bins, dir, "ether.log", channels, &[])
    }

    /// [`start`](Self::start), logging to `log` under `dir`, with
    /// `extra` arguments: loss, delay, jitter, as the ether takes
    /// them.
    pub fn start_with(
        bins: &Bins,
        dir: &Path,
        log: &str,
        channels: &[&str],
        extra: &[&str],
    ) -> Self {
        Self::start_at(bins, dir, log, "127.0.0.1:0", channels, extra)
    }

    /// [`start_with`](Self::start_with), listening where `listen`
    /// says: an address a station was already configured for, or a
    /// socket path.
    pub fn start_at(
        bins: &Bins,
        dir: &Path,
        log: &str,
        listen: &str,
        channels: &[&str],
        extra: &[&str],
    ) -> Self {
        let mut args = vec!["--listen", listen];
        for channel in channels {
            args.extend(["--channel", channel]);
        }
        args.extend(extra);
        let mut child =
            spawn_publishing(&bins.ether(), &args, &dir.join(log), &[("RUST_LOG", &level())]);
        let at = if listen.starts_with('/') {
            let path = PathBuf::from(listen);
            crate::wait::wait_for_socket("ether", &path, TO_BIND);
            Address::Unix(path)
        } else {
            Address::Tcp(child.bound("modem", TO_BIND))
        };
        Self { child, at }
    }
}

/// The INP3 timers a station runs on, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inp3 {
    /// `rtt-interval`.
    pub rtt_interval: u64,
    /// `rtt-timeout`.
    pub rtt_timeout: u64,
    /// `rtt-retries`.
    pub rtt_retries: u64,
    /// `negative-delay`.
    pub negative_delay: u64,
    /// `positive-delay`.
    pub positive_delay: u64,
}

impl Inp3 {
    /// Timers a test can wait for.
    pub const FAST: Self = Self {
        rtt_interval: 2,
        rtt_timeout: 2,
        rtt_retries: 1,
        negative_delay: 2,
        positive_delay: 30,
    };
}

/// A station's `netrom` block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Netrom {
    broadcast_interval: u64,
    obsolescence_init: u64,
    inp3: Option<Inp3>,
}

impl Netrom {
    /// NODES every `seconds`, so a test need not wait an hour.
    ///
    /// The interval is also what `obsolescence-init` counts, so a
    /// station that broadcasts every second forgets an unrefreshed
    /// route in six.
    pub const fn every(seconds: u64) -> Self {
        Self { broadcast_interval: seconds, obsolescence_init: 6, inp3: None }
    }

    /// An unrefreshed route forgotten after `broadcasts` intervals.
    #[must_use]
    pub const fn forgetting_after(self, broadcasts: u64) -> Self {
        Self { obsolescence_init: broadcasts, ..self }
    }

    /// INP3 to the configured neighbors, on `timers`.
    #[must_use]
    pub const fn inp3(self, timers: Inp3) -> Self {
        Self { inp3: Some(timers), ..self }
    }

    /// The block as a station's configuration spells it.
    pub fn kdl(&self) -> String {
        let Self { broadcast_interval, obsolescence_init, inp3 } = self;
        let inp3 = inp3.map_or_else(String::new, |timers| {
            let Inp3 { rtt_interval, rtt_timeout, rtt_retries, negative_delay, positive_delay } =
                timers;
            format!(
                "    inp3 {{\n        max-hops 4\n        max-rtt 90\n        rtt-interval {rtt_interval}\n        rtt-timeout {rtt_timeout}\n        rtt-retries {rtt_retries}\n        negative-delay {negative_delay}\n        positive-delay {positive_delay}\n    }}\n"
            )
        });
        format!(
            "netrom {{\n    quality 200\n    broadcast-interval {broadcast_interval}\n    ttl 7\n    min-quality 10\n    max-destinations 200\n    obsolescence-init {obsolescence_init}\n    window-size 4\n{inp3}}}\n"
        )
    }
}

/// A packetd station's configuration: its callsign, where it serves
/// sessions, its modem, its ports and whatever blocks it runs
/// besides AX.25.
pub struct Station {
    callsign: String,
    /// The socket sessions are served at; none for a TCP port the
    /// kernel picks.
    sessions: Option<PathBuf>,
    modem: String,
    ports: Vec<String>,
    blocks: Vec<String>,
    identities: Vec<(String, Vec<String>)>,
    netrom_routes: Vec<String>,
    netrom_alias: Option<String>,
    rose: Option<(String, String)>,
}

impl Station {
    /// A station named `callsign` on the modem at `modem`, serving
    /// sessions on a TCP port the kernel picks.
    pub fn new(callsign: &str, modem: &Address) -> Self {
        Self {
            callsign: callsign.to_owned(),
            sessions: None,
            modem: format!("address {}", modem.kdl()),
            ports: Vec::new(),
            blocks: Vec::new(),
            identities: Vec::new(),
            netrom_routes: Vec::new(),
            netrom_alias: None,
            rose: None,
        }
    }

    /// Serve sessions at a unix socket instead.
    #[must_use]
    pub fn sessions_at(mut self, socket: &Path) -> Self {
        self.sessions = Some(socket.to_path_buf());
        self
    }

    /// A port on the modem's `channel`, at AFSK1200 over HDLC.
    #[must_use]
    pub fn port(self, name: &str, channel: &str) -> Self {
        self.port_with(name, channel, "")
    }

    /// [`port`](Self::port), with `extra` lines in its block: timers,
    /// a protocol's own settings.
    #[must_use]
    pub fn port_with(mut self, name: &str, channel: &str, extra: &str) -> Self {
        self.identities.push((name.to_owned(), Vec::new()));
        let extra: String = extra.lines().map(|line| format!("    {line}\n")).collect();
        self.ports.push(format!(
            "port \"{name}\" {{\n    modem \"tw\"\n    channel \"{channel}\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n{extra}}}\n"
        ));
        self
    }

    /// A block of the station's own, `netrom { ... }` and the like.
    #[must_use]
    pub fn block(mut self, kdl: &str) -> Self {
        self.blocks.push(kdl.to_owned());
        self
    }

    /// Digipeat for `alias` on the port named `port`, which must
    /// already be added; for a port not yet added this does nothing.
    #[must_use]
    pub fn digipeat(mut self, port: &str, alias: &str) -> Self {
        if let Some((_, lines)) = self.identities.iter_mut().find(|(name, _)| name == port) {
            lines.push(format!("digipeat \"{alias}\""));
        }
        self
    }

    /// A NET/ROM `route` line, written into the `netrom` block of
    /// [`to_packetctl`](Self::to_packetctl) when the station has a
    /// `netrom` block.
    #[must_use]
    pub fn netrom_route(mut self, route: &str) -> Self {
        self.netrom_routes.push(route.trim().to_owned());
        self
    }

    /// The alias written in the `netrom` block of [`to_packetctl`](Self::to_packetctl).
    #[must_use]
    pub fn netrom_alias(mut self, alias: &str) -> Self {
        self.netrom_alias = Some(alias.to_owned());
        self
    }

    /// A ROSE identity at `address`, with `routes` as its `route`
    /// lines, one per line.
    #[must_use]
    pub fn rose(mut self, address: &str, routes: &str) -> Self {
        self.rose = Some((address.to_owned(), routes.to_owned()));
        self
    }

    /// The `packetctl` configuration that applies the station's
    /// identity: its ARNGLL callsign, each port's callsign and
    /// digipeat aliases, its NET/ROM callsign and routes when it has a
    /// `netrom` block, and its ROSE callsign, address and routes when
    /// it has a ROSE identity.
    pub fn to_packetctl(&self) -> String {
        let call = &self.callsign;
        let mut out = format!("arngll {{\n    address \"{call}\"\n}}\n");
        for (name, lines) in &self.identities {
            let lines: String = lines.iter().map(|line| format!("    {line}\n")).collect();
            out.push_str(&format!("\nport \"{name}\" {{\n    address \"{call}\"\n{lines}}}\n"));
        }
        if self.blocks.iter().any(|block| block.trim_start().starts_with("netrom")) {
            let routes: String =
                self.netrom_routes.iter().map(|route| format!("    {route}\n")).collect();
            let alias = self
                .netrom_alias
                .as_ref()
                .map_or(String::new(), |alias| format!("    alias \"{alias}\"\n"));
            out.push_str(&format!("\nnetrom {{\n    id \"{call}\"\n{alias}{routes}}}\n"));
        }
        if let Some((address, routes)) = &self.rose {
            let routes: String = routes
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| format!("    {}\n", line.trim()))
                .collect();
            out.push_str(&format!(
                "\nrose {{\n    ax25 \"{call}\"\n    address \"{address}\"\n{routes}}}\n"
            ));
        }
        out
    }

    /// The station's callsign.
    pub fn callsign(&self) -> &str {
        &self.callsign
    }

    /// The configuration file the station is built with.
    pub fn to_kdl(&self) -> String {
        let sessions = match &self.sessions {
            Some(socket) => format!("address unix \"{}\"", socket.display()),
            None => "address tcp \"127.0.0.1\" 0".to_owned(),
        };
        format!(
            "sessions {{\n    {sessions}\n}}\n\nmodem \"tw\" {{\n    {modem}\n}}\n\n{ports}{blocks}",
            modem = self.modem,
            ports = self.ports.join("\n"),
            blocks = self.blocks.join("\n"),
        )
    }
}

/// A running packetd and where it serves sessions.
pub struct Packetd {
    /// The process.
    pub child: ChildGuard,
    /// Where it serves sessions.
    pub sessions: Address,
}

impl Packetd {
    /// Start `station`, its config and log under `dir` as `name.kdl`
    /// and `name.log`; ready when its session interface answers.
    pub fn start(bins: &Bins, dir: &Path, name: &str, station: &Station) -> Self {
        let packetd = Self::launch(bins, dir, name, &station.to_kdl(), station.sessions.as_deref());
        packetd.apply(bins, dir, name, &station.to_packetctl());
        packetd
    }

    /// Write `packetctl` under `dir` as `name.packetctl.kdl` and run
    /// `packetctl apply` with it against this packetd; panics if
    /// `packetctl` fails.
    pub fn apply(&self, bins: &Bins, dir: &Path, name: &str, packetctl: &str) {
        let config = write_file(dir, &format!("{name}.packetctl.kdl"), packetctl);
        let output = Command::new(bins.packetctl())
            .arg("--config")
            .arg(&config)
            .arg("--packetd")
            .arg(self.sessions.url())
            .arg("apply")
            .output()
            .expect("run packetctl");
        assert!(
            output.status.success(),
            "packetctl apply for {name} failed:\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn launch(bins: &Bins, dir: &Path, name: &str, kdl: &str, socket: Option<&Path>) -> Self {
        let config = write_file(dir, &format!("{name}.kdl"), kdl);
        let mut child = spawn_publishing(
            &bins.packetd(),
            &[config.to_str().expect("a path in UTF-8")],
            &dir.join(format!("{name}.log")),
            &[("RUST_LOG", &level())],
        );
        let sessions = match socket {
            Some(path) => {
                crate::wait::wait_for_socket(&format!("packetd {name}"), path, TO_BIND);
                Address::Unix(path.to_path_buf())
            }
            None => Address::Tcp(child.bound("sessions", TO_BIND)),
        };
        Self { child, sessions }
    }
}

#[cfg(test)]
mod tests;
