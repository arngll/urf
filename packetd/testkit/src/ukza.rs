// SPDX-License-Identifier: MIT

//! The ukza processes a station test stands up: an ether, one or
//! more ukza, and `call`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::process::{ChildGuard, spawn, write_file};

/// Where the built ukza binaries are.
pub struct Bins {
    dir: PathBuf,
}

impl Bins {
    /// The directory `UKZA_BIN` names, which must hold `ukza`, `ether`
    /// and `call`.
    ///
    /// The tests that need them are `#[ignore]`d, so reaching here
    /// means somebody asked for them to run: an unset or unbuilt
    /// `UKZA_BIN` is a failure to report rather than a reason to do
    /// nothing quietly.
    pub fn from_env() -> Self {
        let dir =
            PathBuf::from(std::env::var_os("UKZA_BIN").unwrap_or_else(|| {
                panic!("UKZA_BIN is not set; run these through tools/interop.sh")
            }));
        Self::at(dir)
    }

    /// The binaries in `dir`, which must hold all three.
    pub fn at(dir: PathBuf) -> Self {
        for binary in ["ukza", "ether", "call"] {
            assert!(
                dir.join(binary).is_file(),
                "{} holds no built {binary}; run tools/interop.sh",
                dir.display()
            );
        }
        Self { dir }
    }

    /// The `ukza` binary.
    pub fn ukza(&self) -> PathBuf {
        self.dir.join("ukza")
    }

    /// The `ether` binary.
    pub fn ether(&self) -> PathBuf {
        self.dir.join("ether")
    }

    /// The `call` binary.
    pub fn call(&self) -> PathBuf {
        self.dir.join("call")
    }

    /// Another binary built beside them, `axudp` say.
    pub fn bin(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Run `call` with these arguments: whether it succeeded, and its
    /// stdout and stderr.
    pub fn place_call(&self, args: &[&str]) -> (bool, String, String) {
        let output = Command::new(self.call())
            .args(args)
            .output()
            .expect("run call");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }
}

/// Where a gRPC service is: a ukza's session interface, or the modem
/// a ukza is told to reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// At a TCP address.
    Tcp(std::net::SocketAddr),
    /// At a unix socket.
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
    /// Where a ukza reaches it.
    pub at: Address,
}

impl Ether {
    /// Start an ether listening on a port of its own, logging under
    /// `dir` as `ether.log`; ready when it has said what it bound.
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
        let child = spawn(&bins.ether(), &args, &dir.join(log));
        let at = if listen.starts_with('/') {
            let path = PathBuf::from(listen);
            crate::wait::wait_for_socket("ether", &path, TO_BIND);
            Address::Unix(path)
        } else {
            Address::Tcp(child.bound("ether", TO_BIND))
        };
        Self { child, at }
    }
}

/// A ukza station's configuration: its callsign, where it serves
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
        let extra: String = extra.lines().map(|line| format!("    {line}\n")).collect();
        self.ports.push(format!(
            "port \"{name}\" {{\n    number {}\n    modem \"tw\"\n    channel \"{channel}\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n{extra}}}\n",
            self.ports.len() + 1
        ));
        self
    }

    /// A block of the station's own, `netrom { ... }` and the like.
    #[must_use]
    pub fn block(mut self, kdl: &str) -> Self {
        self.blocks.push(kdl.to_owned());
        self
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
            "node {{\n    callsign \"{call}\"\n    hamaddr \"{call}\"\n}}\n\nsessions {{\n    {sessions}\n}}\n\nmodem \"tw\" {{\n    {modem}\n}}\n\n{ports}{blocks}",
            call = self.callsign,
            modem = self.modem,
            ports = self.ports.join("\n"),
            blocks = self.blocks.join("\n"),
        )
    }
}

/// A running ukza and where it serves sessions.
pub struct Ukza {
    /// The process.
    pub child: ChildGuard,
    /// Where it serves sessions.
    pub sessions: Address,
}

impl Ukza {
    /// Start `station`, its config and log under `dir` as `name.kdl`
    /// and `name.log`; ready when its session interface answers.
    pub fn start(bins: &Bins, dir: &Path, name: &str, station: &Station) -> Self {
        Self::launch(
            bins,
            dir,
            name,
            &station.to_kdl(),
            station.sessions.as_deref(),
        )
    }

    /// Start a ukza from `kdl` written as `name.kdl` under `dir`,
    /// logging beside it; ready when the session interface the file
    /// names answers.
    pub fn start_kdl(bins: &Bins, dir: &Path, name: &str, kdl: &str) -> Self {
        // The socket the sessions block names, if it names one: the
        // modem may be at a socket too, so only that block is read.
        let socket = kdl
            .split("sessions {")
            .nth(1)
            .and_then(|block| block.split('}').next())
            .and_then(|block| block.split("address unix \"").nth(1))
            .and_then(|rest| rest.split('"').next())
            .map(PathBuf::from);
        Self::launch(bins, dir, name, kdl, socket.as_deref())
    }

    fn launch(bins: &Bins, dir: &Path, name: &str, kdl: &str, socket: Option<&Path>) -> Self {
        let config = write_file(dir, &format!("{name}.kdl"), kdl);
        let child = spawn(
            &bins.ukza(),
            &[config.to_str().expect("a path in UTF-8")],
            &dir.join(format!("{name}.log")),
        );
        let sessions = match socket {
            Some(path) => {
                crate::wait::wait_for_socket(&format!("ukza {name}"), path, TO_BIND);
                Address::Unix(path.to_path_buf())
            }
            None => Address::Tcp(child.bound("sessions", TO_BIND)),
        };
        Self { child, sessions }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_station_with_two_ports_is_numbered_in_order() {
        let modem = Address::Tcp("127.0.0.1:1234".parse().unwrap());
        let kdl = Station::new("N7LEM", &modem)
            .port("vhf", "2m")
            .port_with("uhf", "70cm", "t1 1000\nt2 300")
            .block("netrom {\n    quality 200\n}\n")
            .to_kdl();
        assert_eq!(
            kdl,
            "node {\n    callsign \"N7LEM\"\n    hamaddr \"N7LEM\"\n}\n\nsessions {\n    address tcp \"127.0.0.1\" 0\n}\n\nmodem \"tw\" {\n    address url \"http://127.0.0.1:1234\"\n}\n\nport \"vhf\" {\n    number 1\n    modem \"tw\"\n    channel \"2m\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n}\n\nport \"uhf\" {\n    number 2\n    modem \"tw\"\n    channel \"70cm\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n    t1 1000\n    t2 300\n}\nnetrom {\n    quality 200\n}\n"
        );
    }

    #[test]
    fn a_station_serving_sessions_at_a_socket_says_so_in_its_sessions_block() {
        let modem = Address::Unix(PathBuf::from("/tmp/ether.sock"));
        let station = Station::new("N7LEM", &modem).sessions_at(Path::new("/tmp/a.sock"));
        assert_eq!(station.sessions.as_deref(), Some(Path::new("/tmp/a.sock")));
        assert_eq!(
            station.to_kdl(),
            "node {\n    callsign \"N7LEM\"\n    hamaddr \"N7LEM\"\n}\n\nsessions {\n    address unix \"/tmp/a.sock\"\n}\n\nmodem \"tw\" {\n    address unix \"/tmp/ether.sock\"\n}\n\n"
        );
    }

    #[test]
    fn an_address_is_spelled_for_a_config_a_client_and_a_listener() {
        let unix = Address::Unix(PathBuf::from("/tmp/s.sock"));
        assert_eq!(unix.kdl(), "unix \"/tmp/s.sock\"");
        assert_eq!(unix.url(), "unix:/tmp/s.sock");
        assert_eq!(unix.listen(), "/tmp/s.sock");
        let tcp = Address::Tcp("127.0.0.1:9100".parse().unwrap());
        assert_eq!(tcp.kdl(), "url \"http://127.0.0.1:9100\"");
        assert_eq!(tcp.url(), "http://127.0.0.1:9100");
        assert_eq!(tcp.listen(), "127.0.0.1:9100");
    }
}
