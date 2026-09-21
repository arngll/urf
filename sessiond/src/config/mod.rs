// SPDX-License-Identifier: MIT

//! KDL configuration support for the noded packet node.
//!
//! [`parse_kdl_station_config`] is the primary entry point, parsing a KDL
//! string directly into a [`station::Config`] without a JSON intermediary.
//!

mod kdl_parse;
pub mod reference;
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

pub struct Invocation {
    pub check: bool,
    pub config_path: String,
    pub reader: schema::Owner,
}

impl Invocation {
    pub fn parse(
        args: impl IntoIterator<Item = String>,
        default_path: &str,
        reader: schema::Owner,
    ) -> Self {
        let mut check = false;
        let mut config_path = None;
        for arg in args {
            if arg == "--check" {
                check = true;
            } else {
                config_path = Some(arg);
            }
        }
        Self { check, config_path: config_path.unwrap_or_else(|| default_path.to_string()), reader }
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

/// Parse a KDL config string into a [`ParsedConfig`].
///
/// Parses KDL directly without a `serde_json::Value` intermediary.
/// Call [`ParsedConfig::finalize`] to inject runtime-derived paths
/// and produce the immutable [`station::Config`].
pub fn parse_kdl_station_config(input: &str) -> Result<ParsedConfig, ConfigError> {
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
    let doc: KdlDocument = input.parse().map_err(|e: kdl::KdlError| {
        let first = e.diagnostics.first();
        let line = first
            .map_or(0, |d| input[..d.span.offset().min(input.len())].matches('\n').count() + 1);
        let message = match first {
            Some(d) => d.to_string(),
            None => e.to_string(),
        };
        ConfigError::Parse { line, message: format!("KDL parse error: {message}") }
    })?;
    // The schema is the boundary: a file that does not match it is
    // rejected before anything is built from it.
    schema::validate(input, &doc)?;
    let elsewhere = schema::misplaced(input, &doc, reader);
    if !elsewhere.is_empty() {
        return Err(ConfigError::Misplaced(elsewhere));
    }
    kdl_parse::parse_station_config(&doc).map(ParsedConfig)
}

/// A parsed but not yet finalized station configuration.
///
/// Produced by [`parse_kdl_station_config`].  Call [`finalize`](Self::finalize)
/// with the config file path to inject `config_file_path`, derive `data_dir`,
/// and propagate it to port configs — then get back a `Box<station::Config>`.
pub struct ParsedConfig(station::Config);

impl ParsedConfig {
    /// Finalize the config: inject the config file path, derive `data_dir`
    /// from it, propagate to port configs, and return an immutable boxed config.
    pub fn finalize(mut self, config_path: &std::path::Path) -> Box<station::Config> {
        let abs = config_path.canonicalize().unwrap_or_else(|_| config_path.to_path_buf());
        self.0.storage.config_file_path = Some(abs.clone());
        let dir = abs.parent().map(std::path::Path::to_path_buf).unwrap_or_else(|| ".".into());
        self.0.storage.data_dir = dir;
        Box::new(self.0)
    }

    /// Access the inner config without finalization (for tests and tools
    /// that don't need path injection).
    pub fn into_config(self) -> station::Config {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::Invocation;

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
    fn an_invocation_is_a_flag_and_a_path_in_either_order() {
        let args = |a: &[&str]| a.iter().map(ToString::to_string).collect::<Vec<_>>();
        let i = Invocation::parse(args(&[]), "usrv.kdl", schema::Owner::Either);
        assert_eq!((i.check, i.config_path.as_str()), (false, "usrv.kdl"));
        let i = Invocation::parse(args(&["site.kdl"]), "usrv.kdl", schema::Owner::Either);
        assert_eq!((i.check, i.config_path.as_str()), (false, "site.kdl"));
        let i =
            Invocation::parse(args(&["--check", "site.kdl"]), "usrv.kdl", schema::Owner::Either);
        assert_eq!((i.check, i.config_path.as_str()), (true, "site.kdl"));
        let i =
            Invocation::parse(args(&["site.kdl", "--check"]), "usrv.kdl", schema::Owner::Either);
        assert_eq!((i.check, i.config_path.as_str()), (true, "site.kdl"));
        let i = Invocation::parse(args(&["--check"]), "noded.kdl", schema::Owner::Either);
        assert_eq!((i.check, i.config_path.as_str()), (true, "noded.kdl"));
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
        assert_eq!(sc.station.id.as_ref().unwrap().to_string(), "N7LEM");

        // Services — per-service Option<Config>
        let svc = sc.services.as_ref().unwrap();
        assert_eq!(svc.telnet.as_ref().unwrap().tcp[0].addr.port(), 9000);
        assert_eq!(svc.http.as_ref().unwrap().tcp[0].addr.port(), 9080);
        assert_eq!(svc.bbs.as_ref().unwrap().personal_lifetime_days, 60);

        // Beacons
        assert_eq!(sc.station.ctext, "Welcome to N7LEM!\r\n");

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
        assert_eq!(mail.personal_lifetime_days, 60);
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
