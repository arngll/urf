// SPDX-License-Identifier: ISC

//! The packetd processes that a station test starts: an ether, one or
//! more packetd, and `call`.

use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use tonic_health::pb::HealthCheckRequest;
use tonic_health::pb::health_check_response::ServingStatus;
use tonic_health::pb::health_client::HealthClient;
use urf::dial::SocketPath;
use urf::packet::Control;
use urf::packet::link::{Framing, Mode, Modulation};
use urf::station::wire::Step;

use crate::logs::socket_beside;
use crate::process::{ChildGuard, env_path, level, spawn_publishing, spawn_with, write_file};

/// The directory that holds the built packetd binaries.
pub struct Bins {
    dir: PathBuf,
}

impl Bins {
    /// The binaries in the directory that `PACKETD_BIN` names, which must
    /// hold `packetd`, `ether`, `call` and `packetctl`.
    pub fn from_env() -> Self {
        Self::at(env_path("PACKETD_BIN"))
    }

    /// The binaries in `dir`, which must hold all four.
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

    /// Another binary built beside them, such as `ipmodemd`.
    pub fn bin(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Run `call` with these arguments, and return whether it succeeded,
    /// its stdout and its stderr.
    pub fn place_call(&self, args: &[&str], lines: &[&str]) -> (bool, String, String) {
        let mut input = tempfile::tempfile().expect("a file for the lines");
        for line in lines {
            writeln!(input, "{line}").expect("write a line");
        }
        input.rewind().expect("the start of the lines");
        said(Command::new(self.call()).args(args).stdin(input))
    }

    pub fn send_datagram(&self, client_socket: &str, args: &[&str]) -> (bool, String, String) {
        let to_packetd = ["--server", client_socket, "send"];
        said(Command::new(self.packetctl()).args(to_packetd).args(args))
    }
}

fn said(command: &mut Command) -> (bool, String, String) {
    let output = command.output().expect("run the program");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// The address of a gRPC service: a packetd's session interface, or the
/// modem that a packetd connects to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// A TCP address.
    Tcp(std::net::SocketAddr),
    /// A unix socket.
    Unix(PathBuf),
}

impl Address {
    /// The address as a client dials it.
    pub fn url(&self) -> String {
        match self {
            Self::Tcp(addr) => format!("http://{addr}"),
            Self::Unix(path) => format!("unix:{}", path.display()),
        }
    }

    /// The address as it is written after `address` in a station's
    /// configuration.
    pub fn kdl(&self) -> String {
        match self {
            Self::Tcp(addr) => format!("url \"http://{addr}\""),
            Self::Unix(path) => format!("unix \"{}\"", path.display()),
        }
    }

    /// The address as it is written in a `--listen` argument.
    pub fn listen(&self) -> String {
        match self {
            Self::Tcp(addr) => addr.to_string(),
            Self::Unix(path) => path.display().to_string(),
        }
    }
}

/// How long a process has to publish the addresses it bound.
const TO_BIND: Duration = Duration::from_secs(20);
const RETRIES_RESTART_ON_PROGRESS: &str = "node {\n    n2_restarts_on_progress #true\n}\n\n";

/// An ether: a modem with no radio in it, serving the channels given.
pub struct Ether {
    /// The process.
    pub child: ChildGuard,
    /// The address where a packetd reaches it.
    pub at: Address,
}

impl Ether {
    /// Start an ether on a Unix socket beside its log, logging to
    /// `ether.log` under `dir`, and wait until it is listening.
    pub fn start(bins: &Bins, dir: &Path, channels: &[&str]) -> Self {
        Self::start_with(bins, dir, "ether.log", channels, &[])
    }

    /// Like [`start`](Self::start), but logs to `log` under `dir` and
    /// passes `extra` arguments to the ether, such as loss, delay or
    /// jitter.
    pub fn start_with(
        bins: &Bins,
        dir: &Path,
        log: &str,
        channels: &[&str],
        extra: &[&str],
    ) -> Self {
        let socket = Address::Unix(socket_beside(&dir.join(log)));
        Self::start_at(bins, dir, log, &socket.listen(), channels, extra)
    }

    /// Like [`start_with`](Self::start_with), but listens at `listen`,
    /// which is an address that a station was already configured for, or
    /// a socket path.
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

/// A station's INP3 settings.  The times are in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inp3 {
    /// `rtt_interval`.
    pub rtt_interval: u64,
    /// `rtt_timeout`.
    pub rtt_timeout: u64,
    /// `rtt_retries`.
    pub rtt_retries: u64,
    /// `negative_delay`.
    pub negative_delay: u64,
    /// `positive_delay`.
    pub positive_delay: u64,
}

impl Inp3 {
    /// Timers short enough for a test to wait for.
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
    /// Broadcast NODES every `seconds`, so that a test need not wait an
    /// hour.
    ///
    /// `obsolescence_init` is counted in these intervals, so a station
    /// that broadcasts every second forgets a route six seconds after it
    /// was last refreshed.
    pub const fn every(seconds: u64) -> Self {
        Self { broadcast_interval: seconds, obsolescence_init: 6, inp3: None }
    }

    /// Forget a route after `broadcasts` intervals without a refresh.
    #[must_use]
    pub const fn forgetting_after(self, broadcasts: u64) -> Self {
        Self { obsolescence_init: broadcasts, ..self }
    }

    /// Run INP3 with the configured neighbors, using `timers`.
    #[must_use]
    pub const fn inp3(self, timers: Inp3) -> Self {
        Self { inp3: Some(timers), ..self }
    }

    /// The block as it is written in a station's configuration.
    pub fn kdl(&self) -> String {
        let Self { broadcast_interval, obsolescence_init, inp3 } = self;
        let inp3 = inp3.map_or_else(String::new, |timers| {
            let Inp3 { rtt_interval, rtt_timeout, rtt_retries, negative_delay, positive_delay } =
                timers;
            format!(
                "    inp3 {{\n        max_hops 4\n        max_rtt 90\n        rtt_interval {rtt_interval}\n        rtt_timeout {rtt_timeout}\n        rtt_retries {rtt_retries}\n        negative_delay {negative_delay}\n        positive_delay {positive_delay}\n    }}\n"
            )
        });
        format!(
            "netrom {{\n    quality 200\n    broadcast_interval {broadcast_interval}\n    ttl 7\n    min_quality 10\n    max_destinations 200\n    obsolescence_init {obsolescence_init}\n    window_size 4\n{inp3}}}\n"
        )
    }
}

/// A packetd station's configuration: its callsign, the address where it
/// serves its clients, its modem, its ports, and the blocks for any
/// protocols it runs besides AX.25.
pub struct Station {
    callsign: String,
    control: Option<PathBuf>,
    /// The socket where clients are served, or `None` for one beside
    /// the packetd's log.
    client: Option<PathBuf>,
    descriptors: Option<PathBuf>,
    modem: String,
    ports: Vec<String>,
    blocks: Vec<String>,
    identities: Vec<(String, Vec<String>)>,
    netrom_routes: Vec<String>,
    netrom_alias: Option<String>,
    reserved: Vec<String>,
    rose: Option<(String, String)>,
    rose_node: Option<String>,
    flexnet_highest_ssid: Option<u8>,
    flexnet_neighbors: Vec<String>,
    node: &'static str,
}

impl Station {
    /// A station named `callsign` on the modem at `modem`, serving
    /// clients on a Unix socket beside the packetd's log.
    pub fn new(callsign: &str, modem: &Address) -> Self {
        Self {
            callsign: callsign.to_owned(),
            control: None,
            client: None,
            descriptors: None,
            modem: format!("address {}", modem.kdl()),
            ports: Vec::new(),
            blocks: Vec::new(),
            identities: Vec::new(),
            netrom_routes: Vec::new(),
            netrom_alias: None,
            reserved: Vec::new(),
            rose: None,
            rose_node: None,
            flexnet_highest_ssid: None,
            flexnet_neighbors: Vec::new(),
            node: RETRIES_RESTART_ON_PROGRESS,
        }
    }

    #[must_use]
    pub fn counting_retries_as_the_sdl_does(mut self) -> Self {
        self.node = "";
        self
    }

    #[must_use]
    pub fn control_at(mut self, socket: &Path) -> Self {
        self.control = Some(socket.to_path_buf());
        self
    }

    /// Serve clients at `socket` instead of beside the log.
    #[must_use]
    pub fn client_at(mut self, socket: &Path) -> Self {
        self.client = Some(socket.to_path_buf());
        self
    }

    #[must_use]
    pub fn descriptors_at(mut self, socket: &Path) -> Self {
        self.descriptors = Some(socket.to_path_buf());
        self
    }

    /// A port on the modem's `channel`, at AFSK1200 over HDLC.
    #[must_use]
    pub fn port(self, name: &str, channel: &str) -> Self {
        self.port_with(name, channel, "")
    }

    /// Like [`port`](Self::port), but adds the `extra` lines to the
    /// port's block, for timers or a protocol's own settings.
    #[must_use]
    pub fn port_with(self, name: &str, channel: &str, extra: &str) -> Self {
        let mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
        self.port_in(name, channel, mode, extra)
    }

    #[must_use]
    pub fn port_in(mut self, name: &str, channel: &str, mode: Mode, extra: &str) -> Self {
        let Mode { modulation, framing } = mode;
        self.identities.push((name.to_owned(), Vec::new()));
        let extra: String = extra.lines().map(|line| format!("    {line}\n")).collect();
        self.ports.push(format!(
            "port \"{name}\" {{\n    modem \"tw\"\n    channel \"{channel}\"\n    modulation \"{modulation}\"\n    framing \"{framing}\"\n{extra}}}\n"
        ));
        self
    }

    /// Add a block to the station's configuration, such as
    /// `netrom { ... }`.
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

    #[must_use]
    pub fn neighbor(mut self, port: &str, call: &str, max_calls: u16, options: &[&str]) -> Self {
        if let Some((_, lines)) = self.identities.iter_mut().find(|(name, _)| name == port) {
            lines.push(format!("neighbor \"{call}\" max_calls={max_calls} {{"));
            lines.push("    options {".to_owned());
            lines.extend(options.iter().map(|option| format!("        {option}")));
            lines.push("    }".to_owned());
            lines.push("}".to_owned());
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

    #[must_use]
    pub fn reserve_netrom(mut self, address: &str) -> Self {
        self.reserved.push(address.to_owned());
        self
    }

    /// A ROSE identity at `address`, with `routes` as its `route` and
    /// `prefix` lines, one per line.
    #[must_use]
    pub fn rose(mut self, address: &str, routes: &str) -> Self {
        self.rose = Some((address.to_owned(), routes.to_owned()));
        self
    }

    #[must_use]
    pub fn rose_node(mut self, ax25: &str) -> Self {
        self.rose_node = Some(ax25.to_owned());
        self
    }

    #[must_use]
    pub fn flexnet_node(mut self, highest_ssid: u8) -> Self {
        self.flexnet_highest_ssid = Some(highest_ssid);
        self
    }

    #[must_use]
    pub fn flexnet_neighbor(mut self, neighbor: &str) -> Self {
        self.flexnet_neighbors.push(neighbor.trim().to_owned());
        self
    }

    /// The `packetctl` configuration that applies the station's
    /// identity: its ARNGLL callsign, each port's callsign and
    /// digipeat aliases, its NET/ROM callsign and routes when it has a
    /// `netrom` block, its ROSE callsign, address and routes when
    /// it has a ROSE identity, and its FlexNet node when it has one.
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
            out.push_str(&self.reserve());
        }
        if let Some((address, routes)) = &self.rose {
            let routes: String = routes
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| format!("    {}\n", line.trim()))
                .collect();
            let ax25 = self.rose_node.as_ref().unwrap_or(call);
            out.push_str(&format!(
                "\nrose {{\n    ax25 \"{ax25}\"\n    address \"{address}\"\n{routes}}}\n"
            ));
        }
        if let Some(highest) = self.flexnet_highest_ssid {
            let neighbors: String =
                self.flexnet_neighbors.iter().map(|neighbor| format!("    {neighbor}\n")).collect();
            out.push_str(&format!(
                "\nflexnet {{\n    id \"{call}\"\n    highest_ssid {highest}\n{neighbors}}}\n"
            ));
        }
        out
    }

    fn reserve(&self) -> String {
        if self.reserved.is_empty() {
            return String::new();
        }
        let listed = self.reserved.iter();
        let lines: String =
            listed.map(|address| format!("    address netrom \"{address}\"\n")).collect();
        format!("\nreserve {{\n{lines}}}\n")
    }

    pub fn write(&self, dir: &Path, name: &str) -> Written {
        let beside = |log: String| socket_beside(&dir.join(log));
        let client = self.client.clone().unwrap_or_else(|| beside(format!("{name}.log")));
        let control = self.control.clone().unwrap_or_else(|| beside(format!("{name}-control.log")));
        let descriptors =
            self.descriptors.clone().unwrap_or_else(|| beside(format!("{name}-descriptors.log")));
        let kdl = self.to_kdl(&control, &client, &descriptors);
        let config = write_file(dir, &format!("{name}.kdl"), &kdl);
        Written { config, control, client: Address::Unix(client), descriptors }
    }

    /// The station's callsign.
    pub fn callsign(&self) -> &str {
        &self.callsign
    }

    /// The contents of the station's configuration file, which serves
    /// clients at `client`.
    fn to_kdl(&self, control: &Path, client: &Path, descriptors: &Path) -> String {
        format!(
            "{node}control {{\n    address unix \"{control}\"\n}}\n\nclients {{\n    address unix \"{client}\"\n    descriptors unix \"{descriptors}\"\n}}\n\nmodem \"tw\" {{\n    {modem}\n}}\n\n{ports}{blocks}",
            node = self.node,
            control = control.display(),
            client = client.display(),
            descriptors = descriptors.display(),
            modem = self.modem,
            ports = self.ports.join("\n"),
            blocks = self.blocks.join("\n"),
        )
    }
}

pub struct Written {
    pub config: PathBuf,
    pub control: PathBuf,
    pub client: Address,
    pub descriptors: PathBuf,
}

impl Written {
    pub fn tnc(&self) -> String {
        tnc(&self.control, &self.client, &self.descriptors)
    }
}

/// A running packetd and the address where it serves clients.
pub struct Packetd {
    /// The process.
    pub child: ChildGuard,
    pub control: PathBuf,
    /// The address where it serves clients.
    pub client: Address,
    pub descriptors: PathBuf,
}

impl Packetd {
    /// Start `station`, with its configuration in `name.kdl` and its log
    /// in `name.log` under `dir`, wait until its control socket
    /// answers, apply its identity with `packetctl`, and bring it up.
    pub fn start(bins: &Bins, dir: &Path, name: &str, station: &Station) -> Self {
        let packetd = Self::serving(bins, dir, name, station);
        packetd.start_ports();
        packetd.hearing();
        packetd
    }

    pub fn serving(bins: &Bins, dir: &Path, name: &str, station: &Station) -> Self {
        let packetd = Self::configured(bins, dir, name, station);
        packetd.controlled("ServeClients", async |control| control.serve_clients().await);
        packetd
    }

    pub fn configured(bins: &Bins, dir: &Path, name: &str, station: &Station) -> Self {
        let packetd = Self::launch(bins, dir, name, station);
        packetd.apply(bins, dir, name, &station.to_packetctl());
        packetd
    }

    pub fn start_ports(&self) {
        self.controlled("StartPorts", async |control| control.start_ports().await);
    }

    pub fn hearing(&self) {
        let client = self.client.url();
        let heard = blocking(async || {
            crate::wait::tried_async(TO_BIND, async || serving(&client).await).await
        });
        if let Err(why) = heard {
            panic!("packetd at {client} does not hear its modem: {why}\n{}", self.child.tail());
        }
    }

    pub fn tnc(&self) -> String {
        tnc(&self.control, &self.client, &self.descriptors)
    }

    fn controlled(
        &self,
        what: &str,
        ask: impl AsyncFnOnce(Control) -> Result<Step, urf::packet::Error> + Send,
    ) {
        let at = SocketPath::new(&self.control).expect("a socket's path");
        let asked = blocking(async || ask(Control::over(urf::dial::dial_lazy(&at.into()))).await);
        asked.unwrap_or_else(|why| panic!("{what} at {}: {why}", self.control.display()));
    }

    /// Write `packetctl` under `dir` as `name.packetctl.kdl` and run
    /// `packetctl apply` with it against this packetd; panics if
    /// `packetctl` fails.
    pub fn apply(&self, bins: &Bins, dir: &Path, name: &str, packetctl: &str) {
        let config = write_file(dir, &format!("{name}.packetctl.kdl"), packetctl);
        let output = Command::new(bins.packetctl())
            .arg("--config")
            .arg(&config)
            .arg("--control")
            .arg(&self.control)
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

    pub fn launch(bins: &Bins, dir: &Path, name: &str, station: &Station) -> Self {
        let log = dir.join(format!("{name}.log"));
        let Written { config, control, client, descriptors } = station.write(dir, name);
        let child = spawn_with(
            &bins.packetd(),
            &[config.to_str().expect("a path in UTF-8")],
            &log,
            &[("RUST_LOG", &level())],
        );
        crate::wait::wait_for_socket(&format!("packetd {name}"), &control, TO_BIND);
        Self { child, control, client, descriptors }
    }
}

fn blocking<T: Send>(asking: impl AsyncFnOnce() -> T + Send) -> T {
    std::thread::scope(|threads| {
        let asked = threads.spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            runtime.expect("a runtime").block_on(asking())
        });
        asked.join().expect("the request ends")
    })
}

async fn serving(client: &str) -> Result<(), String> {
    let address: urf::dial::Address = client.parse().map_err(|e| format!("{e}"))?;
    let mut health = HealthClient::new(urf::dial::dial_lazy(&address));
    let asked = health.check(HealthCheckRequest { service: String::new() }).await;
    let status = asked.map_err(|e| e.to_string())?.into_inner().status;
    match ServingStatus::try_from(status) {
        Ok(ServingStatus::Serving) => Ok(()),
        other => Err(format!("its health is {other:?}")),
    }
}

fn tnc(control: &Path, client: &Address, descriptors: &Path) -> String {
    format!(
        "tnc {{\n    control unix \"{}\"\n    address {}\n    descriptors unix \"{}\"\n}}\n",
        control.display(),
        client.kdl(),
        descriptors.display()
    )
}

#[cfg(test)]
mod tests;
