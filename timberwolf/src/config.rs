#![allow(dead_code)]
//! KDL configuration file parsing.
//!
//! Parses the daemon configuration from a KDL document into strongly-typed
//! Rust structs.  Parse-don't-validate: all validation happens at parse
//! time so downstream code receives only valid configurations.

use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use kdl::KdlDocument;

/// Top-level daemon configuration.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub server: ServerConfig,
    pub channels: Vec<ChannelConfig>,
}

/// A TCP port: either a numeric port or a service name (e.g. from /etc/services).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Port {
    Number(u16),
    Service(String),
}

/// A listen address: either a TCP socket or a Unix domain socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenAddr {
    Tcp { host: String, port: Port },
    Unix(PathBuf),
}

/// TLS configuration for TCP listeners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsConfig {
    /// Path to server certificate (PEM).
    pub cert: PathBuf,
    /// Path to server private key (PEM).
    pub key: PathBuf,
    /// Path to CA certificate for client authentication (PEM).
    /// If set, clients must present a certificate signed by this CA (mTLS).
    pub client_ca: Option<PathBuf>,
}

/// Server listen configuration.  At least one address must be specified.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub listen: Vec<ListenAddr>,
    /// TLS configuration.  Applies to TCP listeners only.
    /// If absent, TCP listeners are plaintext.
    pub tls: Option<TlsConfig>,
    /// Enable OpenTelemetry metrics export.  Default false.
    /// Exporter details come from standard OTel env vars.
    pub telemetry: bool,
}

/// A configured receive/transmit channel.
#[derive(Debug, Clone)]
pub struct ChannelConfig {
    /// Channel identifier (the KDL node argument).
    pub id: String,
    /// Audio device identifier (e.g. "hw:1,0" or "default").
    pub device: String,
    /// Audio sample rate in Hz.
    pub sample_rate: u32,
    /// Modulations active on this channel (RX runs all simultaneously).
    pub modulations: Vec<Modulation>,
    /// Framing types active on this channel.
    pub framings: Vec<Framing>,
}

/// Modulation scheme.  Each value fully specifies scheme and symbol rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modulation {
    Afsk1200,
    G3ruh9600,
}

/// Framing type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Framing {
    Hdlc,
    Fx25,
    Il2p,
    Ieee802154,
}

impl DaemonConfig {
    /// Parse a KDL configuration string.
    pub fn parse(input: &str) -> Result<Self> {
        let doc: KdlDocument = input.parse().context("invalid KDL syntax")?;

        let server = parse_server(&doc)?;
        let channels = parse_channels(&doc)?;

        ensure!(
            !channels.is_empty(),
            "at least one channel must be configured"
        );

        Ok(DaemonConfig { server, channels })
    }
}

fn parse_server(doc: &KdlDocument) -> Result<ServerConfig> {
    let node = doc.get("server").context("missing 'server' node")?;
    let children = node.children().context("'server' node must have a body")?;

    let listen_node = children
        .get("listen")
        .context("'server' must contain a 'listen' block")?;
    let listen_children = listen_node
        .children()
        .context("'listen' must have a body")?;

    let mut listen = Vec::new();
    for child in listen_children.nodes() {
        match child.name().value() {
            "tcp" => {
                let host = child
                    .get(0)
                    .and_then(|v| v.as_string())
                    .context("'tcp' requires a host argument")?
                    .to_string();
                let port_val = child.get(1).context("'tcp' requires a port argument")?;
                let port = if let Some(n) = port_val.as_integer() {
                    let n = u16::try_from(n).context("port out of range")?;
                    Port::Number(n)
                } else if let Some(s) = port_val.as_string() {
                    Port::Service(s.to_string())
                } else {
                    bail!("'tcp' port must be a number or service name");
                };
                listen.push(ListenAddr::Tcp { host, port });
            }
            "unix" => {
                let path = child
                    .get(0)
                    .and_then(|v| v.as_string())
                    .context("'unix' requires a path argument")?;
                listen.push(ListenAddr::Unix(PathBuf::from(path)));
            }
            other => bail!("unknown listen type: '{}'", other),
        }
    }

    ensure!(
        !listen.is_empty(),
        "'listen' must specify at least one address"
    );

    let tls = parse_tls(children)?;

    let telemetry = children
        .get_arg("telemetry")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    Ok(ServerConfig {
        listen,
        tls,
        telemetry,
    })
}

fn parse_tls(server_children: &KdlDocument) -> Result<Option<TlsConfig>> {
    let node = match server_children.get("tls") {
        Some(n) => n,
        None => return Ok(None),
    };
    let children = node.children().context("'tls' must have a body")?;

    let cert = children
        .get_arg("cert")
        .and_then(|v| v.as_string())
        .context("'tls' requires 'cert' (path to server certificate)")?;

    let key = children
        .get_arg("key")
        .and_then(|v| v.as_string())
        .context("'tls' requires 'key' (path to server private key)")?;

    let client_ca = children
        .get_arg("client-ca")
        .and_then(|v| v.as_string())
        .map(PathBuf::from);

    Ok(Some(TlsConfig {
        cert: PathBuf::from(cert),
        key: PathBuf::from(key),
        client_ca,
    }))
}

fn parse_channels(doc: &KdlDocument) -> Result<Vec<ChannelConfig>> {
    let mut channels = Vec::new();

    for node in doc.nodes() {
        if node.name().value() != "channel" {
            continue;
        }

        let id = node
            .get(0)
            .and_then(|v| v.as_string())
            .context("'channel' requires a name argument")?
            .to_string();

        let children = node
            .children()
            .with_context(|| format!("channel '{}' must have a body", id))?;

        let device = children
            .get_arg("device")
            .and_then(|v| v.as_string())
            .with_context(|| format!("channel '{}': missing 'device'", id))?
            .to_string();

        let sample_rate = children
            .get_arg("sample-rate")
            .and_then(|v| v.as_integer())
            .with_context(|| format!("channel '{}': missing 'sample-rate'", id))?;
        let sample_rate = u32::try_from(sample_rate)
            .with_context(|| format!("channel '{}': sample-rate out of range", id))?;

        let modulations = children
            .iter_args("modulation")
            .map(|v| {
                let s = v.as_string().context("modulation must be a string")?;
                parse_modulation(s)
            })
            .collect::<Result<Vec<_>>>()
            .with_context(|| format!("channel '{}'", id))?;

        ensure!(
            !modulations.is_empty(),
            "channel '{}': at least one modulation required",
            id
        );

        let framings = children
            .iter_args("framing")
            .map(|v| {
                let s = v.as_string().context("framing must be a string")?;
                parse_framing(s)
            })
            .collect::<Result<Vec<_>>>()
            .with_context(|| format!("channel '{}'", id))?;

        ensure!(
            !framings.is_empty(),
            "channel '{}': at least one framing required",
            id
        );

        channels.push(ChannelConfig {
            id,
            device,
            sample_rate,
            modulations,
            framings,
        });
    }

    Ok(channels)
}

fn parse_modulation(s: &str) -> Result<Modulation> {
    match s {
        "afsk1200" => Ok(Modulation::Afsk1200),
        "g3ruh9600" => Ok(Modulation::G3ruh9600),
        other => bail!("unknown modulation: '{}'", other),
    }
}

fn parse_framing(s: &str) -> Result<Framing> {
    match s {
        "hdlc" => Ok(Framing::Hdlc),
        "fx25" => Ok(Framing::Fx25),
        "il2p" => Ok(Framing::Il2p),
        "802.15.4" => Ok(Framing::Ieee802154),
        other => bail!("unknown framing: '{}'", other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}

channel "vhf" {
    device "hw:1,0"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;

    const FULL: &str = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
        unix "/run/timberwolf/modem.sock"
    }
}

channel "vhf" {
    device "hw:1,0"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc" "fx25" "il2p"
}

channel "uhf" {
    device "hw:2,0"
    sample-rate 48000
    modulation "g3ruh9600"
    framing "hdlc" "il2p"
}
"#;

    #[test]
    fn parse_minimal_config() {
        let cfg = DaemonConfig::parse(MINIMAL).unwrap();

        assert_eq!(cfg.server.listen.len(), 1);
        assert_eq!(
            cfg.server.listen[0],
            ListenAddr::Tcp {
                host: "127.0.0.1".into(),
                port: Port::Number(50051)
            }
        );

        assert!(cfg.server.tls.is_none());
        assert!(!cfg.server.telemetry);

        assert_eq!(cfg.channels.len(), 1);
        let ch = &cfg.channels[0];
        assert_eq!(ch.id, "vhf");
        assert_eq!(ch.device, "hw:1,0");
        assert_eq!(ch.sample_rate, 44100);
        assert_eq!(ch.modulations, vec![Modulation::Afsk1200]);
        assert_eq!(ch.framings, vec![Framing::Hdlc]);
    }

    #[test]
    fn parse_full_config() {
        let cfg = DaemonConfig::parse(FULL).unwrap();

        assert_eq!(cfg.server.listen.len(), 2);
        assert_eq!(
            cfg.server.listen[0],
            ListenAddr::Tcp {
                host: "127.0.0.1".into(),
                port: Port::Number(50051)
            }
        );
        assert_eq!(
            cfg.server.listen[1],
            ListenAddr::Unix(PathBuf::from("/run/timberwolf/modem.sock"))
        );

        assert_eq!(cfg.channels.len(), 2);

        let vhf = &cfg.channels[0];
        assert_eq!(vhf.id, "vhf");
        assert_eq!(vhf.device, "hw:1,0");
        assert_eq!(vhf.sample_rate, 44100);
        assert_eq!(vhf.modulations, vec![Modulation::Afsk1200]);
        assert_eq!(
            vhf.framings,
            vec![Framing::Hdlc, Framing::Fx25, Framing::Il2p]
        );

        let uhf = &cfg.channels[1];
        assert_eq!(uhf.id, "uhf");
        assert_eq!(uhf.device, "hw:2,0");
        assert_eq!(uhf.sample_rate, 48000);
        assert_eq!(uhf.modulations, vec![Modulation::G3ruh9600]);
        assert_eq!(uhf.framings, vec![Framing::Hdlc, Framing::Il2p]);
    }

    #[test]
    fn uds_only() {
        let input = r#"
server {
    listen {
        unix "/tmp/tw.sock"
    }
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(cfg.server.listen.len(), 1);
        assert_eq!(
            cfg.server.listen[0],
            ListenAddr::Unix(PathBuf::from("/tmp/tw.sock"))
        );
    }

    #[test]
    fn service_name_port() {
        let input = r#"
server {
    listen {
        tcp "0.0.0.0" "grpc"
    }
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(
            cfg.server.listen[0],
            ListenAddr::Tcp {
                host: "0.0.0.0".into(),
                port: Port::Service("grpc".into()),
            }
        );
    }

    #[test]
    fn rejects_missing_server() {
        let input = r#"
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert!(err.to_string().contains("server"), "{}", err);
    }

    #[test]
    fn rejects_empty_listen() {
        let input = r#"
server {
    listen {
    }
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert!(err.to_string().contains("at least one"), "{}", err);
    }

    #[test]
    fn rejects_no_channels() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert!(err.to_string().contains("channel"), "{}", err);
    }

    #[test]
    fn rejects_unknown_modulation() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "fsk300"
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("fsk300"), "{}", msg);
    }

    #[test]
    fn rejects_unknown_framing() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "scramble"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("scramble"), "{}", msg);
    }

    #[test]
    fn tls_server_only() {
        let input = r#"
server {
    listen {
        tcp "0.0.0.0" 50051
    }
    tls {
        cert "/etc/timberwolf/server.crt"
        key "/etc/timberwolf/server.key"
    }
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        let tls = cfg.server.tls.unwrap();
        assert_eq!(tls.cert, PathBuf::from("/etc/timberwolf/server.crt"));
        assert_eq!(tls.key, PathBuf::from("/etc/timberwolf/server.key"));
        assert!(tls.client_ca.is_none());
    }

    #[test]
    fn tls_mtls() {
        let input = r#"
server {
    listen {
        tcp "0.0.0.0" 50051
    }
    tls {
        cert "/etc/timberwolf/server.crt"
        key "/etc/timberwolf/server.key"
        client-ca "/etc/timberwolf/ca.crt"
    }
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        let tls = cfg.server.tls.unwrap();
        assert_eq!(tls.cert, PathBuf::from("/etc/timberwolf/server.crt"));
        assert_eq!(tls.key, PathBuf::from("/etc/timberwolf/server.key"));
        assert_eq!(tls.client_ca, Some(PathBuf::from("/etc/timberwolf/ca.crt")));
    }

    #[test]
    fn tls_rejects_missing_key() {
        let input = r#"
server {
    listen {
        tcp "0.0.0.0" 50051
    }
    tls {
        cert "/etc/timberwolf/server.crt"
    }
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert!(err.to_string().contains("key"), "{}", err);
    }

    #[test]
    fn telemetry_enabled() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
    telemetry #true
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert!(cfg.server.telemetry);
    }

    #[test]
    fn telemetry_defaults_off() {
        let cfg = DaemonConfig::parse(MINIMAL).unwrap();
        assert!(!cfg.server.telemetry);
    }

    #[test]
    fn rejects_missing_device() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "test" {
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert!(err.to_string().contains("device"), "{}", err);
    }
}
