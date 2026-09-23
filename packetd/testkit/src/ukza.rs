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

/// An ether: a modem with no radio in it, on the channels given.
pub struct Ether {
    /// The process.
    pub child: ChildGuard,
    /// The modem address a ukza names to reach it.
    pub url: String,
}

impl Ether {
    /// Start an ether listening on a port of its own, logging under
    /// `dir`; ready when it has said what it bound.
    pub fn start(bins: &Bins, dir: &Path, channels: &[&str]) -> Self {
        let mut args = vec!["--listen".to_owned(), "127.0.0.1:0".to_owned()];
        for channel in channels {
            args.push("--channel".into());
            args.push((*channel).into());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let child = spawn(&bins.ether(), &args, &dir.join("ether.log"));
        let at = child.bound("ether", Duration::from_secs(10));
        Self {
            child,
            url: format!("http://{at}"),
        }
    }
}

/// Where a ukza serves its session interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sessions {
    /// At a TCP address.
    Tcp(std::net::SocketAddr),
    /// At a unix socket.
    Unix(PathBuf),
}

impl Sessions {
    /// The address as a session client dials it.
    pub fn url(&self) -> String {
        match self {
            Self::Tcp(addr) => format!("http://{addr}"),
            Self::Unix(path) => format!("unix:{}", path.display()),
        }
    }

    /// The address as a station's configuration spells it.
    pub fn kdl(&self) -> String {
        match self {
            Self::Tcp(addr) => format!("url \"http://{addr}\""),
            Self::Unix(path) => format!("unix \"{}\"", path.display()),
        }
    }
}

/// A ukza station's configuration: its callsign, where it serves
/// sessions, its modem, its ports and whatever blocks it runs
/// besides AX.25.
pub struct Station {
    callsign: String,
    sessions: String,
    modem: String,
    ports: Vec<String>,
    blocks: Vec<String>,
}

impl Station {
    /// A station named `callsign` on the modem at `modem`, serving
    /// sessions on a TCP port the kernel picks.
    pub fn new(callsign: &str, modem: &str) -> Self {
        Self {
            callsign: callsign.to_owned(),
            sessions: "address tcp \"127.0.0.1\" 0".to_owned(),
            modem: modem.to_owned(),
            ports: Vec::new(),
            blocks: Vec::new(),
        }
    }

    /// Serve sessions at a unix socket instead.
    #[must_use]
    pub fn sessions_at(mut self, socket: &Path) -> Self {
        self.sessions = format!("address unix \"{}\"", socket.display());
        self
    }

    /// A port on the modem's `channel`, at AFSK1200 over HDLC.
    #[must_use]
    pub fn port(mut self, name: &str, channel: &str) -> Self {
        self.ports.push(format!(
            "port \"{name}\" {{\n    number {}\n    modem \"tw\"\n    channel \"{channel}\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n}}\n",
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
        format!(
            "node {{\n    callsign \"{call}\"\n    hamaddr \"{call}\"\n}}\n\nsessions {{\n    {sessions}\n}}\n\nmodem \"tw\" {{\n    address url \"{modem}\"\n}}\n\n{ports}{blocks}",
            call = self.callsign,
            sessions = self.sessions,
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
    pub sessions: Sessions,
}

impl Ukza {
    /// Start `station`, its config and log under `dir` named by its
    /// callsign; ready when its session interface answers.
    pub fn start(bins: &Bins, dir: &Path, station: &Station) -> Self {
        Self::start_kdl(
            bins,
            dir,
            &station.callsign().to_lowercase(),
            &station.to_kdl(),
        )
    }

    /// Start a ukza from `kdl` written as `name.kdl` under `dir`,
    /// logging beside it; ready when the session interface the file
    /// names answers.
    pub fn start_kdl(bins: &Bins, dir: &Path, name: &str, kdl: &str) -> Self {
        let config = write_file(dir, &format!("{name}.kdl"), kdl);
        let child = spawn(
            &bins.ukza(),
            &[config.to_str().expect("a path in UTF-8")],
            &dir.join(format!("{name}.log")),
        );
        let socket = kdl
            .split("address unix \"")
            .nth(1)
            .and_then(|rest| rest.split('"').next());
        let sessions = match socket {
            Some(path) => {
                let path = PathBuf::from(path);
                crate::wait::wait_for_socket(
                    &format!("ukza {name}"),
                    &path,
                    Duration::from_secs(10),
                );
                Sessions::Unix(path)
            }
            None => Sessions::Tcp(child.bound("sessions", Duration::from_secs(10))),
        };
        Self { child, sessions }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_station_with_two_ports_is_numbered_in_order() {
        let kdl = Station::new("N7LEM", "http://127.0.0.1:1234")
            .port("vhf", "2m")
            .port("uhf", "70cm")
            .block("netrom {\n    quality 200\n}\n")
            .to_kdl();
        assert_eq!(
            kdl,
            "node {\n    callsign \"N7LEM\"\n    hamaddr \"N7LEM\"\n}\n\nsessions {\n    address tcp \"127.0.0.1\" 0\n}\n\nmodem \"tw\" {\n    address url \"http://127.0.0.1:1234\"\n}\n\nport \"vhf\" {\n    number 1\n    modem \"tw\"\n    channel \"2m\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n}\n\nport \"uhf\" {\n    number 2\n    modem \"tw\"\n    channel \"70cm\"\n    modulation \"AFSK1200\"\n    framing \"HDLC\"\n}\nnetrom {\n    quality 200\n}\n"
        );
    }

    #[test]
    fn a_socket_is_spelled_for_a_config_and_for_a_client() {
        let sessions = Sessions::Unix(PathBuf::from("/tmp/s.sock"));
        assert_eq!(sessions.kdl(), "unix \"/tmp/s.sock\"");
        assert_eq!(sessions.url(), "unix:/tmp/s.sock");
        let tcp = Sessions::Tcp("127.0.0.1:9100".parse().unwrap());
        assert_eq!(tcp.kdl(), "url \"http://127.0.0.1:9100\"");
        assert_eq!(tcp.url(), "http://127.0.0.1:9100");
    }
}
