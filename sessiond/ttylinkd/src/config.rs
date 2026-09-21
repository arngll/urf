// SPDX-License-Identifier: MIT

//! What a ttylinkd is told.
//!
//! Design: [keyboard-to-keyboard](/docs/design/keyboard-to-keyboard.md)

use std::net::SocketAddr;

use anyhow::{Context, bail};

/// Where the session daemon is: a socket on this host, or an endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Daemon {
    Unix(std::path::PathBuf),
    Url(String),
}

/// An address the talk service answers at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// An AX.25 station, reached by callsign.
    Ax25(String),
    /// A NET/ROM alias, advertised at a quality.
    Netrom { alias: String, quality: u8 },
}

/// The whole of a ttylinkd's configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub daemon: Daemon,
    /// Where callers reach the talk service.
    pub addresses: Vec<Address>,
    /// Where an operator attaches their terminal.
    pub operator: SocketAddr,
    /// How many conversations this station holds at once.
    pub at_once: usize,
    /// What a caller is told when every operator is in a conversation.
    pub busy: String,
    /// What a caller is told when no operator is attached at all.
    pub away: String,
    /// What an operator is asked when a call arrives.
    pub offer: String,
}

/// How many conversations a station holds when it says nothing.
const AT_ONCE: usize = 1;

impl Config {
    /// Read a configuration from KDL.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let doc: kdl::KdlDocument = text.parse().context("the configuration is not KDL")?;

        let daemon = doc
            .get("daemon")
            .and_then(|n| n.children())
            .and_then(|c| c.get("address"))
            .context("a ttylinkd needs a daemon block naming the session interface")?;
        let daemon = match (
            daemon.get(0).and_then(|v| v.as_string()),
            daemon.get(1).and_then(|v| v.as_string()),
        ) {
            (Some("unix"), Some(path)) => Daemon::Unix(path.into()),
            (Some("url"), Some(url)) => Daemon::Url(url.to_owned()),
            _ => bail!("daemon address is unix \"/path\" or url \"http://host:port\""),
        };

        let talk =
            doc.get("talk").and_then(|n| n.children()).context("a ttylinkd needs a talk block")?;

        let mut addresses = Vec::new();
        for node in talk.nodes().iter().filter(|n| n.name().value() == "address") {
            let kind = node.get(0).and_then(|v| v.as_string());
            let named = node.get(1).and_then(|v| v.as_string());
            match (kind, named) {
                (Some("ax25"), Some(call)) => addresses.push(Address::Ax25(call.to_owned())),
                (Some("netrom"), Some(alias)) => {
                    let quality = node.get("quality").and_then(|v| v.as_integer()).unwrap_or(200);
                    let quality = u8::try_from(quality)
                        .with_context(|| format!("quality {quality} is not 0-255"))?;
                    addresses.push(Address::Netrom { alias: alias.to_owned(), quality });
                }
                _ => bail!("a talk address is ax25 \"CALL\" or netrom \"ALIAS\" quality=N"),
            }
        }
        if addresses.is_empty() {
            bail!("a talk block needs an address for callers to reach");
        }

        let operator = talk
            .get("operator")
            .and_then(|n| n.children())
            .and_then(|c| c.get("address"))
            .context("a talk block needs an operator block saying where an operator attaches")?;
        let operator = match (
            operator.get(0).and_then(|v| v.as_string()),
            operator.get(1).and_then(|v| v.as_string()),
            operator.get(2).and_then(|v| v.as_integer()),
        ) {
            (Some("tcp"), Some(host), Some(port)) => format!("{host}:{port}")
                .parse::<SocketAddr>()
                .with_context(|| format!("{host}:{port} is not an address"))?,
            _ => bail!("an operator address is tcp \"host\" port"),
        };

        let at_once = match talk.get("at-once").and_then(|n| n.get(0)).and_then(|v| v.as_integer())
        {
            Some(n) if n > 0 => usize::try_from(n).unwrap_or(AT_ONCE),
            Some(_) => bail!("at-once is how many conversations at once, so it is at least one"),
            None => AT_ONCE,
        };

        let said = |key: &str, fallback: &str| -> String {
            talk.get(key)
                .and_then(|n| n.get(0))
                .and_then(|v| v.as_string())
                .unwrap_or(fallback)
                .to_owned()
        };

        Ok(Self {
            daemon,
            addresses,
            operator,
            at_once,
            busy: said("busy", "The operator is busy.  Please leave mail."),
            away: said("away", "Nobody is at the keyboard.  Please leave mail."),
            offer: said("offer", "*** call from"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
daemon {
    address unix "/run/ukza/sessions.sock"
}
talk {
    address ax25 "KZ2X-4"
    operator {
        address tcp "127.0.0.1" 9030
    }
}
"#;

    #[test]
    fn a_configuration_names_where_it_answers_and_where_an_operator_sits() {
        let config = Config::parse(MINIMAL).expect("the minimal configuration parses");
        assert_eq!(config.daemon, Daemon::Unix("/run/ukza/sessions.sock".into()));
        assert_eq!(config.addresses, vec![Address::Ax25("KZ2X-4".to_owned())]);
        assert_eq!(config.operator, "127.0.0.1:9030".parse().unwrap());
        assert_eq!(config.at_once, 1, "a station that says nothing holds one");
    }

    #[test]
    fn a_netrom_alias_answers_too_and_says_its_quality() {
        let text = MINIMAL.replace(
            "    address ax25 \"KZ2X-4\"",
            "    address ax25 \"KZ2X-4\"\n    address netrom \"KZTALK\" quality=180",
        );
        let config = Config::parse(&text).unwrap();
        assert_eq!(
            config.addresses,
            vec![
                Address::Ax25("KZ2X-4".to_owned()),
                Address::Netrom { alias: "KZTALK".to_owned(), quality: 180 }
            ]
        );
    }

    #[test]
    fn the_texts_a_caller_sees_are_its_own() {
        let text = MINIMAL.replace(
            "    operator {",
            "    at-once 3\n    busy \"Try later.\"\n    away \"Out.\"\n    operator {",
        );
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.at_once, 3);
        assert_eq!(config.busy, "Try later.");
        assert_eq!(config.away, "Out.");
    }

    #[test]
    fn a_talk_block_that_answers_nowhere_is_refused() {
        let text = MINIMAL.replace("    address ax25 \"KZ2X-4\"\n", "");
        let err = Config::parse(&text).expect_err("nowhere to answer");
        assert_eq!(err.to_string(), "a talk block needs an address for callers to reach");
    }

    #[test]
    fn holding_no_conversations_at_once_is_refused() {
        let text = MINIMAL.replace("talk {", "talk {\n    at-once 0");
        let err = Config::parse(&text).expect_err("zero is not a number of conversations");
        assert_eq!(
            err.to_string(),
            "at-once is how many conversations at once, so it is at least one"
        );
    }
}
