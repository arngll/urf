//! KDL configuration file parsing.
//!
//! Parses the daemon configuration from a KDL document into strongly-typed
//! Rust structs.  All validation happens at parse time, so the rest of the
//! daemon receives only valid configurations.

use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use kdl::KdlDocument;
use twaudio::backend::{Channels, StreamConfig};
use twaudio::iq_adapter::IqMode;
use twmodem::psk::coding::Code;
use urf::kdl::{
    Invalid, argument, duration_of, invalid, kdl_bool, kdl_bounded, kdl_integer, kdl_str,
    number_of, ranged, shown,
};

use crate::channel_access::{Access, Duplex, Persistence, SlotTime};

pub const LOWEST_SAMPLE_RATE: u32 = 7200;
pub const LONGEST_TX_DELAY: Duration = Duration::from_millis(1500);
pub const LONGEST_TX_TAIL: Duration = Duration::from_millis(500);
pub const WINDOWS: RangeInclusive<f32> = 0.5..=2.0;
pub const LOWEST_G3RUH_SAMPLE_RATE: u32 = 44_100;
pub const SAMPLES_PER_SYMBOL: RangeInclusive<f64> = 3.0..=40.0;
pub const ROLL_OFFS: RangeInclusive<f32> = 0.1..=1.0;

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
    /// Enable OpenTelemetry metrics export.  The default is false.
    /// Exporter details come from standard OTel env vars.
    pub telemetry: bool,
}

impl ServerConfig {
    pub fn tls_for(&self, address: &ListenAddr) -> Option<&TlsConfig> {
        match address {
            ListenAddr::Tcp { .. } => self.tls.as_ref(),
            ListenAddr::Unix(_) => None,
        }
    }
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
    pub il2p_fec_level_bit: FecLevelBit,
    /// PTT control method.  Default is NoOp (receive-only).
    pub ptt: PttConfig,
    /// DCD deassert hold time.  If `None`, it is chosen at channel startup
    /// as the shortest of the default times for the channel's modulations.
    pub dcd_hold: Option<Duration>,
    /// How long to key up before the frame.  The time is filled with the
    /// framing's idle octets.  If `None`, 32 of them are sent, or none for
    /// IEEE 802.15.4, because its frames have a preamble of their own.
    pub tx_delay: Option<Duration>,
    /// How long to stay keyed after the frame.  If `None`, 4 idle octets
    /// are sent, or none for IEEE 802.15.4.
    pub tx_tail: Option<Duration>,
    /// How the channel shares the frequency with other stations.
    pub access: Access,
}

impl ChannelConfig {
    pub fn stream(&self) -> StreamConfig {
        let channels = self
            .modulations
            .iter()
            .map(ModulationConfig::audio_channels)
            .max()
            .unwrap_or(Channels::Mono);
        StreamConfig { sample_rate: self.sample_rate, channels }
    }
}

/// PTT configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PttConfig {
    /// No PTT control (receive-only or VOX).
    NoOp,
    /// Assert RTS or DTR on a serial port.
    Serial { line: SerialLine, path: PathBuf },
    /// Assert a GPIO pin (Linux character device).
    Gpio { chip: PathBuf, line: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[strum(serialize_all = "UPPERCASE")]
pub enum SerialLine {
    Rts,
    Dtr,
}

/// The type of a modulation, without its parameters.  It is used for
/// telemetry keys, for the proto mapping, and wherever else the parameters
/// are not needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
#[strum(serialize_all = "lowercase")]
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
    /// RRC roll-off factor (0.1–1.0, default 0.25).
    pub rrc_alpha: f32,
    /// FEC type.
    pub fec: Code,
    /// Baseband mode.
    pub baseband: IqMode,
}

/// AFSK diversity path configuration.
///
/// Each path defines a demodulator with specific conditioning, correlator
/// window, and timing recovery settings.  The pipeline automatically shares
/// stages across paths with identical settings.
#[derive(Debug, Clone, PartialEq)]
pub struct AfskPathConfig {
    /// Enable 6 dB/octave pre-emphasis filter.
    pub pre_emphasis: bool,
    /// Enable DC-blocking highpass filter.
    pub dc_block: bool,
    /// Enable automatic gain control.
    pub agc: bool,
    /// Correlator window length as a multiplier of the default (sr / 1200).
    /// 1.0 = one symbol period.
    pub window: f32,
    /// DPLL phase correction factor (0.0–1.0).
    pub phase_correction: f32,
}

impl From<Modulation> for modem_api::Modulation {
    fn from(m: Modulation) -> Self {
        match m {
            Modulation::Afsk1200 => Self::Afsk1200,
            Modulation::G3ruh9600 => Self::G3ruh9600,
            Modulation::Qpsk => Self::Qpsk,
            Modulation::Oqpsk => Self::Oqpsk,
        }
    }
}

/// Full modulation configuration for a channel.
#[derive(Debug, Clone, PartialEq)]
pub enum ModulationConfig {
    /// AFSK 1200.  An empty vec selects the built-in diversity paths.
    Afsk1200(Vec<AfskPathConfig>),
    G3ruh9600,
    Qpsk(PskConfig),
    Oqpsk(PskConfig),
}

impl ModulationConfig {
    pub fn modem(&self) -> twmodem::channel::Modulation {
        match self {
            Self::Afsk1200(_) => twmodem::channel::Modulation::Afsk1200,
            Self::G3ruh9600 => twmodem::channel::Modulation::G3ruh9600,
            Self::Qpsk(psk) | Self::Oqpsk(psk) => twmodem::channel::Modulation::Psk {
                mode: if matches!(self, Self::Oqpsk(_)) {
                    twmodem::psk::Mode::Oqpsk
                } else {
                    twmodem::psk::Mode::Qpsk
                },
                symbol_rate: psk.symbol_rate,
                rrc_alpha: psk.rrc_alpha,
                coding: psk.fec,
            },
        }
    }

    pub fn audio_channels(&self) -> Channels {
        match self {
            Self::Afsk1200(_) | Self::G3ruh9600 => Channels::Mono,
            Self::Qpsk(psk) | Self::Oqpsk(psk) => psk.baseband.channels(),
        }
    }

    /// The modulation type tag.
    pub fn modulation_type(&self) -> Modulation {
        match self {
            ModulationConfig::Afsk1200(_) => Modulation::Afsk1200,
            ModulationConfig::G3ruh9600 => Modulation::G3ruh9600,
            ModulationConfig::Qpsk(_) => Modulation::Qpsk,
            ModulationConfig::Oqpsk(_) => Modulation::Oqpsk,
        }
    }
}

pub use twl2::il2p::{FecLevelBit, TrailingCrc};
pub use twmodem::framing::Framing;

impl DaemonConfig {
    /// Parse a KDL configuration string.
    pub fn parse(input: &str) -> Result<Self> {
        let doc = schema::audited(input)?;

        let server = parse_server(&doc)?;
        let channels = parse_channels(&doc)?;

        ensure!(!channels.is_empty(), "at least one channel must be configured");

        Ok(DaemonConfig { server, channels })
    }
}

fn parse_server(doc: &KdlDocument) -> Result<ServerConfig> {
    let node = doc.get("server").context("missing 'server' node")?;
    let children = node.children().context("'server' node must have a body")?;

    let listen_node = children.get("listen").context("'server' must contain a 'listen' block")?;
    let listen_children = listen_node.children().context("'listen' must have a body")?;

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

    ensure!(!listen.is_empty(), "'listen' must specify at least one address");

    let tls = parse_tls(children)?;

    let telemetry = kdl_bool(children, "telemetry")?.unwrap_or(false);

    Ok(ServerConfig { listen, tls, telemetry })
}

fn parse_tls(server_children: &KdlDocument) -> Result<Option<TlsConfig>> {
    let Some(node) = server_children.get("tls") else {
        return Ok(None);
    };
    let children = node.children().context("'tls' must have a body")?;

    let path = |key| kdl_str(children, key).map_err(|e| e.under("tls"));

    let cert = path("cert")?.context("'tls' requires 'cert' (path to server certificate)")?;

    let key = path("key")?.context("'tls' requires 'key' (path to server private key)")?;

    let client_ca = path("client-ca")?.map(PathBuf::from);

    Ok(Some(TlsConfig { cert: PathBuf::from(cert), key: PathBuf::from(key), client_ca }))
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

        let channel = node
            .children()
            .context("must have a body")
            .and_then(|children| parse_channel(&id, children))
            .with_context(|| format!("channel '{id}'"))?;
        channels.push(channel);
    }

    refuse_repeated("name", channels.iter().map(|channel| channel.id.as_str()))?;
    refuse_repeated("device", channels.iter().map(|channel| channel.device.as_str()))?;

    Ok(channels)
}

fn refuse_repeated<'a>(key: &str, values: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = HashSet::new();
    for value in values {
        ensure!(
            seen.insert(value),
            "two channels have the {key} '{value}': expected a different one for each"
        );
    }
    Ok(())
}

fn parse_channel(id: &str, children: &KdlDocument) -> Result<ChannelConfig> {
    let device = kdl_str(children, "device")?.context("missing 'device'")?;

    let sample_rate = kdl_integer(children, "sample-rate")?.context("missing 'sample-rate'")?;
    let sample_rate =
        ranged("sample-rate", sample_rate, LOWEST_SAMPLE_RATE.into(), u32::MAX.into())?;

    let modulations = parse_modulations(children, sample_rate)?;

    ensure!(!modulations.is_empty(), "at least one modulation required");

    let framings = children
        .iter_args("framing")
        .map(|v| {
            let s = v.as_string().context("framing must be a string")?;
            s.parse().map_err(|_| anyhow!("unknown framing: '{}'", s))
        })
        .collect::<Result<Vec<_>>>()?;

    ensure!(!framings.is_empty(), "at least one framing required");

    ensure!(!mixes_il2p_crc(&framings), "framings 'il2p' and 'il2pc' exclude each other");

    let il2p_fec_level_bit = parse_il2p_fec_level_bit(children, &framings)?;

    // 802.15.4 requires O-QPSK (it uses DSSS at the PHY layer).
    if framings.contains(&Framing::Ieee802154) {
        let has_oqpsk = modulations.iter().any(|m| matches!(m, ModulationConfig::Oqpsk(_)));
        ensure!(has_oqpsk, "802.15.4 framing requires O-QPSK modulation");
    }

    let ptt = parse_ptt(children)?;

    let dcd_hold = duration(children, "dcd-hold")?;
    let tx_delay =
        bounded_duration(children, "tx-delay", "a duration of at most 1500ms", |tx_delay| {
            (tx_delay <= LONGEST_TX_DELAY).then_some(tx_delay)
        })?;
    let tx_tail =
        bounded_duration(children, "tx-tail", "a duration of at most 500ms", |tx_tail| {
            (tx_tail <= LONGEST_TX_TAIL).then_some(tx_tail)
        })?;
    let access = parse_access(children)?;

    Ok(ChannelConfig {
        id: id.to_owned(),
        device,
        sample_rate,
        modulations,
        framings,
        il2p_fec_level_bit,
        ptt,
        dcd_hold,
        tx_delay,
        tx_tail,
        access,
    })
}

/// Parse the `modulation { ... }` block.
///
/// Each child node is a modulation type.  Simple types (afsk1200, g3ruh9600)
/// are leaf nodes.  PSK types (qpsk, oqpsk) have a child block with parameters.
fn parse_modulations(
    channel_children: &KdlDocument,
    sample_rate: u32,
) -> Result<Vec<ModulationConfig>> {
    let mod_node = channel_children.get("modulation").context("missing 'modulation' block")?;

    let children = mod_node.children().context("'modulation' must have a body")?;

    let mut mods = Vec::new();
    for child in children.nodes() {
        match child.name().value() {
            "afsk1200" => {
                let paths = parse_afsk_paths(child)?;
                mods.push(ModulationConfig::Afsk1200(paths));
            }
            "g3ruh9600" => {
                if sample_rate < LOWEST_G3RUH_SAMPLE_RATE {
                    let reason =
                        format!("expected at least {LOWEST_G3RUH_SAMPLE_RATE} for g3ruh9600");
                    return Err(invalid("sample-rate", sample_rate, reason).into());
                }
                mods.push(ModulationConfig::G3ruh9600);
            }
            "qpsk" => {
                let psk = parse_psk_config(child, sample_rate)?;
                mods.push(ModulationConfig::Qpsk(psk));
            }
            "oqpsk" => {
                let psk = parse_psk_config(child, sample_rate)?;
                mods.push(ModulationConfig::Oqpsk(psk));
            }
            other => bail!("unknown modulation type: '{}'", other),
        }
    }

    Ok(mods)
}

fn boolean(value: Option<&kdl::KdlValue>, key: &str) -> Result<Option<bool>, Invalid> {
    value
        .map(|v| v.as_bool().ok_or_else(|| invalid(key, shown(v), "expected #true or #false")))
        .transpose()
}

fn number(value: Option<&kdl::KdlValue>, key: &str) -> Result<Option<f32>, Invalid> {
    value.map(|v| number_of(key, v).map(|n| n as f32)).transpose()
}

fn number_within(
    value: Option<&kdl::KdlValue>,
    key: &str,
    range: RangeInclusive<f32>,
) -> Result<Option<f32>, Invalid> {
    match number(value, key)? {
        Some(n) if !range.contains(&n) => {
            let reason = format!("expected a number from {} to {}", range.start(), range.end());
            Err(invalid(key, n, reason))
        }
        within => Ok(within),
    }
}

fn parse_psk_config(node: &kdl::KdlNode, sample_rate: u32) -> Result<PskConfig> {
    let children = node.children().context("PSK modulation requires a configuration block")?;

    let symbol_rate = number(children.get_arg("symbol-rate"), "symbol-rate")?
        .context("PSK requires 'symbol-rate'")?;
    let samples_per_symbol = f64::from(sample_rate) / f64::from(symbol_rate);
    if samples_per_symbol.fract() != 0.0 || !SAMPLES_PER_SYMBOL.contains(&samples_per_symbol) {
        let reason = format!(
            "expected {sample_rate}, the sample rate, divided by a whole number \
             from {} to {}",
            SAMPLES_PER_SYMBOL.start(),
            SAMPLES_PER_SYMBOL.end()
        );
        return Err(invalid("symbol-rate", symbol_rate, reason).into());
    }

    let rrc_alpha =
        number_within(children.get_arg("rrc-alpha"), "rrc-alpha", ROLL_OFFS)?.unwrap_or(0.25);

    let fec = match kdl_str(children, "fec")? {
        None => Code::None,
        Some(name) => name.parse().map_err(|_| anyhow!("unknown FEC type: '{}'", name))?,
    };

    let baseband = match children.get("baseband") {
        None => IqMode::Direct,
        Some(bb_node) => {
            let mode = bb_node
                .get(0)
                .and_then(|v| v.as_string())
                .context("'baseband' requires a mode argument")?;
            match mode {
                "direct" => IqMode::Direct,
                "carrier" => {
                    let hz = number(bb_node.get(1), "baseband carrier")?
                        .context("'baseband carrier' requires a frequency argument")?;
                    let half_width = symbol_rate * (1.0 + rrc_alpha) / 2.0;
                    let half_sample_rate = sample_rate as f32 / 2.0;
                    if !(half_width..=half_sample_rate - half_width).contains(&hz) {
                        let reason = format!(
                            "expected at least {half_width} Hz, half the signal's width, \
                             from both 0 and {half_sample_rate} Hz"
                        );
                        return Err(invalid("baseband carrier", hz, reason).into());
                    }
                    IqMode::Carrier { carrier_hz: hz }
                }
                other => bail!("unknown baseband mode: '{}'", other),
            }
        }
    };

    Ok(PskConfig { symbol_rate, rrc_alpha, fec, baseband })
}

/// Default DPLL phase correction for AFSK 1200.
const DEFAULT_PHASE_CORRECTION: f32 = 0.07;

fn parse_afsk_paths(node: &kdl::KdlNode) -> Result<Vec<AfskPathConfig>> {
    let Some(children) = node.children() else {
        return Ok(Vec::new()); // bare afsk1200
    };

    let mut paths = Vec::new();
    for child in children.nodes() {
        match child.name().value() {
            "path" => {
                let path = parse_one_afsk_path(child).map_err(|e| e.under("afsk1200 path"))?;
                paths.push(path);
            }
            other => bail!("afsk1200: unknown node '{}', expected 'path'", other),
        }
    }

    ensure!(!paths.is_empty(), "afsk1200 block must contain at least one 'path'");

    Ok(paths)
}

fn parse_one_afsk_path(node: &kdl::KdlNode) -> Result<AfskPathConfig, Invalid> {
    let pre_emphasis = boolean(node.get("pre-emphasis"), "pre-emphasis")?.unwrap_or(false);

    let dc_block = boolean(node.get("dc-block"), "dc-block")?.unwrap_or(false);

    let agc = boolean(node.get("agc"), "agc")?.unwrap_or(false);

    let window = number_within(node.get("window"), "window", WINDOWS)?.unwrap_or(1.0);

    let phase_correction =
        number_within(node.get("phase-correction"), "phase-correction", 0.0..=1.0)?
            .unwrap_or(DEFAULT_PHASE_CORRECTION);

    Ok(AfskPathConfig { pre_emphasis, dc_block, agc, window, phase_correction })
}

fn duration(doc: &KdlDocument, key: &str) -> Result<Option<Duration>, Invalid> {
    kdl_str(doc, key)?.map(|text| duration_of(key, &text)).transpose()
}

fn bounded_duration<T>(
    doc: &KdlDocument,
    key: &str,
    range: &str,
    convert: impl FnOnce(Duration) -> Option<T>,
) -> Result<Option<T>, Invalid> {
    let Some(text) = kdl_str(doc, key)? else { return Ok(None) };
    let duration = duration_of(key, &text)?;
    convert(duration).map(Some).ok_or_else(|| invalid(key, text, format!("expected {range}")))
}

fn parse_il2p_fec_level_bit(
    channel_children: &KdlDocument,
    framings: &[Framing],
) -> Result<FecLevelBit> {
    let Some(set) = kdl_bool(channel_children, "il2p-max-fec-bit")? else {
        return Ok(FecLevelBit::Clear);
    };
    ensure!(
        framings.iter().any(|framing| matches!(framing, Framing::Il2p(_))),
        "il2p-max-fec-bit requires framing 'il2p' or 'il2pc'"
    );
    Ok(if set { FecLevelBit::Set } else { FecLevelBit::Clear })
}

fn parse_access(channel_children: &KdlDocument) -> Result<Access, Invalid> {
    let default = Access::default();
    let persistence = kdl_bounded(channel_children, "persist", "an integer from 0 to 255", |p| {
        u8::try_from(p).ok().map(Persistence)
    })?
    .unwrap_or(default.persistence);
    let slot_time = bounded_duration(
        channel_children,
        "slot-time",
        "a duration from 10ms to 2550ms",
        SlotTime::new,
    )?
    .unwrap_or(default.slot_time);
    let duplex = match kdl_bool(channel_children, "full-duplex")? {
        Some(true) => Duplex::Full,
        Some(false) => Duplex::Half,
        None => default.duplex,
    };
    Ok(Access { persistence, slot_time, duplex })
}

fn parse_ptt(channel_children: &KdlDocument) -> Result<PttConfig> {
    let Some(node) = channel_children.get("ptt") else {
        return Ok(PttConfig::NoOp);
    };
    let children = node.children().context("'ptt' must have a body")?;

    let child = match children.nodes() {
        [] => bail!("'ptt' block must specify a type"),
        [child] => child,
        several => {
            let named: Vec<&str> = several.iter().map(|line| line.name().value()).collect();
            let expected = "expected one of noop, serial-rts, serial-dtr or gpio";
            return Err(invalid("ptt", named.join(", "), expected).into());
        }
    };

    match child.name().value() {
        "noop" => Ok(PttConfig::NoOp),
        "serial-rts" => serial_ptt(child, "serial-rts", SerialLine::Rts),
        "serial-dtr" => serial_ptt(child, "serial-dtr", SerialLine::Dtr),
        "gpio" => {
            let chip = child
                .get(0)
                .and_then(|v| v.as_string())
                .context("'gpio' requires the path of a GPIO chip")?;
            let line = child
                .get(1)
                .and_then(|v| v.as_integer())
                .context("'gpio' requires the number of a line on the chip")?;
            let line = u32::try_from(line).ok().with_context(|| {
                format!("GPIO line {line} is out of range: expected 0 to {}", u32::MAX)
            })?;
            Ok(PttConfig::Gpio { chip: PathBuf::from(chip), line })
        }
        other => bail!("unknown PTT type: '{}'", other),
    }
}

fn serial_ptt(node: &kdl::KdlNode, key: &str, line: SerialLine) -> Result<PttConfig> {
    let path = argument(node, key).map_err(|e| e.under("ptt"))?;
    Ok(PttConfig::Serial { line, path: PathBuf::from(path) })
}

/// Returns whether `framings` has IL2P both with and without the trailing
/// CRC.  One IL2P decoder cannot read both.
fn mixes_il2p_crc(framings: &[Framing]) -> bool {
    [TrailingCrc::Absent, TrailingCrc::Present]
        .iter()
        .all(|&crc| framings.contains(&Framing::Il2p(crc)))
}

mod schema;
mod summary;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kz2x_is_a_configuration() {
        let config =
            DaemonConfig::parse(include_str!("../../docs/stationd/stations/kz2x/timberwolf.kdl"))
                .unwrap();
        assert_eq!(
            config.channels.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["2m", "aprs"]
        );
    }

    const MINIMAL: &str = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}

channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    modulation { afsk1200 }
    framing "hdlc"
}
"#;

    const FULL: &str = r#"
server {
    listen {
        tcp "0.0.0.0" 50051
        unix "/run/timberwolf/modem.sock"
    }
}

channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    modulation { afsk1200 }
    framing "hdlc" "fx25" "il2p"
}

channel "uhf" {
    device "hw:2,0"
    sample_rate 48000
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
            ListenAddr::Unix(PathBuf::from("/run/timberwolf/modem.sock"))
        );

        assert!(cfg.server.tls.is_none());
        assert!(!cfg.server.telemetry);

        assert_eq!(cfg.channels.len(), 1);
        let ch = &cfg.channels[0];
        assert_eq!(ch.id, "vhf");
        assert_eq!(ch.device, "hw:1,0");
        assert_eq!(ch.sample_rate, 44100);
        assert_eq!(ch.modulations, vec![ModulationConfig::Afsk1200(vec![])]);
        assert_eq!(ch.framings, vec![Framing::Hdlc]);
    }

    #[test]
    fn parse_full_config() {
        let cfg = DaemonConfig::parse(FULL).unwrap();

        assert_eq!(cfg.server.listen.len(), 2);
        assert_eq!(
            cfg.server.listen[0],
            ListenAddr::Tcp { host: "0.0.0.0".into(), port: Port::Number(50051) }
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
        assert_eq!(vhf.modulations, vec![ModulationConfig::Afsk1200(vec![])]);
        assert_eq!(
            vhf.framings,
            vec![Framing::Hdlc, Framing::Fx25, Framing::Il2p(TrailingCrc::Absent)]
        );

        let uhf = &cfg.channels[1];
        assert_eq!(uhf.id, "uhf");
        assert_eq!(uhf.device, "hw:2,0");
        assert_eq!(uhf.sample_rate, 48000);
        assert_eq!(uhf.modulations, vec![ModulationConfig::G3ruh9600]);
        assert_eq!(uhf.framings, vec![Framing::Hdlc, Framing::Il2p(TrailingCrc::Absent)]);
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
    sample_rate 44100
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(cfg.server.listen.len(), 1);
        assert_eq!(cfg.server.listen[0], ListenAddr::Unix(PathBuf::from("/tmp/tw.sock")));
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
    sample_rate 44100
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(
            cfg.server.listen[0],
            ListenAddr::Tcp { host: "0.0.0.0".into(), port: Port::Service("grpc".into()) }
        );
    }

    #[test]
    fn rejects_missing_server() {
        let input = r#"
channel "test" {
    device "default"
    sample_rate 44100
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
    sample_rate 44100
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
        unix "/run/timberwolf/modem.sock"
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
        unix "/run/timberwolf/modem.sock"
    }
}
channel "test" {
    device "default"
    sample_rate 44100
    modulation { fsk300 }
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("fsk300"), "{}", msg);
    }

    #[test]
    fn il2pc_selects_il2p_with_the_trailing_crc() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "test" {
    device "default"
    sample_rate 44100
    modulation { afsk1200 }
    framing "hdlc" "il2pc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(
            cfg.channels[0].framings,
            vec![Framing::Hdlc, Framing::Il2p(TrailingCrc::Present)]
        );
    }

    #[test]
    fn il2p_and_il2pc_exclude_each_other() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "test" {
    device "default"
    sample_rate 44100
    modulation { afsk1200 }
    framing "il2p" "il2pc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "channel 'test': framings 'il2p' and 'il2pc' exclude each other"
        );
    }

    fn channel_of(body: &str) -> Result<ChannelConfig> {
        let input = format!(
            r#"
server {{
    listen {{
        unix "/run/timberwolf/modem.sock"
    }}
}}
channel "vhf" {{
    device "hw:1,0"
    {body}
}}
"#
        );
        Ok(DaemonConfig::parse(&input)?.channels.remove(0))
    }

    fn channel_with(keys: &str) -> Result<ChannelConfig> {
        channel_of(&format!("sample_rate 44100\nmodulation {{ afsk1200 }}\n{keys}"))
    }

    fn refusal(channel: Result<ChannelConfig>) -> String {
        format!("{:#}", channel.unwrap_err())
    }

    #[test]
    fn a_slot_time_is_from_10_ms_to_2550_ms() {
        let slot_time = |time: &str| {
            channel_with(&format!("framing \"hdlc\"\nslot_time \"{time}\""))
                .map(|channel| channel.access.slot_time.duration())
        };
        assert_eq!(slot_time("10ms").unwrap(), Duration::from_millis(10));
        assert_eq!(slot_time("2550ms").unwrap(), Duration::from_millis(2550));
        for refused in ["0ms", "9ms", "2551ms"] {
            assert_eq!(
                format!("{:#}", slot_time(refused).unwrap_err()),
                format!(
                    "channel 'vhf': slot_time = \"{refused}\": \
                     expected a duration from 10ms to 2550ms"
                )
            );
        }
    }

    #[test]
    fn a_device_or_sample_rate_of_the_wrong_type_is_refused_as_such() {
        let input = MINIMAL.replacen("device \"hw:1,0\"", "device 5", 1);
        assert_eq!(
            format!("{:#}", DaemonConfig::parse(&input).unwrap_err()),
            "channel 'vhf': device = \"5\": expected a string"
        );
        assert_eq!(
            refusal(channel_of("sample_rate \"fast\"\nmodulation { afsk1200 }\nframing \"hdlc\"")),
            "channel 'vhf': sample_rate = \"fast\": expected an integer"
        );
    }

    #[test]
    fn an_afsk_path_setting_that_is_not_a_boolean_is_refused() {
        for key in ["pre_emphasis", "dc_block", "agc"] {
            let body = format!(
                "sample_rate 44100\nmodulation {{ afsk1200 {{ path {key}=\"yes\"; }}; }}\n\
                 framing \"hdlc\""
            );
            assert_eq!(
                refusal(channel_of(&body)),
                format!("channel 'vhf': afsk1200 path {key} = \"yes\": expected #true or #false")
            );
        }
    }

    #[test]
    fn a_psk_fec_that_is_not_a_string_is_refused() {
        let body = "sample_rate 48000\nframing \"hdlc\"\n\
                    modulation { qpsk { symbol_rate 1600; fec 7; }; }";
        assert_eq!(refusal(channel_of(body)), "channel 'vhf': fec = \"7\": expected a string");
    }

    fn qpsk(settings: &str) -> Result<ChannelConfig> {
        channel_of(&format!(
            "sample_rate 48000\nframing \"hdlc\"\nmodulation {{\nqpsk {{\n{settings}\n}}\n}}"
        ))
    }

    fn only_psk(channel: &ChannelConfig) -> PskConfig {
        match channel.modulations.as_slice() {
            [ModulationConfig::Qpsk(psk)] => psk.clone(),
            other => panic!("expected one Qpsk, got {other:?}"),
        }
    }

    #[test]
    fn a_psk_symbol_is_a_whole_number_of_samples_from_3_to_40() {
        for rate in [16000.0, 1600.0, 1200.0] {
            let psk = only_psk(&qpsk(&format!("symbol_rate {rate}")).unwrap());
            assert_eq!(psk.symbol_rate, rate);
        }
        for refused in ["0", "-1600", "62500", "24000", "7000", "1800", "1000"] {
            assert_eq!(
                refusal(qpsk(&format!("symbol_rate {refused}"))),
                format!(
                    "channel 'vhf': symbol_rate = \"{refused}\": expected 48000, \
                     the sample rate, divided by a whole number from 3 to 40"
                )
            );
        }
    }

    #[test]
    fn an_rrc_roll_off_is_from_a_tenth_to_one() {
        for alpha in [0.1, 1.0] {
            let psk = only_psk(&qpsk(&format!("symbol_rate 1600\nrrc_alpha {alpha:?}")).unwrap());
            assert_eq!(psk.rrc_alpha, alpha);
        }
        for refused in ["0", "0.09", "1.01", "-0.25"] {
            assert_eq!(
                refusal(qpsk(&format!("symbol_rate 1600\nrrc_alpha {refused}"))),
                format!(
                    "channel 'vhf': rrc_alpha = \"{refused}\": expected a number from 0.1 to 1"
                )
            );
        }
    }

    #[test]
    fn a_carrier_leaves_room_for_the_signal_above_0_and_below_half_the_sample_rate() {
        for carrier_hz in [1000.0, 1700.0, 23000.0] {
            let settings = format!("symbol_rate 1600\nbaseband \"carrier\" {carrier_hz}");
            let psk = only_psk(&qpsk(&settings).unwrap());
            assert_eq!(psk.baseband, IqMode::Carrier { carrier_hz });
        }
        for refused in ["-1700", "0", "999", "23001"] {
            let settings = format!("symbol_rate 1600\nbaseband \"carrier\" {refused}");
            assert_eq!(
                refusal(qpsk(&settings)),
                format!(
                    "channel 'vhf': baseband carrier = \"{refused}\": expected at least \
                     1000 Hz, half the signal's width, from both 0 and 24000 Hz"
                )
            );
        }
    }

    #[test]
    fn a_wider_signal_needs_a_higher_carrier() {
        assert_eq!(
            refusal(qpsk("symbol_rate 16000\nbaseband \"carrier\" 1700")),
            "channel 'vhf': baseband carrier = \"1700\": expected at least \
             10000 Hz, half the signal's width, from both 0 and 24000 Hz"
        );
    }

    #[test]
    fn g3ruh9600_needs_at_least_44100_samples_a_second() {
        let g3ruh_at = |rate: u32| {
            channel_of(&format!(
                "sample_rate {rate}\nmodulation {{ g3ruh9600; }}\nframing \"hdlc\""
            ))
        };
        assert_eq!(g3ruh_at(44100).unwrap().sample_rate, 44100);
        for refused in [9600, 22050, 44099] {
            assert_eq!(
                refusal(g3ruh_at(refused)),
                format!(
                    "channel 'vhf': sample_rate = \"{refused}\": \
                     expected at least 44100 for g3ruh9600"
                )
            );
        }
    }

    #[test]
    fn a_ptt_block_that_names_two_lines_is_refused() {
        let ptt = "ptt {\nserial_rts \"/dev/ttyS0\"\nserial_dtr \"/dev/ttyS0\"\n}";
        assert_eq!(
            refusal(channel_with(&format!("framing \"hdlc\"\n{ptt}"))),
            "channel 'vhf': ptt = \"serial_rts, serial_dtr\": \
             expected one of noop, serial_rts, serial_dtr or gpio"
        );
    }

    #[test]
    fn a_tx_delay_is_at_most_1500_ms() {
        let longest = channel_with("framing \"hdlc\"\ntx_delay \"1500ms\"").unwrap();
        assert_eq!(longest.tx_delay, Some(Duration::from_millis(1500)));
        assert_eq!(
            refusal(channel_with("framing \"hdlc\"\ntx_delay \"1501ms\"")),
            "channel 'vhf': tx_delay = \"1501ms\": expected a duration of at most 1500ms"
        );
    }

    #[test]
    fn a_tx_tail_is_at_most_500_ms() {
        let longest = channel_with("framing \"hdlc\"\ntx_tail \"500ms\"").unwrap();
        assert_eq!(longest.tx_tail, Some(Duration::from_millis(500)));
        assert_eq!(
            refusal(channel_with("framing \"hdlc\"\ntx_tail \"501ms\"")),
            "channel 'vhf': tx_tail = \"501ms\": expected a duration of at most 500ms"
        );
    }

    #[test]
    fn a_channel_may_key_up_for_no_time() {
        let channel = channel_with("framing \"hdlc\"\ntx_delay \"0ms\"\ntx_tail \"0ms\"").unwrap();
        assert_eq!(
            (channel.tx_delay, channel.tx_tail),
            (Some(Duration::ZERO), Some(Duration::ZERO))
        );
    }

    fn sampled_at(rate: &str) -> Result<ChannelConfig> {
        channel_of(&format!("sample_rate {rate}\nmodulation {{ afsk1200 }}\nframing \"hdlc\""))
    }

    #[test]
    fn a_sample_rate_is_at_least_7200() {
        assert_eq!(sampled_at("7200").unwrap().sample_rate, 7200);
        for refused in ["0", "7199", "-48000", "4294967296"] {
            assert_eq!(
                refusal(sampled_at(refused)),
                format!(
                    "channel 'vhf': sample_rate = \"{refused}\": \
                     expected an integer from 7200 to 4294967295"
                )
            );
        }
    }

    fn one_path(settings: &str) -> Result<ChannelConfig> {
        channel_of(&format!(
            "sample_rate 48000\nmodulation {{\nafsk1200 {{\npath {settings}\n}}\n}}\n\
             framing \"hdlc\""
        ))
    }

    #[test]
    fn a_correlator_window_is_from_half_a_symbol_to_two() {
        for window in [0.5, 2.0] {
            assert_eq!(
                one_path(&format!("window={window:?}")).unwrap().modulations,
                [ModulationConfig::Afsk1200(vec![AfskPathConfig {
                    pre_emphasis: false,
                    dc_block: false,
                    agc: false,
                    window,
                    phase_correction: 0.07,
                }])]
            );
        }
        for refused in ["0", "0.05", "0.49", "2.01", "-1"] {
            assert_eq!(
                refusal(one_path(&format!("window={refused}"))),
                format!(
                    "channel 'vhf': afsk1200 path window = \"{refused}\": \
                     expected a number from 0.5 to 2"
                )
            );
        }
    }

    #[test]
    fn a_phase_correction_is_from_0_to_1() {
        assert_eq!(
            refusal(one_path("phase_correction=1.5")),
            "channel 'vhf': afsk1200 path phase_correction = \"1.5\": \
             expected a number from 0 to 1"
        );
    }

    fn two_channels(names: [&str; 2], devices: [&str; 2]) -> Result<DaemonConfig> {
        let channel = |at: usize| {
            format!(
                "channel \"{}\" {{\n device \"{}\"\n sample_rate 48000\n \
                 modulation {{ afsk1200 }}\n framing \"hdlc\"\n}}\n",
                names[at], devices[at]
            )
        };
        let server = "server {\n listen {\n unix \"/run/timberwolf/modem.sock\"\n }\n}\n";
        DaemonConfig::parse(&[server, &channel(0), &channel(1)].concat())
    }

    #[test]
    fn two_channels_with_one_name_are_refused() {
        let err = two_channels(["2m", "2m"], ["hw:1,0", "hw:2,0"]).unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "two channels have the name '2m': expected a different one for each"
        );
    }

    #[test]
    fn two_channels_with_one_device_are_refused() {
        let err = two_channels(["2m", "aprs"], ["hw:1,0", "hw:1,0"]).unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "two channels have the device 'hw:1,0': expected a different one for each"
        );
    }

    #[test]
    fn a_channel_with_il2p_or_il2pc_may_set_the_fec_level_bit() {
        for framing in ["il2p", "il2pc"] {
            let keys = format!("framing \"hdlc\" \"{framing}\"\nil2p_max_fec_bit #true");
            let channel = channel_with(&keys).unwrap();
            assert_eq!(channel.il2p_fec_level_bit, FecLevelBit::Set, "{framing}");
        }
    }

    #[test]
    fn the_fec_level_bit_is_clear_unless_the_channel_sets_it() {
        let silent = channel_with("framing \"il2p\"").unwrap();
        assert_eq!(silent.il2p_fec_level_bit, FecLevelBit::Clear);
        let explicit = channel_with("framing \"il2p\"\nil2p_max_fec_bit #false").unwrap();
        assert_eq!(explicit.il2p_fec_level_bit, FecLevelBit::Clear);
    }

    #[test]
    fn a_fec_level_bit_on_a_channel_without_il2p_is_refused() {
        for value in ["#true", "#false"] {
            let keys = format!("framing \"hdlc\" \"fx25\"\nil2p_max_fec_bit {value}");
            let err = channel_with(&keys).unwrap_err();
            assert_eq!(
                format!("{err:#}"),
                "channel 'vhf': il2p_max_fec_bit requires framing 'il2p' or 'il2pc'",
                "{value}"
            );
        }
    }

    #[test]
    fn a_fec_level_bit_that_is_not_a_boolean_is_refused() {
        let err = channel_with("framing \"il2p\"\nil2p_max_fec_bit \"yes\"").unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "channel 'vhf': il2p_max_fec_bit = \"yes\": expected #true or #false"
        );
    }

    #[test]
    fn rejects_unknown_framing() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "test" {
    device "default"
    sample_rate 44100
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
    sample_rate 44100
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
        client_ca "/etc/timberwolf/ca.crt"
    }
}
channel "test" {
    device "default"
    sample_rate 44100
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
    sample_rate 44100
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
        unix "/run/timberwolf/modem.sock"
    }
    telemetry #true
}
channel "test" {
    device "default"
    sample_rate 44100
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert!(cfg.server.telemetry);
    }

    fn server_refusal(keys: &str) -> String {
        let input = MINIMAL.replacen("server {", &format!("server {{\n{keys}"), 1);
        format!("{:#}", DaemonConfig::parse(&input).unwrap_err())
    }

    #[test]
    fn a_telemetry_that_is_not_a_boolean_is_refused() {
        assert_eq!(
            server_refusal("telemetry \"yes\""),
            "telemetry = \"yes\": expected #true or #false"
        );
    }

    #[test]
    fn a_tls_path_that_is_not_a_string_is_refused() {
        for (keys, refused) in [
            ("cert 5\nkey \"k\"", "tls cert"),
            ("cert \"c\"\nkey 5", "tls key"),
            ("cert \"c\"\nkey \"k\"\nclient_ca 5", "tls client_ca"),
        ] {
            assert_eq!(
                server_refusal(&format!("tls {{\n{keys}\n}}")),
                format!("{refused} = \"5\": expected a string")
            );
        }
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
        unix "/run/timberwolf/modem.sock"
    }
}
channel "psk" {
    device "hw:1,0"
    sample_rate 48000
    framing "hdlc"
    modulation {
        qpsk {
            symbol_rate 1600
            rrc_alpha 0.25
            fec "viterbi_k7"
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
                assert!((psk.symbol_rate - 1600.0).abs() < 1.0);
                assert!((psk.rrc_alpha - 0.25).abs() < 0.01);
                assert_eq!(psk.fec, Code::ViterbiK7);
                assert_eq!(psk.baseband, IqMode::Carrier { carrier_hz: 1700.0 });
            }
            other => panic!("expected Qpsk, got {:?}", other),
        }
    }

    #[test]
    fn a_psk_number_of_the_wrong_type_is_refused_not_defaulted() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "psk" {
    device "hw:1,0"
    sample_rate 48000
    framing "hdlc"
    modulation {
        qpsk {
            symbol_rate 16000
            rrc_alpha "wide"
        }
    }
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert_eq!(err.root_cause().to_string(), "rrc_alpha = \"wide\": expected a number");
    }

    #[test]
    fn psk_direct_baseband() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "sdr" {
    device "hw:1,0"
    sample_rate 48000
    framing "hdlc"
    modulation {
        oqpsk {
            symbol_rate 16000
            baseband "direct"
        }
    }
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        match &cfg.channels[0].modulations[0] {
            ModulationConfig::Oqpsk(psk) => {
                assert!((psk.symbol_rate - 16000.0).abs() < 1.0);
                assert!((psk.rrc_alpha - 0.25).abs() < 0.01); // default
                assert_eq!(psk.fec, Code::None); // default
                assert_eq!(psk.baseband, IqMode::Direct);
            }
            other => panic!("expected Oqpsk, got {:?}", other),
        }
    }

    #[test]
    fn mixed_modulation_block() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "multi" {
    device "default"
    sample_rate 48000
    framing "hdlc"
    modulation {
        afsk1200
        qpsk {
            symbol_rate 16000
        }
    }
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        let ch = &cfg.channels[0];
        assert_eq!(ch.modulations.len(), 2);
        assert!(matches!(&ch.modulations[0], ModulationConfig::Afsk1200(p) if p.is_empty()));
        assert!(matches!(&ch.modulations[1], ModulationConfig::Qpsk(_)));
    }

    #[test]
    fn rejects_missing_device() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "test" {
    sample_rate 44100
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        assert_eq!(format!("{err:#}"), "channel 'test': missing 'device'");
    }

    #[test]
    fn ptt_defaults_noop() {
        let cfg = DaemonConfig::parse(MINIMAL).unwrap();
        assert_eq!(cfg.channels[0].ptt, PttConfig::NoOp);
    }

    #[test]
    fn a_serial_ptt_names_its_line_and_its_port() {
        for (key, line) in [("serial_rts", SerialLine::Rts), ("serial_dtr", SerialLine::Dtr)] {
            let ptt = format!("framing \"hdlc\"\nptt {{\n{key} \"/dev/ttyUSB0\"\n}}");
            assert_eq!(
                channel_with(&ptt).unwrap().ptt,
                PttConfig::Serial { line, path: PathBuf::from("/dev/ttyUSB0") }
            );
        }
    }

    #[test]
    fn a_serial_ptt_whose_port_is_not_a_string_is_refused() {
        for key in ["serial_rts", "serial_dtr"] {
            assert_eq!(
                refusal(channel_with(&format!("framing \"hdlc\"\nptt {{\n{key} 5\n}}"))),
                format!("channel 'vhf': ptt {key} = \"5\": expected a string")
            );
        }
    }

    #[test]
    fn ptt_gpio() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "uhf" {
    device "default"
    sample_rate 48000
    modulation { g3ruh9600 }
    framing "hdlc"
    ptt {
        gpio "/dev/gpiochip0" 17
    }
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(
            cfg.channels[0].ptt,
            PttConfig::Gpio { chip: PathBuf::from("/dev/gpiochip0"), line: 17 }
        );
    }

    #[test]
    fn a_gpio_ptt_whose_chip_is_not_a_path_or_whose_line_is_not_a_number_is_refused() {
        for (gpio, reason) in [
            ("17 17", "'gpio' requires the path of a GPIO chip"),
            ("\"/dev/gpiochip0\" \"17\"", "'gpio' requires the number of a line on the chip"),
            ("\"/dev/gpiochip0\" -1", "GPIO line -1 is out of range: expected 0 to 4294967295"),
            (
                "\"/dev/gpiochip0\" 4294967296",
                "GPIO line 4294967296 is out of range: expected 0 to 4294967295",
            ),
        ] {
            let refused = channel_with(&format!("framing \"hdlc\"\nptt {{\ngpio {gpio}\n}}"));
            assert_eq!(refusal(refused), format!("channel 'vhf': {reason}"));
        }
    }

    #[test]
    fn rejects_802154_on_afsk() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "bad" {
    device "default"
    sample_rate 44100
    modulation { afsk1200 }
    framing "ieee802154"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("802.15.4"), "should mention 802.15.4: {}", msg);
        assert!(msg.contains("O-QPSK") || msg.contains("oqpsk"), "should mention O-QPSK: {}", msg);
    }

    #[test]
    fn accepts_802154_on_oqpsk() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "zigbee" {
    device "default"
    sample_rate 48000
    modulation {
        oqpsk {
            symbol_rate 16000
            baseband "direct"
        }
    }
    framing "ieee802154"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        assert_eq!(cfg.channels[0].framings, vec![Framing::Ieee802154]);
    }

    #[test]
    fn bare_afsk1200_uses_default_paths() {
        let cfg = DaemonConfig::parse(MINIMAL).unwrap();
        match &cfg.channels[0].modulations[0] {
            ModulationConfig::Afsk1200(paths) => {
                assert!(paths.is_empty(), "bare afsk1200 should have empty paths (= use defaults)");
            }
            other => panic!("expected Afsk1200, got {:?}", other),
        }
    }

    #[test]
    fn afsk1200_custom_paths() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 48000
    modulation {
        afsk1200 {
            path phase_correction=0.07
            path phase_correction=0.10
            path pre_emphasis=#true phase_correction=0.07
            path window=1.5 phase_correction=0.05
        }
    }
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        match &cfg.channels[0].modulations[0] {
            ModulationConfig::Afsk1200(paths) => {
                assert_eq!(paths.len(), 4);

                // Path 0: all defaults except phase_correction.
                assert!(!paths[0].pre_emphasis);
                assert!(!paths[0].dc_block);
                assert!(!paths[0].agc);
                assert!((paths[0].window - 1.0).abs() < 0.01);
                assert!((paths[0].phase_correction - 0.07).abs() < 0.001);

                // Path 2: pre-emphasis enabled.
                assert!(paths[2].pre_emphasis);
                assert!((paths[2].phase_correction - 0.07).abs() < 0.001);

                // Path 3: wide window.
                assert!((paths[3].window - 1.5).abs() < 0.01);
                assert!((paths[3].phase_correction - 0.05).abs() < 0.001);
            }
            other => panic!("expected Afsk1200, got {:?}", other),
        }
    }

    #[test]
    fn afsk1200_path_all_conditioning() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 48000
    modulation {
        afsk1200 {
            path dc_block=#true agc=#true pre_emphasis=#true window=1.25 phase_correction=0.03
        }
    }
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        match &cfg.channels[0].modulations[0] {
            ModulationConfig::Afsk1200(paths) => {
                assert_eq!(paths.len(), 1);
                assert!(paths[0].dc_block);
                assert!(paths[0].agc);
                assert!(paths[0].pre_emphasis);
                assert!((paths[0].window - 1.25).abs() < 0.01);
                assert!((paths[0].phase_correction - 0.03).abs() < 0.001);
            }
            other => panic!("expected Afsk1200, got {:?}", other),
        }
    }

    #[test]
    fn afsk1200_path_defaults() {
        // A bare `path` with no properties should use all defaults.
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 48000
    modulation {
        afsk1200 {
            path
        }
    }
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        match &cfg.channels[0].modulations[0] {
            ModulationConfig::Afsk1200(paths) => {
                assert_eq!(paths.len(), 1);
                assert!(!paths[0].pre_emphasis);
                assert!(!paths[0].dc_block);
                assert!(!paths[0].agc);
                assert!((paths[0].window - 1.0).abs() < 0.01);
                assert!((paths[0].phase_correction - 0.07).abs() < 0.001);
            }
            other => panic!("expected Afsk1200, got {:?}", other),
        }
    }

    #[test]
    fn afsk1200_rejects_empty_paths_block() {
        // afsk1200 with children but no path nodes is an error.
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 48000
    modulation {
        afsk1200 {
        }
    }
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("path"), "should mention 'path': {}", msg);
    }

    #[test]
    fn afsk1200_rejects_bad_window() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 48000
    modulation {
        afsk1200 {
            path window=0.0
        }
    }
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("window"), "should mention 'window': {}", msg);
    }

    #[test]
    fn afsk1200_rejects_bad_phase_correction() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 48000
    modulation {
        afsk1200 {
            path phase_correction=-0.1
        }
    }
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("phase_correction"), "should mention 'phase_correction': {}", msg);
    }

    #[test]
    fn afsk1200_rejects_unknown_node() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 48000
    modulation {
        afsk1200 {
            paht phase_correction=0.07
        }
    }
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("paht"), "should mention typo 'paht': {}", msg);
    }
    #[test]
    fn a_channel_says_how_long_it_keys_up_before_and_after_a_frame() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    tx_delay "120ms"
    tx_tail "30ms"
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let ch = &DaemonConfig::parse(input).unwrap().channels[0];
        assert_eq!(ch.tx_delay, Some(Duration::from_millis(120)));
        assert_eq!(ch.tx_tail, Some(Duration::from_millis(30)));

        let quiet = &DaemonConfig::parse(MINIMAL).unwrap().channels[0];
        assert_eq!(quiet.tx_delay, None, "a channel that says nothing keeps the old flags");
        assert_eq!(quiet.tx_tail, None);
    }

    #[test]
    fn a_keying_time_that_is_no_time_is_refused() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    tx_delay "soon"
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let err = format!("{:#}", DaemonConfig::parse(input).unwrap_err());
        assert_eq!(
            err,
            "channel 'vhf': tx_delay = \"soon\": not a duration such as \"24h\" or \"90m\""
        );
    }

    #[test]
    fn dcd_hold_parsed_from_config() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    dcd_hold "50ms"
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let cfg = DaemonConfig::parse(input).unwrap();
        let ch = &cfg.channels[0];
        let hold = ch.dcd_hold.unwrap();
        assert_eq!(hold, Duration::from_millis(50));
    }

    #[test]
    fn dcd_hold_defaults_to_none() {
        let cfg = DaemonConfig::parse(MINIMAL).unwrap();
        assert!(cfg.channels[0].dcd_hold.is_none());
    }

    #[test]
    fn a_channel_says_how_it_contends_for_the_air() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    persist 127
    slot_time "50ms"
    full_duplex #true
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let ch = &DaemonConfig::parse(input).unwrap().channels[0];
        assert_eq!(
            ch.access,
            Access {
                persistence: Persistence(127),
                slot_time: SlotTime::new(Duration::from_millis(50)).unwrap(),
                duplex: Duplex::Full,
            }
        );
    }

    #[test]
    fn a_channel_that_says_nothing_contends_as_kiss_does() {
        let ch = &DaemonConfig::parse(MINIMAL).unwrap().channels[0];
        assert_eq!(ch.access, Access::default());
    }

    #[test]
    fn a_persistence_past_255_is_refused() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    persist 256
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let err = format!("{:#}", DaemonConfig::parse(input).unwrap_err());
        assert_eq!(err, "channel 'vhf': persist = \"256\": expected an integer from 0 to 255");
    }

    #[test]
    fn a_duplex_that_is_not_a_boolean_is_refused() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    full_duplex "yes"
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let err = format!("{:#}", DaemonConfig::parse(input).unwrap_err());
        assert_eq!(err, "channel 'vhf': full_duplex = \"yes\": expected #true or #false");
    }

    #[test]
    fn a_slot_time_that_is_no_time_is_refused() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    slot_time "soon"
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let err = format!("{:#}", DaemonConfig::parse(input).unwrap_err());
        assert_eq!(
            err,
            "channel 'vhf': slot_time = \"soon\": not a duration such as \"24h\" or \"90m\""
        );
    }

    #[test]
    fn dcd_hold_rejects_invalid() {
        let input = r#"
server {
    listen {
        unix "/run/timberwolf/modem.sock"
    }
}
channel "vhf" {
    device "hw:1,0"
    sample_rate 44100
    dcd_hold "banana"
    modulation { afsk1200 }
    framing "hdlc"
}
"#;
        let err = DaemonConfig::parse(input).unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("dcd_hold"), "error should mention dcd_hold: {}", msg);
    }

    mod properties {
        use proptest::prelude::*;

        use super::super::DaemonConfig;

        const EXAMPLE: &str = include_str!("../example.kdl");

        /// Generates the example configuration with one span replaced.  The
        /// replacement is drawn from KDL's punctuation and the
        /// configuration's own words, so that most of the results parse as
        /// KDL and reach the configuration checks.
        fn edited_example() -> impl Strategy<Value = String> {
            let piece = prop_oneof![
                Just("{".to_owned()),
                Just("}".to_owned()),
                Just("\"".to_owned()),
                Just(" ".to_owned()),
                Just("\n".to_owned()),
                Just("#true".to_owned()),
                Just("-1".to_owned()),
                Just("0".to_owned()),
                Just("4294967296".to_owned()),
                Just("1e309".to_owned()),
                Just("channel".to_owned()),
                Just("modulation".to_owned()),
                Just("framing".to_owned()),
                Just("\"il2p\"".to_owned()),
                "[a-z0-9-]{1,12}",
                any::<char>().prop_map(String::from),
            ];
            (0..=EXAMPLE.len(), 0..=64usize, prop::collection::vec(piece, 0..=8))
                .prop_map(|(start, removed, pieces)| example_with(start, removed, &pieces.concat()))
        }

        fn example_with(start: usize, removed: usize, replacement: &str) -> String {
            let start = (0..=start).rev().find(|&at| EXAMPLE.is_char_boundary(at)).unwrap();
            let end = ((start + removed).min(EXAMPLE.len())..=EXAMPLE.len())
                .find(|&at| EXAMPLE.is_char_boundary(at))
                .unwrap();
            format!("{}{replacement}{}", &EXAMPLE[..start], &EXAMPLE[end..])
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn any_text_is_a_configuration_with_a_channel_or_is_refused(
                text in prop_oneof![edited_example(), any::<String>()],
            ) {
                if let Ok(config) = DaemonConfig::parse(&text) {
                    prop_assert!(!config.channels.is_empty());
                }
            }
        }
    }
}

#[cfg(test)]
mod names {
    use super::Modulation;

    #[test]
    fn each_modulation_is_named_as_the_configuration_spells_it() {
        assert_eq!(
            [Modulation::Afsk1200, Modulation::G3ruh9600, Modulation::Qpsk, Modulation::Oqpsk]
                .map(|modulation| modulation.to_string()),
            ["afsk1200", "g3ruh9600", "qpsk", "oqpsk"]
        );
    }
}
