// SPDX-License-Identifier: ISC

//! The configuration file: the address of packetd, and the TNCs to
//! emulate.
//!
//! ```kdl
//! daemon {
//!     address unix "/run/packetd/sessions.sock"
//! }
//! tnc_emu_port {
//!     id "N7LEM-7"
//!     pty_path "/run/kissemud/tnc0"
//!     port "vhf"
//!     streams 4
//! }
//! ```

use std::fmt;
use std::path::PathBuf;

use urf::kdl::{
    Error, invalid, kdl_bool, kdl_bounded, kdl_children, kdl_str, nodes_named, required,
};
use urf::types::station;

mod schema;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    /// The address of packetd's session interface, displayed as
    /// `unix:/path` or `http://host:port`.
    pub(crate) daemon: urf::dial::Address,
    pub(crate) ports: Vec<Port>,
}

/// One emulated TNC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Port {
    pub(crate) enabled: bool,
    pub(crate) pty_path: PathBuf,
    pub(crate) streams: Streams,
    /// The TNC's initial station ID, which the `MYCALL` command changes.
    pub(crate) id: station::Id,
    pub(crate) port: String,
    pub(crate) mode: Mode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Mode {
    #[default]
    Tnc2,
    Wa8ded,
}

/// How many channels a TNC offers: one to twenty-six, lettered A-Z.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Streams(u8);

impl Streams {
    pub(crate) const MAX: u8 = 26;

    pub(crate) fn new(count: u8) -> Option<Self> {
        (1..=Self::MAX).contains(&count).then_some(Self(count))
    }

    pub(crate) fn get(self) -> u8 {
        self.0
    }
}

impl Default for Streams {
    fn default() -> Self {
        Self(1)
    }
}

impl fmt::Display for Streams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Config {
    pub(crate) fn parse(input: &str) -> Result<Self, Error> {
        let doc = schema::audited(input)?;
        let daemon = required(kdl_children(&doc, "daemon"), "daemon")?;
        let daemon =
            required(urf::kdl::service_address_in(daemon, "daemon.address")?, "daemon.address")?;
        let ports = nodes_named(&doc, "tnc_emu_port")
            .map(|n| Port::parse(n.children().unwrap_or(&kdl::KdlDocument::new())))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.under("tnc_emu_port"))?;
        Ok(Self { daemon, ports })
    }
}

impl Port {
    fn parse(block: &kdl::KdlDocument) -> Result<Self, Error> {
        let enabled = kdl_bool(block, "enabled")?.unwrap_or(true);
        let pty_path = required(kdl_str(block, "pty_path")?, "pty_path")?;
        if pty_path.is_empty() {
            return Err(invalid("pty_path", "", "expected a path").into());
        }
        let streams = kdl_bounded(block, "streams", "a count from 1 to 26", |n| {
            u8::try_from(n).ok().and_then(Streams::new)
        })?
        .unwrap_or_default();
        let id = required(kdl_str(block, "id")?, "id")?;
        let id =
            station::Id::try_from(id.as_str()).map_err(|e| invalid("id", &id, e.to_string()))?;
        let port = required(kdl_str(block, "port")?, "port")?;
        if port.is_empty() {
            return Err(invalid("port", "", "expected a port's name").into());
        }
        let mode = match kdl_str(block, "mode")?.as_deref() {
            None | Some("tnc2") => Mode::Tnc2,
            Some("wa8ded") => Mode::Wa8ded,
            Some(other) => return Err(invalid("mode", other, "expected tnc2 or wa8ded").into()),
        };
        Ok(Self { enabled, pty_path: PathBuf::from(pty_path), streams, id, port, mode })
    }
}

impl Config {
    pub(crate) fn summary(&self) -> Vec<String> {
        std::iter::once(format!("daemon: {}", self.daemon))
            .chain(self.ports.iter().map(Port::summary))
            .collect()
    }
}

impl Port {
    fn summary(&self) -> String {
        let at = self.pty_path.display();
        if !self.enabled {
            return format!("tnc {at}: disabled");
        }
        let mode = match self.mode {
            Mode::Tnc2 => "tnc2",
            Mode::Wa8ded => "wa8ded",
        };
        format!("tnc {at}: {} on {}, {mode}, streams {}", self.id, self.port, self.streams)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAEMON: &str = "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\n";

    fn parse(ports: &str) -> Result<Config, Error> {
        Config::parse(&format!("{DAEMON}{ports}"))
    }

    fn error(ports: &str) -> String {
        parse(ports).unwrap_err().to_string()
    }

    #[test]
    fn a_config_names_packetd_and_the_tncs_it_presents() {
        let config = parse(
            "tnc_emu_port {\n    id \"N7LEM-7\"\n    pty_path \"/dev/tnc0\"\n    port \"vhf\"\n    streams 4\n}\ntnc_emu_port {\n    id \"N7LEM-8\"\n    pty_path \"/dev/tnc1\"\n    port \"hf\"\n    enabled #false\n}\n",
        )
        .unwrap();
        assert_eq!(
            config,
            Config {
                daemon: urf::dial::Address::Unix("/run/packetd/sessions.sock".into()),
                ports: vec![
                    Port {
                        enabled: true,
                        pty_path: "/dev/tnc0".into(),
                        streams: Streams::new(4).unwrap(),
                        id: station::Id::try_from("N7LEM-7").unwrap(),
                        port: "vhf".into(),
                        mode: Mode::Tnc2,
                    },
                    Port {
                        enabled: false,
                        pty_path: "/dev/tnc1".into(),
                        streams: Streams::default(),
                        id: station::Id::try_from("N7LEM-8").unwrap(),
                        port: "hf".into(),
                        mode: Mode::Tnc2,
                    },
                ],
            }
        );
    }

    #[test]
    fn packetd_is_reached_by_a_socket_or_a_url() {
        let url =
            Config::parse("daemon {\n    address url \"http://packet.example.net:60052\"\n}\n")
                .unwrap();
        assert_eq!(url.daemon.to_string(), "http://packet.example.net:60052");
        assert_eq!(url.ports, []);
        assert_eq!(
            Config::parse("daemon {\n    address tcp \"127.0.0.1\" 60052\n}\n")
                .unwrap_err()
                .to_string(),
            "configuration does not match the schema:\n  line 2: unknown address kind \"tcp\" in daemon; a daemon address is unix or url"
        );
        assert_eq!(Config::parse("tnc_emu_port {}\n").unwrap_err().to_string(), "missing daemon");
    }

    #[test]
    fn a_tnc_offers_one_to_twenty_six_streams() {
        assert_eq!(Streams::new(0), None);
        assert_eq!(Streams::new(1).map(Streams::get), Some(1));
        assert_eq!(Streams::new(26).map(Streams::get), Some(26));
        assert_eq!(Streams::new(27), None);
        assert_eq!(Streams::default().get(), 1);
        let port = |streams: &str| {
            error(&format!(
                "tnc_emu_port {{ id \"N7LEM-7\"; pty_path \"/dev/tnc0\"; port \"vhf\"; streams {streams} }}"
            ))
        };
        assert_eq!(port("0"), "tnc_emu_port streams = \"0\": expected a count from 1 to 26");
        assert_eq!(port("27"), "tnc_emu_port streams = \"27\": expected a count from 1 to 26");
        assert_eq!(port("300"), "tnc_emu_port streams = \"300\": expected a count from 1 to 26");
    }

    #[test]
    fn a_tnc_names_the_port_it_is_on() {
        let config =
            parse("tnc_emu_port { id \"N7LEM-7\"; pty_path \"/dev/tnc0\"; port \"vhf\" }").unwrap();
        assert_eq!(config.ports[0].port, "vhf");
        assert_eq!(
            error("tnc_emu_port { id \"N7LEM-7\"; pty_path \"/dev/tnc0\" }"),
            "missing tnc_emu_port port"
        );
        assert_eq!(
            error("tnc_emu_port { id \"N7LEM-7\"; pty_path \"/dev/tnc0\"; port \"\" }"),
            "tnc_emu_port port = \"\": expected a port's name"
        );
    }

    #[test]
    fn a_tnc_is_in_tnc2_command_mode_or_wa8ded_hostmode() {
        let port = |mode: &str| {
            parse(&format!(
                "tnc_emu_port {{ id \"N7LEM-7\"; pty_path \"/dev/tnc0\"; port \"vhf\"; mode \"{mode}\" }}"
            ))
            .map(|config| config.ports[0].mode)
            .map_err(|e| e.to_string())
        };
        assert_eq!(port("tnc2"), Ok(Mode::Tnc2));
        assert_eq!(port("wa8ded"), Ok(Mode::Wa8ded));
        assert_eq!(
            port("kiss"),
            Err("tnc_emu_port mode = \"kiss\": expected tnc2 or wa8ded".into())
        );
    }

    #[test]
    fn a_tnc_names_its_pty_and_its_id() {
        assert_eq!(error("tnc_emu_port { id \"N7LEM-7\" }"), "missing tnc_emu_port pty_path");
        assert_eq!(error("tnc_emu_port { pty_path \"/dev/tnc0\" }"), "missing tnc_emu_port id");
        assert_eq!(
            error("tnc_emu_port { pty_path \"/dev/tnc0\"; id 5 }"),
            "tnc_emu_port id = \"5\": expected a string"
        );
        assert_eq!(
            error(
                "tnc_emu_port { pty_path \"/dev/tnc0\"; id \"N7LEM\"; port \"vhf\"; enabled \"yes\" }"
            ),
            "tnc_emu_port enabled = \"yes\": expected #true or #false"
        );
        assert_eq!(
            error("tnc_emu_port { id \"N7LEM-7\"; pty_path \"\" }"),
            "tnc_emu_port pty_path = \"\": expected a path"
        );
    }
}
