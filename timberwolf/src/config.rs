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

/// Server listen configuration.  At least one of `tcp` or `socket` must be set.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// TCP listen address (e.g. "127.0.0.1:50051").
    pub tcp: Option<String>,
    /// Unix domain socket path.
    pub socket: Option<PathBuf>,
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

    let tcp = children
        .get_arg("listen")
        .and_then(|v| v.as_string())
        .map(String::from);

    let socket = children
        .get_arg("socket")
        .and_then(|v| v.as_string())
        .map(PathBuf::from);

    ensure!(
        tcp.is_some() || socket.is_some(),
        "'server' must specify at least one of 'listen' (TCP) or 'socket' (UDS)"
    );

    Ok(ServerConfig { tcp, socket })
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
    listen "127.0.0.1:50051"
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
    listen "127.0.0.1:50051"
    socket "/run/timberwolf/modem.sock"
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

        assert_eq!(cfg.server.tcp.as_deref(), Some("127.0.0.1:50051"));
        assert!(cfg.server.socket.is_none());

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

        assert_eq!(cfg.server.tcp.as_deref(), Some("127.0.0.1:50051"));
        assert_eq!(
            cfg.server.socket.as_deref(),
            Some(std::path::Path::new("/run/timberwolf/modem.sock"))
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
    socket "/tmp/tw.sock"
}
channel "test" {
    device "default"
    sample-rate 44100
    modulation "afsk1200"
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert!(cfg.server.tcp.is_none());
        assert_eq!(
            cfg.server.socket.as_deref(),
            Some(std::path::Path::new("/tmp/tw.sock"))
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
    fn rejects_no_listen_or_socket() {
        let input = r#"
server {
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
    listen "127.0.0.1:50051"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert!(err.to_string().contains("channel"), "{}", err);
    }

    #[test]
    fn rejects_unknown_modulation() {
        let input = r#"
server {
    listen "127.0.0.1:50051"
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
    listen "127.0.0.1:50051"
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
    fn rejects_missing_device() {
        let input = r#"
server {
    listen "127.0.0.1:50051"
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
