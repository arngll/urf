// SPDX-License-Identifier: MIT

//! What a convers host is told.
//!
//! Design: [convers](/docs/design/convers.md)

use std::collections::BTreeMap;

use anyhow::{Context, bail};

/// Where the session daemon is: a socket on this host, or an endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Daemon {
    Unix(std::path::PathBuf),
    Url(String),
}

/// An address the conference answers at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Ax25(String),
    Netrom { alias: String, quality: u8 },
}

/// Another convers host to link to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The node the circuit is opened to.
    pub dst: String,
    /// The operator it is opened for, as the circuit names one.
    pub user: String,
}

/// The whole of a convers host's configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub daemon: Daemon,
    /// Where callers and other hosts reach the conference.
    pub addresses: Vec<Address>,
    /// This host's name, as it goes on the wire.
    pub host: String,
    /// Channel numbers a name is accepted for.
    pub channels: BTreeMap<String, u32>,
    /// The other hosts this one links to.
    pub links: Vec<Link>,
}

impl Config {
    /// Read a configuration from KDL.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let doc: kdl::KdlDocument = text.parse().context("the configuration is not KDL")?;

        let daemon = doc
            .get("daemon")
            .and_then(|n| n.children())
            .and_then(|c| c.get("address"))
            .context("a convers host needs a daemon block naming the session interface")?;
        let daemon = match (
            daemon.get(0).and_then(|v| v.as_string()),
            daemon.get(1).and_then(|v| v.as_string()),
        ) {
            (Some("unix"), Some(path)) => Daemon::Unix(path.into()),
            (Some("url"), Some(url)) => Daemon::Url(url.to_owned()),
            _ => bail!("daemon address is unix \"/path\" or url \"http://host:port\""),
        };

        let convers = doc
            .get("convers")
            .and_then(|n| n.children())
            .context("a convers host needs a convers block")?;

        let host = convers
            .get("host")
            .and_then(|n| n.get(0))
            .and_then(|v| v.as_string())
            .context("a convers block names the host it is, as the wire spells it")?
            .to_owned();

        let mut addresses = Vec::new();
        for node in convers.nodes().iter().filter(|n| n.name().value() == "address") {
            match (node.get(0).and_then(|v| v.as_string()), node.get(1).and_then(|v| v.as_string()))
            {
                (Some("ax25"), Some(call)) => addresses.push(Address::Ax25(call.to_owned())),
                (Some("netrom"), Some(alias)) => {
                    let quality = node.get("quality").and_then(|v| v.as_integer()).unwrap_or(200);
                    let quality = u8::try_from(quality)
                        .with_context(|| format!("quality {quality} is not 0-255"))?;
                    addresses.push(Address::Netrom { alias: alias.to_owned(), quality });
                }
                _ => bail!("a convers address is ax25 \"CALL\" or netrom \"ALIAS\" quality=N"),
            }
        }
        if addresses.is_empty() {
            bail!("a convers block needs an address for callers to reach");
        }

        let mut channels = BTreeMap::new();
        if let Some(named) = convers.get("channels").and_then(|n| n.children()) {
            for node in named.nodes() {
                let number = node
                    .get(0)
                    .and_then(|v| v.as_integer())
                    .context("a channel name is given a number")?;
                let number =
                    u32::try_from(number).with_context(|| format!("{number} is not a channel"))?;
                channels.insert(node.name().value().to_ascii_lowercase(), number);
            }
        }

        let mut links = Vec::new();
        for node in convers.nodes().iter().filter(|n| n.name().value() == "link") {
            let dst = node
                .get(0)
                .and_then(|v| v.as_string())
                .context("a link names the host to reach")?
                .to_owned();
            let user = node
                .get("as")
                .and_then(|v| v.as_string())
                .context("a link says who it is opened as: as=\"CALL\"")?
                .to_owned();
            links.push(Link { dst, user });
        }

        Ok(Self { daemon, addresses, host, channels, links })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
daemon {
    address url "http://127.0.0.1:9016"
}
convers {
    host "kz2x"
    address ax25 "KZ2X-7"
}
"#;

    #[test]
    fn a_configuration_names_the_host_and_where_it_answers() {
        let config = Config::parse(MINIMAL).expect("the minimal configuration parses");
        assert_eq!(config.daemon, Daemon::Url("http://127.0.0.1:9016".to_owned()));
        assert_eq!(config.host, "kz2x");
        assert_eq!(config.addresses, vec![Address::Ax25("KZ2X-7".to_owned())]);
        assert!(config.channels.is_empty(), "channels are numbers until named");
    }

    #[test]
    fn a_channel_may_be_given_a_name() {
        let text = MINIMAL.replace(
            "    address ax25 \"KZ2X-7\"",
            "    address ax25 \"KZ2X-7\"\n    channels {\n        wx 3\n        swap 11\n    }",
        );
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.channels.get("wx"), Some(&3));
        assert_eq!(config.channels.get("swap"), Some(&11));
    }

    #[test]
    fn a_netrom_alias_answers_too() {
        let text = MINIMAL.replace(
            "    address ax25 \"KZ2X-7\"",
            "    address ax25 \"KZ2X-7\"\n    address netrom \"KZCONV\" quality=180",
        );
        let config = Config::parse(&text).unwrap();
        assert_eq!(
            config.addresses[1],
            Address::Netrom { alias: "KZCONV".to_owned(), quality: 180 }
        );
    }

    #[test]
    fn a_host_with_no_name_is_refused() {
        let text = MINIMAL.replace("    host \"kz2x\"\n", "");
        let err = Config::parse(&text).expect_err("the wire needs a name for us");
        assert!(err.to_string().contains("names the host"), "{err}");
    }

    #[test]
    fn a_conference_that_answers_nowhere_is_refused() {
        let text = MINIMAL.replace("    address ax25 \"KZ2X-7\"\n", "");
        let err = Config::parse(&text).expect_err("nowhere to answer");
        assert!(err.to_string().contains("address"), "{err}");
    }
}
