// SPDX-License-Identifier: ISC

//! KDL configuration support for the ubbnode packet node.
//!
//! [`parse_kdl_station_config_for`] is the primary entry point, parsing a KDL
//! string into a [`station::Config`].

mod kdl_parse;
pub mod reference;
#[cfg(test)]
mod render;
pub mod schema;
pub mod summary;

use crate::types::station;
use kdl::KdlDocument;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("I/O error reading config: {0}")]
    Io(#[from] std::io::Error),
    #[error("line {line}: {message}")]
    Parse { line: usize, message: String },
    #[error("missing required parameter: {0}")]
    Missing(String),
    #[error("invalid value for {key}: '{value}' ({reason})")]
    InvalidValue { key: String, value: String, reason: String },
    #[error("configuration does not match the schema:\n  {}", .0.join("\n  "))]
    Schema(Vec<String>),
    #[error("configuration has sections another binary reads:\n  {}", .0.join("\n  "))]
    Misplaced(Vec<String>),
}

impl From<crate::kdl::Invalid> for ConfigError {
    fn from(invalid: crate::kdl::Invalid) -> Self {
        Self::InvalidValue { key: invalid.key, value: invalid.value, reason: invalid.reason }
    }
}

/// What a binary was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run,
    Check,
    AddSysop(station::Callsign),
}

pub struct Invocation {
    pub command: Command,
    pub config_path: String,
    pub reader: schema::Owner,
}

impl Invocation {
    pub fn parse(
        args: impl IntoIterator<Item = String>,
        default_path: &str,
        reader: schema::Owner,
    ) -> Result<Self, lexopt::Error> {
        use lexopt::prelude::*;
        let mut parser = lexopt::Parser::from_args(args);
        let mut command = Command::Run;
        let mut config_path = None;
        while let Some(arg) = parser.next()? {
            match arg {
                Long("check") => command = Command::Check,
                Long("add-sysop") => {
                    let call = parser.value()?.string()?;
                    let operator = station::Callsign::of(&call).map_err(|e| {
                        lexopt::Error::Custom(format!("{call} is no callsign: {e}").into())
                    })?;
                    command = Command::AddSysop(operator);
                }
                Value(path) if config_path.is_none() => config_path = Some(path.string()?),
                other => return Err(other.unexpected()),
            }
        }
        Ok(Self {
            command,
            config_path: config_path.unwrap_or_else(|| default_path.to_string()),
            reader,
        })
    }

    pub fn load(&self) -> anyhow::Result<Box<station::Config>> {
        let content = std::fs::read_to_string(&self.config_path).map_err(|e| {
            anyhow::anyhow!("Failed to read config file '{}': {e}", self.config_path)
        })?;
        Ok(parse_kdl_station_config_for(&content, self.reader)
            .map_err(|e| anyhow::anyhow!("Failed to parse config: {e}"))?
            .finalize(std::path::Path::new(&self.config_path)))
    }
}

#[cfg(test)]
pub(crate) fn parse_kdl_station_config(input: &str) -> Result<ParsedConfig, ConfigError> {
    parse_kdl_station_config_for(input, schema::Owner::Either)
}

/// The same, refusing the sections `reader` does not read: every
/// section a binary does not consume is a configuration error, not a
/// warning, since ignoring it would leave the operator believing a
/// service is running.
pub fn parse_kdl_station_config_for(
    input: &str,
    reader: schema::Owner,
) -> Result<ParsedConfig, ConfigError> {
    let doc = document(input)?;
    // The schema is the boundary: a file that does not match it is
    // rejected before anything is built from it.
    schema::validate(input, &doc)?;
    let elsewhere = schema::misplaced(input, &doc, reader);
    if !elsewhere.is_empty() {
        return Err(ConfigError::Misplaced(elsewhere));
    }
    kdl_parse::parse_station_config(&doc).map(ParsedConfig)
}

fn document(input: &str) -> Result<KdlDocument, ConfigError> {
    input.parse().map_err(|e: kdl::KdlError| {
        let first = e.diagnostics.first();
        let line = first
            .map_or(0, |d| input[..d.span.offset().min(input.len())].matches('\n').count() + 1);
        let message = match first {
            Some(d) => d.to_string(),
            None => e.to_string(),
        };
        ConfigError::Parse { line, message: format!("KDL parse error: {message}") }
    })
}

pub fn parse_kdl_ttylinkd_config(
    input: &str,
) -> Result<crate::types::config::ttylinkd::Config, ConfigError> {
    let doc = document(input)?;
    schema::validate_against(input, &doc, &schema::TTYLINKD)?;
    kdl_parse::parse_ttylinkd_config(&doc)
}

/// A parsed but not yet finalized station configuration.
///
/// Produced by [`parse_kdl_station_config_for`].  Call [`finalize`](Self::finalize)
/// with the config file path to inject `config_file_path` and derive
/// `data_dir`, then get back a `Box<station::Config>`.
pub struct ParsedConfig(station::Config);

impl ParsedConfig {
    /// Finalize the config: inject the config file path, derive `data_dir`
    /// from it, and return an immutable boxed config.
    pub(crate) fn finalize(mut self, config_path: &std::path::Path) -> Box<station::Config> {
        let abs = config_path.canonicalize().unwrap_or_else(|_| config_path.to_path_buf());
        self.0.storage.config_file_path = Some(abs.clone());
        let dir = abs.parent().map_or_else(|| ".".into(), std::path::Path::to_path_buf);
        self.0.storage.data_dir = dir;
        Box::new(self.0)
    }

    /// Access the inner config without finalization (for tests and tools
    /// that don't need path injection).
    #[cfg(test)]
    pub(crate) fn into_config(self) -> station::Config {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{Invocation, parse_kdl_ttylinkd_config};
    use crate::types::config::{services, tnc, ttylinkd};
    use crate::types::station;

    const TTYLINKD: &str = "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\ntalk {\n    address ax25 \"KZ2X-4\"\n    operator {\n        address tcp \"127.0.0.1\" 9030\n        callsign \"KZ2X\"\n        callsign \"n7lem\"\n        identity \"/var/lib/ubbnode/identity.db\"\n    }\n}\n";

    #[test]
    fn a_ttylinkd_names_the_daemon_where_it_answers_and_where_an_operator_sits() {
        let config = parse_kdl_ttylinkd_config(TTYLINKD).unwrap();
        assert_eq!(config.daemon, tnc::Address::Unix("/run/packetd/sessions.sock".into()));
        assert_eq!(
            config.talk,
            ttylinkd::Talk {
                addresses: vec![services::Address::Ax25 {
                    id: station::Id::parse("KZ2X-4").unwrap(),
                    ports: services::Ports::Every,
                }],
                operator: ttylinkd::Operator {
                    address: "127.0.0.1:9030".parse().unwrap(),
                    callsigns: vec![
                        station::Callsign::new("KZ2X").unwrap(),
                        station::Callsign::new("N7LEM").unwrap(),
                    ],
                    identity: "/var/lib/ubbnode/identity.db".into(),
                },
                at_once: std::num::NonZeroUsize::MIN,
                busy: "The operator is busy.  Please leave mail.".into(),
                away: "Nobody is at the keyboard.  Please leave mail.".into(),
                offer: "*** call from".into(),
            }
        );
    }

    #[test]
    fn a_ttylinkd_advertises_an_alias_and_says_its_texts() {
        let text = TTYLINKD.replace(
            "    address ax25 \"KZ2X-4\"\n",
            "    address ax25 \"KZ2X-4\"\n    address netrom \"KZTALK\" quality=180\n    at_once 3\n    busy \"Try later.\"\n    away \"Out.\"\n",
        );
        let talk = parse_kdl_ttylinkd_config(&text).unwrap().talk;
        assert_eq!(
            talk.addresses[1],
            services::Address::Netrom {
                alias: crate::types::netrom::Alias::parse("KZTALK").unwrap(),
                quality: crate::types::netrom::routing::Quality::new(180).unwrap(),
            }
        );
        assert_eq!(talk.at_once.get(), 3);
        assert_eq!((talk.busy.as_str(), talk.away.as_str()), ("Try later.", "Out."));
    }

    #[test]
    fn a_ttylinkd_is_refused_what_it_cannot_answer_with() {
        let refused = |text: &str| parse_kdl_ttylinkd_config(text).unwrap_err().to_string();
        assert_eq!(
            refused(&TTYLINKD.replace("    address ax25 \"KZ2X-4\"\n", "")),
            "missing required parameter: talk.address"
        );
        assert_eq!(
            refused(
                &TTYLINKD
                    .replace("address ax25 \"KZ2X-4\"", "address netrom \"KZTALK\" quality=200")
            ),
            "invalid value for talk.address: 'netrom' (an alias advertises a station, so name an ax25 address too)"
        );
        assert_eq!(
            refused(
                &TTYLINKD.replace("        callsign \"KZ2X\"\n        callsign \"n7lem\"\n", "")
            ),
            "missing required parameter: talk.operator.callsign"
        );
        assert_eq!(
            refused(
                &TTYLINKD.replace("        callsign \"n7lem\"\n", "        callsign \"KZ2X-2\"\n")
            ),
            "invalid value for talk.operator.callsign: 'KZ2X-2' (invalid character in callsign: -)"
        );
        assert_eq!(
            refused(&TTYLINKD.replace("        identity \"/var/lib/ubbnode/identity.db\"\n", "")),
            "missing required parameter: talk.operator.identity"
        );
        assert_eq!(
            refused(&TTYLINKD.replace("talk {\n", "talk {\n    at_once 0\n")),
            "invalid value for talk.at_once: '0' (how many conversations at once, so at least one)"
        );
        assert_eq!(
            refused(&TTYLINKD.replace("talk {\n", "talk {\n    at-once 2\n")),
            "configuration does not match the schema:\n  line 5: unknown key \"at-once\" in talk (did you mean \"at_once\"?)"
        );
        assert_eq!(
            refused(&TTYLINKD.replace("address ax25 \"KZ2X-4\"", "address tcp \"0.0.0.0\" 9031")),
            "configuration does not match the schema:\n  line 5: unknown address kind \"tcp\" in talk; a talk address is ax25 or netrom"
        );
        assert_eq!(
            refused(
                &TTYLINKD
                    .replace("    operator {\n        address tcp \"127.0.0.1\" 9030\n        callsign \"KZ2X\"\n        callsign \"n7lem\"\n        identity \"/var/lib/ubbnode/identity.db\"\n    }\n", "")
            ),
            "missing required parameter: talk.operator"
        );
    }

    #[test]
    fn a_kdl_syntax_error_names_its_line() {
        let Err(err) =
            parse_kdl_station_config("station {\n    id \"N7LEM\"\n}\nservices {\n    bbs {\n")
        else {
            panic!("an unclosed block was accepted");
        };
        assert_eq!(err.to_string(), "line 5: KDL parse error: No closing '}' for child block");
    }

    #[test]
    fn an_invocation_is_a_command_and_a_path_in_either_order() {
        let parse = |a: &[&str]| {
            Invocation::parse(
                a.iter().map(ToString::to_string),
                "sessiond.kdl",
                schema::Owner::Either,
            )
            .map(|i| (i.command, i.config_path))
            .map_err(|e| e.to_string())
        };
        assert_eq!(parse(&[]), Ok((Command::Run, "sessiond.kdl".to_owned())));
        assert_eq!(parse(&["site.kdl"]), Ok((Command::Run, "site.kdl".to_owned())));
        assert_eq!(parse(&["--check", "site.kdl"]), Ok((Command::Check, "site.kdl".to_owned())));
        assert_eq!(parse(&["site.kdl", "--check"]), Ok((Command::Check, "site.kdl".to_owned())));
        assert_eq!(
            parse(&["--add-sysop", "n7lem"]),
            Ok((
                Command::AddSysop(station::Callsign::of("N7LEM").unwrap()),
                "sessiond.kdl".to_owned()
            ))
        );
        assert_eq!(
            parse(&["--add-sysop"]),
            Err("missing argument for option '--add-sysop'".into())
        );
        assert_eq!(
            parse(&["--add-sysop", "1234567890"]),
            Err("1234567890 is no callsign: callsign base too long (max 6 characters): 1234567890"
                .into())
        );
        assert_eq!(parse(&["--verbose"]), Err("invalid option '--verbose'".into()));
        assert_eq!(parse(&["a.kdl", "b.kdl"]), Err("unexpected argument \"b.kdl\"".into()));
    }
    use super::*;

    /// Parse a hierarchical KDL config string into station::Config.
    #[test]
    fn parse_hierarchical_kdl_station_config() {
        let kdl = r#"
station {
    id "N7LEM"
    ctext "Welcome to N7LEM!\r\n"
    storage "./data/db"
}

telemetry {
    otlp_endpoint "http://localhost:4317"
    service_name "n7lem-node"
}
services {
    telnet {
        address tcp "*" 9000
    }
    http {
        address tcp "*" 9080
    }
    chat {
        welcome "Welcome to chat!"
    }
    bbs {
        personal_lifetime_days 60
        autofwd {
            enabled #true
            reselect_interval 7200
        }
    }
}
"#;

        let sc = parse_kdl_station_config(kdl).unwrap().into_config();

        // Identity
        assert_eq!(sc.station.id.to_string(), "N7LEM");

        // Services — per-service Option<Config>
        let svc = sc.services.as_ref().unwrap();
        assert_eq!(svc.telnet.as_ref().unwrap().tcp[0].addr.port(), 9000);
        assert_eq!(svc.http.as_ref().unwrap().tcp[0].addr.port(), 9080);
        assert_eq!(svc.bbs.as_ref().unwrap().lifetimes.personal, 60);

        // Beacons
        assert_eq!(sc.station.ctext.as_deref(), Some("Welcome to N7LEM!\r\n"));

        // Chat (now in services)
        let chat = svc.chat.as_ref().unwrap();
        assert_eq!(chat.welcome, "Welcome to chat!");

        // Telemetry
        assert_eq!(sc.telemetry.otlp_endpoint.as_deref(), Some("http://localhost:4317"));
        assert_eq!(sc.telemetry.service_name.as_deref(), Some("n7lem-node"));

        // Security

        // Storage
        assert_eq!(sc.storage.sqlite_data_dir, std::path::Path::new("./data/db"));

        // Mail with nested autofwd
        let mail = sc.mail().expect("mail section should be Some");
        assert_eq!(mail.lifetimes.personal, 60);
        assert!(mail.autofwd.enabled);
        assert_eq!(mail.autofwd.reselect_interval, std::time::Duration::from_secs(7200));
    }

    /// The explicit `tcp "<addr>" <port>` binding form yields the
    /// exact socket address, not just a port on a default address.
    #[test]
    fn parse_explicit_tcp_bindings() {
        let kdl = r#"
station {
    id "N0CALL-1"
    storage ":memory:"
}
services {
    telnet {
        address tcp "127.0.0.1" 18010
    }
    http {
        address tcp "127.0.0.1" 18080
    }
}
"#;
        let sc = parse_kdl_station_config(kdl).unwrap().into_config();
        let svc = sc.services.as_ref().expect("services should parse");
        assert_eq!(svc.telnet.as_ref().unwrap().tcp[0].addr, "127.0.0.1:18010".parse().unwrap());
        assert_eq!(svc.http.as_ref().unwrap().tcp[0].addr, "127.0.0.1:18080".parse().unwrap());
    }
}
