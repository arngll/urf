//! KDL configuration file parsing.
//!
//! Parses the daemon configuration from a KDL document into strongly-typed
//! Rust structs.  Parse-don't-validate: all validation happens at parse
//! time so downstream code receives only valid configurations.

use std::collections::HashSet;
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
    pub modulations: Vec<ModulationConfig>,
    /// Framing types active on this channel.
    pub framings: Vec<Framing>,
    /// PTT control method.  Default is NoOp (receive-only).
    pub ptt: PttConfig,
}

/// PTT configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PttConfig {
    /// No PTT control (receive-only or VOX).
    NoOp,
    /// Assert RTS on a serial port.
    SerialRts(PathBuf),
    /// Assert DTR on a serial port.
    SerialDtr(PathBuf),
    /// Assert a GPIO pin (Linux sysfs).
    Gpio(u32),
}

/// Modulation type tag — used for telemetry keys, proto mapping, and
/// anywhere a simple identifier suffices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modulation {
    Afsk1200,
    G3ruh9600,
    Qpsk,
    Oqpsk,
}

/// PSK-specific configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct PskConfig {
    /// Symbol rate in baud.
    pub symbol_rate: f32,
    /// RRC roll-off factor (0.0–1.0, default 0.25).
    pub rrc_alpha: f32,
    /// FEC type.
    pub fec: FecType,
    /// Baseband mode.
    pub baseband: BasebandMode,
}

/// FEC type for PSK modulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FecType {
    /// No FEC.
    None,
    /// Rate-1/2 K=7 convolutional code with Viterbi decoding.
    ViterbiK7,
    /// CCSDS LDPC TC512 (n=512, k=256, rate 1/2).
    LdpcTc512,
}

/// Baseband mode for PSK channels.
#[derive(Debug, Clone, PartialEq)]
pub enum BasebandMode {
    /// Stereo audio: I=left, Q=right.
    Direct,
    /// Single-channel audio with NCO at the given carrier frequency.
    Carrier { carrier_hz: f32 },
}

/// Full modulation configuration for a channel.
#[derive(Debug, Clone, PartialEq)]
pub enum ModulationConfig {
    Afsk1200,
    G3ruh9600,
    Qpsk(PskConfig),
    Oqpsk(PskConfig),
}

impl ModulationConfig {
    /// The modulation type tag.
    pub fn modulation_type(&self) -> Modulation {
        match self {
            ModulationConfig::Afsk1200 => Modulation::Afsk1200,
            ModulationConfig::G3ruh9600 => Modulation::G3ruh9600,
            ModulationConfig::Qpsk(_) => Modulation::Qpsk,
            ModulationConfig::Oqpsk(_) => Modulation::Oqpsk,
        }
    }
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

        let modulations =
            parse_modulations(children).with_context(|| format!("channel '{}'", id))?;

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

        // Validate framing/modulation compatibility.
        // 802.15.4 requires O-QPSK (uses DSSS at the PHY layer).
        if framings.contains(&Framing::Ieee802154) {
            let has_oqpsk = modulations
                .iter()
                .any(|m| matches!(m, ModulationConfig::Oqpsk(_)));
            ensure!(
                has_oqpsk,
                "channel '{}': 802.15.4 framing requires O-QPSK modulation",
                id
            );
        }

        let ptt = parse_ptt(children)?;

        channels.push(ChannelConfig {
            id,
            device,
            sample_rate,
            modulations,
            framings,
            ptt,
        });
    }

    // Reject duplicate audio devices.
    let mut seen_devices: HashSet<&str> = HashSet::new();
    for ch in &channels {
        if !seen_devices.insert(&ch.device) {
            anyhow::bail!(
                "duplicate audio device '{}' — each channel must use a separate device",
                ch.device
            );
        }
    }

    Ok(channels)
}

/// Parse the `modulation { ... }` block.
///
/// Each child node is a modulation type.  Simple types (afsk1200, g3ruh9600)
/// are leaf nodes.  PSK types (qpsk, oqpsk) have a child block with parameters.
fn parse_modulations(channel_children: &KdlDocument) -> Result<Vec<ModulationConfig>> {
    let mod_node = channel_children
        .get("modulation")
        .context("missing 'modulation' block")?;

    let children = mod_node
        .children()
        .context("'modulation' must have a body")?;

    let mut mods = Vec::new();
    for child in children.nodes() {
        match child.name().value() {
            "afsk1200" => mods.push(ModulationConfig::Afsk1200),
            "g3ruh9600" => mods.push(ModulationConfig::G3ruh9600),
            "qpsk" => {
                let psk = parse_psk_config(child)?;
                mods.push(ModulationConfig::Qpsk(psk));
            }
            "oqpsk" => {
                let psk = parse_psk_config(child)?;
                mods.push(ModulationConfig::Oqpsk(psk));
            }
            other => bail!("unknown modulation type: '{}'", other),
        }
    }

    Ok(mods)
}

fn parse_psk_config(node: &kdl::KdlNode) -> Result<PskConfig> {
    let children = node
        .children()
        .context("PSK modulation requires a configuration block")?;

    let symbol_rate = children
        .get_arg("symbol-rate")
        .and_then(|v| {
            v.as_integer()
                .map(|i| i as f32)
                .or_else(|| v.as_float().map(|f| f as f32))
        })
        .context("PSK requires 'symbol-rate'")?;

    let rrc_alpha = children
        .get_arg("rrc-alpha")
        .and_then(|v| {
            v.as_float()
                .map(|f| f as f32)
                .or_else(|| v.as_integer().map(|i| i as f32))
        })
        .unwrap_or(0.25);

    let fec = match children.get_arg("fec").and_then(|v| v.as_string()) {
        Some("none") | None => FecType::None,
        Some("viterbi-k7") => FecType::ViterbiK7,
        Some("ldpc-tc512") => FecType::LdpcTc512,
        Some(other) => bail!("unknown FEC type: '{}'", other),
    };

    let baseband = match children.get("baseband") {
        None => BasebandMode::Direct,
        Some(bb_node) => {
            let mode = bb_node
                .get(0)
                .and_then(|v| v.as_string())
                .context("'baseband' requires a mode argument")?;
            match mode {
                "direct" => BasebandMode::Direct,
                "carrier" => {
                    let hz = bb_node
                        .get(1)
                        .and_then(|v| {
                            v.as_integer()
                                .map(|i| i as f32)
                                .or_else(|| v.as_float().map(|f| f as f32))
                        })
                        .context("'baseband carrier' requires a frequency argument")?;
                    BasebandMode::Carrier { carrier_hz: hz }
                }
                other => bail!("unknown baseband mode: '{}'", other),
            }
        }
    };

    Ok(PskConfig {
        symbol_rate,
        rrc_alpha,
        fec,
        baseband,
    })
}

fn parse_ptt(channel_children: &KdlDocument) -> Result<PttConfig> {
    let node = match channel_children.get("ptt") {
        Some(n) => n,
        None => return Ok(PttConfig::NoOp),
    };
    let children = node.children().context("'ptt' must have a body")?;

    let child = children
        .nodes()
        .first()
        .context("'ptt' block must specify a type")?;

    match child.name().value() {
        "noop" => Ok(PttConfig::NoOp),
        "serial-rts" => {
            let path = child
                .get(0)
                .and_then(|v| v.as_string())
                .context("'serial-rts' requires a device path")?;
            Ok(PttConfig::SerialRts(PathBuf::from(path)))
        }
        "serial-dtr" => {
            let path = child
                .get(0)
                .and_then(|v| v.as_string())
                .context("'serial-dtr' requires a device path")?;
            Ok(PttConfig::SerialDtr(PathBuf::from(path)))
        }
        "gpio" => {
            let pin = child
                .get(0)
                .and_then(|v| v.as_integer())
                .context("'gpio' requires a pin number")?;
            let pin = u32::try_from(pin).context("GPIO pin out of range")?;
            Ok(PttConfig::Gpio(pin))
        }
        other => bail!("unknown PTT type: '{}'", other),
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
    modulation { afsk1200 }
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
    modulation { afsk1200 }
    framing "hdlc" "fx25" "il2p"
}

channel "uhf" {
    device "hw:2,0"
    sample-rate 48000
    modulation { g3ruh9600 }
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
        assert_eq!(ch.modulations, vec![ModulationConfig::Afsk1200]);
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
        assert_eq!(vhf.modulations, vec![ModulationConfig::Afsk1200]);
        assert_eq!(
            vhf.framings,
            vec![Framing::Hdlc, Framing::Fx25, Framing::Il2p]
        );

        let uhf = &cfg.channels[1];
        assert_eq!(uhf.id, "uhf");
        assert_eq!(uhf.device, "hw:2,0");
        assert_eq!(uhf.sample_rate, 48000);
        assert_eq!(uhf.modulations, vec![ModulationConfig::G3ruh9600]);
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
    modulation { afsk1200 }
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
    modulation { afsk1200 }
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
    modulation { afsk1200 }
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
    modulation { afsk1200 }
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
    modulation { fsk300 }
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
    modulation { afsk1200 }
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
    modulation { afsk1200 }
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
    modulation { afsk1200 }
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
    modulation { afsk1200 }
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
    modulation { afsk1200 }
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
    fn psk_modulation_block() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "psk" {
    device "hw:1,0"
    sample-rate 48000
    framing "hdlc"
    modulation {
        qpsk {
            symbol-rate 16000
            rrc-alpha 0.25
            fec "viterbi-k7"
            baseband "carrier" 1700
        }
    }
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(cfg.channels.len(), 1);
        let ch = &cfg.channels[0];
        assert_eq!(ch.modulations.len(), 1);
        match &ch.modulations[0] {
            ModulationConfig::Qpsk(psk) => {
                assert!((psk.symbol_rate - 16000.0).abs() < 1.0);
                assert!((psk.rrc_alpha - 0.25).abs() < 0.01);
                assert_eq!(psk.fec, FecType::ViterbiK7);
                assert_eq!(psk.baseband, BasebandMode::Carrier { carrier_hz: 1700.0 });
            }
            other => panic!("expected Qpsk, got {:?}", other),
        }
    }

    #[test]
    fn psk_direct_baseband() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "sdr" {
    device "hw:1,0"
    sample-rate 48000
    framing "hdlc"
    modulation {
        oqpsk {
            symbol-rate 62500
            baseband "direct"
        }
    }
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        match &cfg.channels[0].modulations[0] {
            ModulationConfig::Oqpsk(psk) => {
                assert!((psk.symbol_rate - 62500.0).abs() < 1.0);
                assert!((psk.rrc_alpha - 0.25).abs() < 0.01); // default
                assert_eq!(psk.fec, FecType::None); // default
                assert_eq!(psk.baseband, BasebandMode::Direct);
            }
            other => panic!("expected Oqpsk, got {:?}", other),
        }
    }

    #[test]
    fn mixed_modulation_block() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "multi" {
    device "default"
    sample-rate 48000
    framing "hdlc"
    modulation {
        afsk1200
        qpsk {
            symbol-rate 16000
        }
    }
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        let ch = &cfg.channels[0];
        assert_eq!(ch.modulations.len(), 2);
        assert_eq!(ch.modulations[0], ModulationConfig::Afsk1200);
        assert!(matches!(&ch.modulations[1], ModulationConfig::Qpsk(_)));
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
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert!(err.to_string().contains("device"), "{}", err);
    }

    #[test]
    fn ptt_defaults_noop() {
        let cfg = DaemonConfig::parse(MINIMAL).unwrap();
        assert_eq!(cfg.channels[0].ptt, PttConfig::NoOp);
    }

    #[test]
    fn ptt_serial_rts() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "vhf" {
    device "default"
    sample-rate 44100
    modulation { afsk1200 }
    framing "hdlc"
    ptt {
        serial-rts "/dev/ttyUSB0"
    }
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(
            cfg.channels[0].ptt,
            PttConfig::SerialRts(PathBuf::from("/dev/ttyUSB0"))
        );
    }

    #[test]
    fn ptt_gpio() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "uhf" {
    device "default"
    sample-rate 48000
    modulation { g3ruh9600 }
    framing "hdlc"
    ptt {
        gpio 17
    }
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(cfg.channels[0].ptt, PttConfig::Gpio(17));
    }

    #[test]
    fn rejects_802154_on_afsk() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "bad" {
    device "default"
    sample-rate 44100
    modulation { afsk1200 }
    framing "802.15.4"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("802.15.4"), "should mention 802.15.4: {}", msg);
        assert!(
            msg.contains("O-QPSK") || msg.contains("oqpsk"),
            "should mention O-QPSK: {}",
            msg
        );
    }

    #[test]
    fn accepts_802154_on_oqpsk() {
        let input = r#"
server {
    listen {
        tcp "127.0.0.1" 50051
    }
}
channel "zigbee" {
    device "default"
    sample-rate 48000
    modulation {
        oqpsk {
            symbol-rate 62500
            baseband "direct"
        }
    }
    framing "802.15.4"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(cfg.channels[0].framings, vec![Framing::Ieee802154]);
    }
}
