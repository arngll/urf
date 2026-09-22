// SPDX-License-Identifier: MIT

//! Parses a [`KdlDocument`] into a [`station::Config`].
//!
//! Each config section is handled by a dedicated struct and
//! corresponding parse function, that builds up that section's
//! configuration from a [`Default`] instance, overwriting fields
//! defined by the configuration file.
//!
//! Further, repeated nodes (that is, more than one with the same
//! name) are collected into a `Vec`; examples of such sections
//! include `forward_remote` and `spawn`.
//!
//! The configuration is in KDL format, and its allowable content
//! is defined in [`schema`](super::schema).  The schema module
//! exposes the [`validate`](super::schema::validate) function that
//! validates the file's contents at parse time, enforcing that the
//! configuration is valid.

use std::time::Duration;

use kdl::{KdlDocument, KdlNode, KdlValue};

use crate::types::config;
use crate::types::config::{
    AprsPathAlias, ChatLinkConfig, FbbFilterConfig, FilterResult, ForwardRemoteConfig, ForwardVia,
    IspConfig, LifetimeOverride, MailConfig, MqttConfig, Passcode, RelayConfig,
};
use crate::types::message;
use crate::types::netrom;
use crate::types::station;
use strum::VariantNames;

use crate::config::ConfigError;

// ---------------------------------------------------------------------------
// Field-setting macros
// ---------------------------------------------------------------------------

/// Set a `String` field from KDL if present.
macro_rules! set_str {
    ($doc:expr, $cfg:expr, $field:ident) => {
        if let Some(v) = kdl_str($doc, stringify!($field))? {
            $cfg.$field = v;
        }
    };
}

/// Set a `bool` field from KDL if present.
macro_rules! set_bool {
    ($doc:expr, $cfg:expr, $field:ident) => {
        if let Some(v) = kdl_bool($doc, stringify!($field))? {
            $cfg.$field = v;
        }
    };
}

/// Set a `u32` field from KDL if present.
macro_rules! set_u32 {
    ($doc:expr, $cfg:expr, $field:ident) => {
        if let Some(v) = kdl_u32($doc, stringify!($field))? {
            $cfg.$field = v;
        }
    };
}

/// Set a `usize` field from KDL if present.
macro_rules! set_usize {
    ($doc:expr, $cfg:expr, $field:ident) => {
        if let Some(v) = kdl_usize($doc, stringify!($field))? {
            $cfg.$field = v;
        }
    };
}

/// Set an `Option<station::Id>` field from KDL if present.
/// Set a `Vec<String>` field from KDL dash-children if present.
macro_rules! set_string_list {
    ($doc:expr, $cfg:expr, $field:ident) => {
        let v = kdl_string_list($doc, stringify!($field))?;
        if !v.is_empty() {
            $cfg.$field = v;
        }
    };
}

// ---------------------------------------------------------------------------
// KDL value extraction helpers
// ---------------------------------------------------------------------------

fn invalid(key: &str, value: impl std::fmt::Display, reason: impl Into<String>) -> ConfigError {
    ConfigError::InvalidValue {
        key: key.to_string(),
        value: value.to_string(),
        reason: reason.into(),
    }
}

fn shown(value: &KdlValue) -> String {
    match value {
        KdlValue::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Find a node by name in a KDL document.
fn kdl_node<'a>(doc: &'a KdlDocument, key: &str) -> Option<&'a KdlNode> {
    nodes_named(doc, key).next()
}

fn nodes_named<'a, 'b>(
    doc: &'a KdlDocument,
    name: &'b str,
) -> impl Iterator<Item = &'a KdlNode> + use<'a, 'b> {
    doc.nodes().iter().filter(move |n| n.name().value() == name)
}

fn kdl_value<'a>(doc: &'a KdlDocument, key: &str) -> Result<Option<&'a KdlValue>, ConfigError> {
    let Some(node) = kdl_node(doc, key) else { return Ok(None) };
    node.get(0).map(Some).ok_or_else(|| invalid(key, "", "expected a value"))
}

fn string_of(key: &str, value: &KdlValue) -> Result<String, ConfigError> {
    match value {
        KdlValue::String(s) => Ok(s.clone()),
        other => Err(invalid(key, shown(other), "expected a string")),
    }
}

/// Extract the first positional argument from a named node as a string.
fn kdl_str(doc: &KdlDocument, key: &str) -> Result<Option<String>, ConfigError> {
    kdl_value(doc, key)?.map(|v| string_of(key, v)).transpose()
}

/// Extract a boolean value from a named node.
fn kdl_bool(doc: &KdlDocument, key: &str) -> Result<Option<bool>, ConfigError> {
    match kdl_value(doc, key)? {
        None => Ok(None),
        Some(KdlValue::Bool(b)) => Ok(Some(*b)),
        Some(other) => Err(invalid(key, shown(other), "expected #true or #false")),
    }
}

fn integer_of(key: &str, value: &KdlValue) -> Result<i128, ConfigError> {
    match value {
        KdlValue::Integer(n) => Ok(*n),
        other => Err(invalid(key, shown(other), "expected an integer")),
    }
}

/// Extract the first positional argument as an i128 integer.
fn kdl_integer(doc: &KdlDocument, key: &str) -> Result<Option<i128>, ConfigError> {
    kdl_value(doc, key)?.map(|v| integer_of(key, v)).transpose()
}

fn ranged<T: TryFrom<i128>>(key: &str, n: i128, lo: i128, hi: i128) -> Result<T, ConfigError> {
    T::try_from(n)
        .ok()
        .filter(|_| (lo..=hi).contains(&n))
        .ok_or_else(|| invalid(key, n, format!("expected an integer from {lo} to {hi}")))
}

fn kdl_u8(doc: &KdlDocument, key: &str) -> Result<Option<u8>, ConfigError> {
    kdl_integer(doc, key)?.map(|n| ranged(key, n, 0, u8::MAX.into())).transpose()
}

fn kdl_u16(doc: &KdlDocument, key: &str) -> Result<Option<u16>, ConfigError> {
    kdl_integer(doc, key)?.map(|n| ranged(key, n, 0, u16::MAX.into())).transpose()
}

fn kdl_u32(doc: &KdlDocument, key: &str) -> Result<Option<u32>, ConfigError> {
    kdl_integer(doc, key)?.map(|n| ranged(key, n, 0, u32::MAX.into())).transpose()
}

fn kdl_u64(doc: &KdlDocument, key: &str) -> Result<Option<u64>, ConfigError> {
    kdl_integer(doc, key)?.map(|n| ranged(key, n, 0, u64::MAX.into())).transpose()
}

fn kdl_usize(doc: &KdlDocument, key: &str) -> Result<Option<usize>, ConfigError> {
    kdl_integer(doc, key)?.map(|n| ranged(key, n, 0, usize::MAX as i128)).transpose()
}

/// Extract a `char` from a named node.
fn kdl_char(doc: &KdlDocument, key: &str) -> Result<Option<char>, ConfigError> {
    let Some(s) = kdl_str(doc, key)? else { return Ok(None) };
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok(Some(c)),
        _ => Err(invalid(key, s, "expected a single character")),
    }
}

/// Get the children document of a named node.
fn kdl_children<'a>(doc: &'a KdlDocument, key: &str) -> Option<&'a KdlDocument> {
    kdl_node(doc, key)?.children()
}

fn station_id_of(key: &str, s: &str) -> Result<station::Id, ConfigError> {
    station::Id::parse(s).map_err(|e| invalid(key, s, format!("not a callsign: {e}")))
}

/// Parse a `station::Id` from a string-valued node.
fn kdl_station_id(doc: &KdlDocument, key: &str) -> Result<Option<station::Id>, ConfigError> {
    kdl_str(doc, key)?.map(|s| station_id_of(key, &s)).transpose()
}

fn dash_items<'a>(doc: &'a KdlDocument, key: &str) -> impl Iterator<Item = &'a KdlNode> {
    kdl_children(doc, key).map(|c| nodes_named(c, "-")).into_iter().flatten()
}

/// Extract a list of strings from dash-children of a named node.
///
/// Handles the KDL pattern: `field { - "a"; - "b" }`.
fn kdl_string_list(doc: &KdlDocument, key: &str) -> Result<Vec<String>, ConfigError> {
    dash_items(doc, key)
        .map(|n| {
            let value = n.get(0).ok_or_else(|| invalid(key, "", "expected a value"))?;
            string_of(key, value)
        })
        .collect()
}

/// Collect repeated singular-named nodes into a `Vec<T>`.
///
/// For example, `port { … }` `port { … }` → `Vec<PortConfig>`.
fn kdl_collect_singular<T, F>(
    doc: &KdlDocument,
    singular_name: &str,
    parser: F,
) -> Result<Vec<T>, ConfigError>
where
    F: Fn(&KdlDocument) -> Result<T, ConfigError>,
{
    nodes_named(doc, singular_name).filter_map(|n| n.children().map(&parser)).collect()
}

/// Parse a `Duration` from a KDL node.
///
/// Accepts three formats:
/// - Human-readable string: `field "2h30m"` → `Duration::from_secs(9000)`
///   Supports days (`d`), hours (`h`), minutes (`m`), seconds (`s`), and ISO 8601 (`PT...`).
/// - Integer seconds: `field 10` → `Duration::from_secs(10)`
/// - Block: `field { secs 10 nanos 0 }` → `Duration::new(10, 0)`
fn kdl_duration(doc: &KdlDocument, key: &str) -> Result<Option<Duration>, ConfigError> {
    let Some(node) = kdl_node(doc, key) else { return Ok(None) };
    if let Some(children) = node.children() {
        let secs = kdl_u64(children, "secs")?.unwrap_or(0);
        let nanos = kdl_u32(children, "nanos")?.unwrap_or(0);
        return Ok(Some(Duration::new(secs, nanos)));
    }
    let value = node.get(0).ok_or_else(|| invalid(key, "", "expected a duration"))?;
    match value {
        KdlValue::String(s) => duration_of(key, s).map(Some),
        KdlValue::Integer(n) => {
            ranged::<u64>(key, *n, 0, u64::MAX.into()).map(|secs| Some(Duration::from_secs(secs)))
        }
        other => Err(invalid(key, shown(other), "expected a duration")),
    }
}

fn duration_of(key: &str, s: &str) -> Result<Duration, ConfigError> {
    let not_a_duration = || invalid(key, s, "not a duration such as \"24h\" or \"90m\"");
    let span = s.parse::<jiff::Span>().map_err(|_| not_a_duration())?;
    span.to_duration(jiff::SpanRelativeTo::days_are_24_hours())
        .map_err(|_| not_a_duration())?
        .try_into()
        .map_err(|_| not_a_duration())
}

fn node_u16_args(node: &KdlNode, key: &str) -> Result<Vec<u16>, ConfigError> {
    node.entries()
        .iter()
        .filter(|e| e.name().is_none())
        .map(|e| integer_of(key, e.value()).and_then(|n| ranged(key, n, 0, u16::MAX.into())))
        .collect()
}

fn addresses(doc: &KdlDocument) -> impl Iterator<Item = (&str, &KdlNode)> {
    nodes_named(doc, "address")
        .map(|node| (node.get(0).and_then(KdlValue::as_string).unwrap_or_default(), node))
}

fn parse_tcp_bindings(
    doc: &KdlDocument,
) -> Result<Option<config::services::Bindings>, ConfigError> {
    let bindings = addresses(doc)
        .filter(|(kind, _)| *kind == "tcp")
        .map(|(_, node)| parse_tcp_binding_node(node))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(config::services::Bindings::new(bindings))
}

// ---------------------------------------------------------------------------
// Complex type parsers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Per-struct parsers
// ---------------------------------------------------------------------------

fn parse_station_stanza(doc: &KdlDocument) -> Result<config::StationConfig, ConfigError> {
    let mut cfg = config::StationConfig {
        position: parse_position(doc)?,
        ..config::StationConfig::new(
            kdl_station_id(doc, "id")?
                .ok_or_else(|| ConfigError::Missing("station.id".to_string()))?,
        )
    };
    set_str!(doc, cfg, ctext);
    set_str!(doc, cfg, info);
    set_str!(doc, cfg, locator);
    Ok(cfg)
}

fn parse_chat_config(doc: &KdlDocument) -> Result<config::ChatConfig, ConfigError> {
    let mut cfg = config::ChatConfig {
        address: parse_address_block(doc)?,
        links: kdl_collect_singular(doc, "link", parse_chat_link_config)?,
        ..Default::default()
    };
    set_str!(doc, cfg, welcome);
    Ok(cfg)
}

fn parse_convers_config(doc: &KdlDocument) -> Result<config::ConversConfig, ConfigError> {
    let mut channels = std::collections::BTreeMap::new();
    for node in nodes_named(doc, "channel") {
        let mut values = node.entries().iter().filter(|e| e.name().is_none());
        let name = values
            .next()
            .ok_or_else(|| ConfigError::Missing("services.convers.channel".to_string()))?;
        let name = string_of("convers channel", name.value())?.to_ascii_lowercase();
        let number = values
            .next()
            .and_then(|e| e.value().as_integer())
            .ok_or_else(|| ConfigError::Missing(format!("a number for channel {name}")))?;
        let number = u32::try_from(number)
            .map_err(|e| invalid("convers channel", number.to_string(), e.to_string()))?;
        channels.insert(name, number);
    }
    let mut links = Vec::new();
    for node in nodes_named(doc, "link") {
        for entry in node.entries().iter().filter(|e| e.name().is_none()) {
            let text = string_of("convers link", entry.value())?;
            links.push(
                station::Id::parse(&text)
                    .map_err(|e| invalid("convers link", &text, e.to_string()))?,
            );
        }
    }
    Ok(config::ConversConfig {
        address: parse_address_block(doc)?,
        host: kdl_str(doc, "host")?,
        channels,
        links,
    })
}

fn parse_telemetry_config(doc: &KdlDocument) -> Result<config::TelemetryConfig, ConfigError> {
    let mut cfg = config::TelemetryConfig {
        otlp_endpoint: kdl_str(doc, "otlp_endpoint")?,
        service_name: kdl_str(doc, "service_name")?,
        ..Default::default()
    };
    set_str!(doc, cfg, log_filter);
    Ok(cfg)
}

fn parse_tls_config(doc: &KdlDocument) -> Result<Option<config::Tls>, ConfigError> {
    let cert = kdl_str(doc, "cert_path")?;
    let key = kdl_str(doc, "key_path")?;
    let auto = kdl_bool(doc, "auto_cert")?.unwrap_or(false);
    match (cert, key, auto) {
        (Some(cert), Some(key), false) => {
            Ok(Some(config::Tls::Pem { cert: cert.into(), key: key.into() }))
        }
        (None, None, true) => Ok(Some(config::Tls::SelfSigned)),
        (None, None, false) => Ok(None),
        (Some(_), None, _) => Err(ConfigError::Missing("tls.key_path".to_string())),
        (None, Some(_), _) => Err(ConfigError::Missing("tls.cert_path".to_string())),
        (Some(_), Some(_), true) => Err(ConfigError::InvalidValue {
            key: "tls.auto_cert".to_string(),
            value: "#true".to_string(),
            reason: "cert_path and key_path already name a certificate".to_string(),
        }),
    }
}

fn parse_aprs_config(
    doc: &KdlDocument,
    position: Option<config::Position>,
) -> Result<config::AprsStationConfig, ConfigError> {
    let id = kdl_station_id(doc, "id")?
        .ok_or_else(|| ConfigError::Missing("services.aprs.id".to_string()))?;
    let ports = positional_values(doc, "ports")
        .map(|value| string_of("ports", value))
        .collect::<Result<Vec<_>, _>>()?;
    let beacon = match kdl_children(doc, "beacon") {
        None => None,
        Some(d) => {
            let position =
                position.ok_or_else(|| ConfigError::Missing("station.position".to_string()))?;
            let mut beacon = config::AprsBeacon::new(position);
            if let Some(interval) = kdl_duration(d, "interval")? {
                if interval.is_zero() {
                    return Err(invalid(
                        "beacon interval",
                        "0",
                        "an interval of zero never comes round: leave the beacon block out \
                         to send no beacon",
                    ));
                }
                beacon.interval = interval;
            }
            if kdl_node(d, "path").is_some() {
                beacon.path = positional_strings(d, "path")?;
            }
            if let Some(node) = kdl_node(d, "symbol") {
                let table = node.get(0).map(symbol_char).transpose()?;
                let code = node.get(1).map(symbol_char).transpose()?;
                if let (Some(table), Some(code)) = (table, code) {
                    beacon.symbol = config::Symbol::new(table, code);
                }
            }
            if let Some(phg) = kdl_str(d, "phg")? {
                beacon.phg = phg;
            }
            if let Some(status) = kdl_str(d, "status")? {
                beacon.status = status;
            }
            Some(beacon)
        }
    };
    let igate = match kdl_children(doc, "igate") {
        None => None,
        Some(d) => {
            let (host, port) = parse_peer(d, "services.aprs.igate.address")?;
            Some(config::AprsIgate {
                host,
                port,
                passcode: kdl_u16(d, "passcode")?
                    .map(|code| {
                        let passcode = Passcode::new(code);
                        if crate::aprs::config::validate_passcode(&id.to_string(), passcode) {
                            Ok(passcode)
                        } else {
                            Err(invalid(
                                "igate passcode",
                                code,
                                format!("not the passcode for {id}"),
                            ))
                        }
                    })
                    .transpose()?,
                filter: kdl_str(d, "filter")?.unwrap_or_default(),
                path: positional_strings(d, "path")?,
            })
        }
    };
    let mut digipeat = config::AprsDigipeat::default();
    if let Some(d) = kdl_children(doc, "digipeat") {
        for node in d.nodes() {
            let name = node.name().value();
            let aliases = match name {
                "trace" => &mut digipeat.trace,
                "flood" => &mut digipeat.flood,
                _ => continue,
            };
            let call = node
                .get(0)
                .ok_or_else(|| invalid(name, "", "expected an alias"))
                .and_then(|value| string_of(name, value))?;
            let key = format!("{name} hops");
            let hops = node
                .get("hops")
                .ok_or_else(|| ConfigError::Missing(format!("hops= on {name} \"{call}\"")))
                .and_then(|value| {
                    ranged::<u8>(&key, integer_of(&key, value)?, 0, u8::MAX.into())
                })?;
            aliases.push(AprsPathAlias { call, hops });
        }
    }
    Ok(config::AprsStationConfig {
        id,
        dest: kdl_str(doc, "dest")?.unwrap_or_else(|| "APBPQR".to_string()),
        ports,
        rx_only: kdl_bool(doc, "rx_only")?.unwrap_or(false),
        max_stations: kdl_usize(doc, "max_stations")?.unwrap_or(5000),
        icon_file: kdl_str(doc, "icon_file")?,
        beacon,
        igate,
        digipeat,
    })
}

fn symbol_char(value: &KdlValue) -> Result<u8, ConfigError> {
    let text = string_of("symbol", value)?;
    match text.as_bytes() {
        [one] => Ok(*one),
        _ => Err(invalid("symbol", text, "expected one character")),
    }
}

fn positional_values<'a>(doc: &'a KdlDocument, key: &str) -> impl Iterator<Item = &'a KdlValue> {
    kdl_node(doc, key)
        .map(|node| node.entries().iter().filter(|e| e.name().is_none()).map(|e| e.value()))
        .into_iter()
        .flatten()
}

fn positional_strings(doc: &KdlDocument, key: &str) -> Result<Vec<String>, ConfigError> {
    positional_values(doc, key).map(|value| string_of(key, value)).collect()
}

fn parse_position(doc: &KdlDocument) -> Result<Option<config::Position>, ConfigError> {
    let Some(node) = kdl_node(doc, "position") else { return Ok(None) };
    let mut numbers =
        node.entries().iter().filter(|e| e.name().is_none()).map(|e| match e.value() {
            KdlValue::Float(f) => Ok(*f),
            KdlValue::Integer(n) => Ok(*n as f64),
            other => Err(invalid("position", shown(other), "expected a number")),
        });
    match (numbers.next().transpose()?, numbers.next().transpose()?) {
        (Some(lat), Some(lon)) => Ok(Some(config::Position::new(lat, lon))),
        _ => Err(invalid("position", "", "expected a latitude and a longitude")),
    }
}

fn parse_mail_config(doc: &KdlDocument) -> Result<MailConfig, ConfigError> {
    let listener = |name: &str| -> Result<Option<config::services::Bindings>, ConfigError> {
        match kdl_children(doc, name) {
            Some(d) => parse_tcp_bindings(d),
            None => Ok(None),
        }
    };
    let mut cfg = MailConfig {
        otp_keyphrase: kdl_str(doc, "otp_keyphrase")?,
        operator: kdl_station_id(doc, "operator")?,
        lifetime_from: parse_lifetime_override_list(doc, "lifetime_from")?,
        lifetime_to: parse_lifetime_override_list(doc, "lifetime_to")?,
        lifetime_at: parse_lifetime_override_list(doc, "lifetime_at")?,
        forward_remotes: kdl_collect_singular(doc, "forward_remote", parse_forward_remote_config)?,
        filters: kdl_children(doc, "filters")
            .map(parse_mail_filter_config)
            .transpose()?
            .unwrap_or_default(),
        autofwd: kdl_children(doc, "autofwd")
            .map(parse_autofwd_config)
            .transpose()?
            .unwrap_or_default(),
        address: parse_address_block(doc)?,
        smtp: listener("smtp")?.map(|tcp| config::SmtpConfig { tcp }),
        pop3: listener("pop3")?.map(|tcp| config::Pop3Config { tcp }),
        nntp: listener("nntp")?.map(|tcp| config::NntpConfig { tcp }),
        imap: listener("imap")?.map(|tcp| config::ImapConfig { tcp }),
        ..Default::default()
    };
    if let Some(dir) = kdl_str(doc, "data_dir")? {
        cfg.data_dir = dir.into();
    }
    set_bool!(doc, cfg, wp_enabled);
    set_bool!(doc, cfg, srp);
    set_u32!(doc, cfg, personal_lifetime_days);
    set_u32!(doc, cfg, bulletin_lifetime_days);
    set_u32!(doc, cfg, traffic_lifetime_days);
    set_u32!(doc, cfg, bid_lifetime_days);
    if let Some(node) = kdl_node(doc, "maint") {
        let mut maint = config::MaintConfig::default();
        if let Some(children) = node.children() {
            if let Some(interval) = kdl_duration(children, "interval")? {
                if interval.is_zero() {
                    return Err(invalid(
                        "interval",
                        "0",
                        "an interval of zero never comes round: leave the maint block out \
                         to run no maintenance",
                    ));
                }
                maint.interval = interval;
            }
            if let Some(days) = kdl_u32(children, "packet_log_days")? {
                if days == 0 {
                    return Err(invalid(
                        "packet_log_days",
                        "0",
                        "packet logs are kept a whole number of days: leave the key out \
                         to keep them all",
                    ));
                }
                maint.packet_log_days = Some(days);
            }
        }
        cfg.maint = Some(maint);
    }
    if let Some(d) = kdl_children(doc, "beacon") {
        let every = kdl_duration(d, "every")?
            .ok_or_else(|| ConfigError::Missing("services.bbs.beacon.every".to_string()))?;
        if every.is_zero() {
            return Err(invalid(
                "beacon every",
                "0",
                "an interval of zero never comes round: leave the beacon block out \
                 to send no beacon",
            ));
        }
        cfg.beacon = Some(config::MailBeaconConfig {
            every,
            ports: match kdl_node(d, "port") {
                Some(_) => positional_strings(d, "port")?,
                None => Vec::new(),
            },
            headers: kdl_bool(d, "headers")?.unwrap_or(true),
            mail_for: kdl_bool(d, "mail_for")?.unwrap_or(true),
        });
    }
    set_str!(doc, cfg, hierarchical_address);
    set_bool!(doc, cfg, four_char_continents);
    set_bool!(doc, cfg, forward_personal_to_many);
    set_bool!(doc, cfg, sys_messages_to_sysop);
    if let Some(ftp_doc) = kdl_children(doc, "ftp")
        && let Some(tcp) = parse_tcp_bindings(ftp_doc)?
    {
        let passive_ports = match kdl_node(ftp_doc, "passive_ports") {
            Some(n) => match node_u16_args(n, "passive_ports")?.as_slice() {
                [lo, hi] => (*lo, *hi),
                _ => return Err(invalid("passive_ports", "", "expected a low and a high port")),
            },
            None => config::FtpConfig::default_passive_ports(),
        };
        cfg.ftp = Some(config::FtpConfig { tcp, passive_ports });
    }
    if let Some(d) = kdl_children(doc, "abtp") {
        cfg.abtp = Some(config::services::AbtpService { address: parse_address_block(d)? });
    }
    Ok(cfg)
}

fn parse_mail_filter_config(doc: &KdlDocument) -> Result<config::MailFilterConfig, ConfigError> {
    let mut cfg = config::MailFilterConfig {
        fbb_filters: kdl_collect_singular(doc, "fbb_filter", parse_fbb_filter_config)?,
        ..Default::default()
    };
    set_string_list!(doc, cfg, rej_from);
    set_string_list!(doc, cfg, rej_to);
    set_string_list!(doc, cfg, rej_at);
    set_string_list!(doc, cfg, rej_bid);
    set_string_list!(doc, cfg, hold_from);
    set_string_list!(doc, cfg, hold_to);
    set_string_list!(doc, cfg, hold_at);
    set_string_list!(doc, cfg, hold_bid);
    set_string_list!(doc, cfg, bad_words);
    set_bool!(doc, cfg, filter_wp_bulls);
    set_bool!(doc, cfg, dont_check_from_call);
    set_bool!(doc, cfg, refuse_bulls);
    Ok(cfg)
}

fn parse_autofwd_config(doc: &KdlDocument) -> Result<config::AutofwdConfig, ConfigError> {
    let mut cfg = config::AutofwdConfig::default();
    set_bool!(doc, cfg, enabled);
    if let Some(interval) = kdl_duration(doc, "reselect_interval")? {
        cfg.reselect_interval = interval;
    }
    Ok(cfg)
}

// ---------------------------------------------------------------------------
// Array-element parsers
// ---------------------------------------------------------------------------

/// Parse a `spawn "NAME" { command "prog" "arg"; address ... }` node.
fn service_name(node: &KdlNode, kind: &str) -> Result<config::services::Name, ConfigError> {
    let text = node.get(0).and_then(KdlValue::as_string).unwrap_or_default();
    config::services::Name::parse(text).map_err(|e| invalid(kind, text, e.to_string()))
}

fn parse_spawn_service(
    name: config::services::Name,
    doc: &KdlDocument,
) -> Result<config::services::SpawnServiceConfig, ConfigError> {
    let (program, args) = parse_command_node(name.as_str(), doc)?;
    let program = config::services::Program::parse(program)
        .map_err(|e| invalid(&format!("command in spawn \"{name}\""), "", e.to_string()))?;
    Ok(config::services::SpawnServiceConfig {
        name,
        program,
        args,
        address: parse_address_block(doc)?,
    })
}

fn parse_gateway_service(
    name: config::services::Name,
    doc: &KdlDocument,
) -> Result<config::services::GatewayServiceConfig, ConfigError> {
    use config::services::GatewayCall;
    let node = kdl_node(doc, "call")
        .ok_or_else(|| ConfigError::Missing(format!("services > gateway \"{name}\" > call")))?;
    let positional: Vec<&str> = node
        .entries()
        .iter()
        .filter(|e| e.name().is_none())
        .filter_map(|e| e.value().as_string())
        .collect();
    let callsign = |text: &str| {
        station::Id::parse(&text.to_ascii_uppercase())
            .map_err(|e| invalid("gateway call", text, e.to_string()))
    };
    let call = match positional.as_slice() {
        ["ax25", dst] => {
            let port = node
                .get("port")
                .and_then(KdlValue::as_string)
                .ok_or_else(|| invalid("gateway call ax25", *dst, "needs port=\"name\""))?
                .to_owned();
            let via = match node.get("via").and_then(KdlValue::as_string) {
                Some(list) => {
                    list.split(',').map(|digi| callsign(digi.trim())).collect::<Result<_, _>>()?
                }
                None => Vec::new(),
            };
            GatewayCall::Ax25 { port, dst: callsign(dst)?, via }
        }
        ["netrom", dst] => GatewayCall::Netrom { dst: callsign(dst)? },
        _ => {
            return Err(ConfigError::Missing(format!("services > gateway \"{name}\" > call")));
        }
    };
    Ok(config::services::GatewayServiceConfig { name, call, address: parse_address_block(doc)? })
}

/// Parse `command "program" "arg1" "arg2"` — first positional arg is the
/// program, the rest are arguments.
fn parse_command_node(
    name: &str,
    doc: &KdlDocument,
) -> Result<(std::path::PathBuf, Vec<std::ffi::OsString>), ConfigError> {
    let Some(node) = kdl_node(doc, "command") else {
        return Err(ConfigError::Missing(format!("command in spawn \"{name}\"")));
    };
    let mut args = node
        .entries()
        .iter()
        .filter(|e| e.name().is_none())
        .map(|e| string_of("command", e.value()))
        .collect::<Result<Vec<String>, _>>()?
        .into_iter();
    let Some(program) = args.next() else {
        return Err(ConfigError::Missing(format!("a program after command in spawn \"{name}\"")));
    };
    Ok((program.into(), args.map(std::ffi::OsString::from).collect()))
}

fn session_interface(
    doc: &KdlDocument,
    section: &str,
) -> Result<config::tnc::Address, ConfigError> {
    let (kind, node) =
        addresses(doc).next().ok_or_else(|| ConfigError::Missing(format!("{section}.address")))?;
    let value = node.get(1).and_then(KdlValue::as_string).unwrap_or_default();
    match kind {
        "unix" => Ok(config::tnc::Address::Unix(value.into())),
        _ => config::tnc::Address::parse(value).map_err(|e| ConfigError::InvalidValue {
            key: "address url".to_string(),
            value: value.to_string(),
            reason: format!("not a gRPC endpoint: {e}"),
        }),
    }
}

pub(crate) fn parse_ttylinkd_config(
    doc: &KdlDocument,
) -> Result<config::ttylinkd::Config, ConfigError> {
    let daemon =
        kdl_children(doc, "daemon").ok_or_else(|| ConfigError::Missing("daemon".into()))?;
    let daemon = session_interface(daemon, "daemon")?;
    let talk = kdl_children(doc, "talk").ok_or_else(|| ConfigError::Missing("talk".into()))?;
    let answering = parse_address_block(talk)?;
    if answering.is_empty() {
        return Err(ConfigError::Missing("talk.address".into()));
    }
    if !answering.iter().any(|a| matches!(a, config::services::Address::Ax25 { .. })) {
        return Err(invalid(
            "talk.address",
            "netrom",
            "an alias advertises a station, so name an ax25 address too",
        ));
    }
    let operator = kdl_children(talk, "operator")
        .ok_or_else(|| ConfigError::Missing("talk.operator".into()))?;
    let (_, node) = addresses(operator)
        .find(|(kind, _)| *kind == "tcp")
        .ok_or_else(|| ConfigError::Missing("talk.operator.address".into()))?;
    let address = parse_tcp_binding_node(node)?.addr;
    let callsigns = nodes_named(operator, "callsign")
        .map(|node| {
            let value = node
                .get(0)
                .ok_or_else(|| invalid("talk.operator.callsign", "", "expected a value"))?;
            let text = string_of("talk.operator.callsign", value)?;
            station::Callsign::new(&text)
                .map_err(|e| invalid("talk.operator.callsign", &text, e.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if callsigns.is_empty() {
        return Err(ConfigError::Missing("talk.operator.callsign".into()));
    }
    let identity = kdl_str(operator, "identity")?
        .map(std::path::PathBuf::from)
        .ok_or_else(|| ConfigError::Missing("talk.operator.identity".into()))?;
    let operator = config::ttylinkd::Operator { address, callsigns, identity };
    let at_once = match kdl_usize(talk, "at_once")? {
        None => std::num::NonZeroUsize::MIN,
        Some(n) => std::num::NonZeroUsize::new(n).ok_or_else(|| {
            invalid("talk.at_once", n, "how many conversations at once, so at least one")
        })?,
    };
    let text = |key: &str, fallback: &str| -> Result<String, ConfigError> {
        Ok(kdl_str(talk, key)?.unwrap_or_else(|| fallback.to_owned()))
    };
    Ok(config::ttylinkd::Config {
        daemon,
        talk: config::ttylinkd::Talk {
            addresses: answering,
            operator,
            at_once,
            busy: text("busy", "The operator is busy.  Please leave mail.")?,
            away: text("away", "Nobody is at the keyboard.  Please leave mail.")?,
            offer: text("offer", "*** call from")?,
        },
    })
}

fn parse_address_block(doc: &KdlDocument) -> Result<Vec<config::services::Address>, ConfigError> {
    let mut addrs = Vec::new();
    for (kind, node) in addresses(doc) {
        let first = node.get(1).and_then(KdlValue::as_string).unwrap_or_default();
        match kind {
            "tcp" => {
                addrs.push(config::services::Address::Tcp(parse_tcp_binding_node(node)?));
            }
            "ax25" => {
                let id = station::Id::parse(first)
                    .map_err(|e| invalid("address ax25", first, e.to_string()))?;
                let ports = match node.get("ports").and_then(KdlValue::as_string) {
                    None => config::services::Ports::Every,
                    Some(list) => {
                        let named: Vec<String> = list
                            .split(',')
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                            .map(str::to_owned)
                            .collect();
                        if named.is_empty() {
                            return Err(invalid(
                                &format!("address ax25 {id} ports"),
                                list,
                                "ports are named, separated by commas",
                            ));
                        }
                        config::services::Ports::Only(named)
                    }
                };
                addrs.push(config::services::Address::Ax25 { id, ports });
            }
            "netrom" => {
                let alias = netrom::Alias::parse(first)
                    .map_err(|e| invalid("address netrom", first, e.to_string()))?;
                let quality =
                    node.get("quality").and_then(KdlValue::as_integer).ok_or_else(|| {
                        invalid("address netrom", alias.to_string(), "needs quality=N (1-255)")
                    })?;
                let quality =
                    u8::try_from(quality).ok().and_then(netrom::routing::Quality::new).ok_or_else(
                        || invalid("address netrom quality", quality.to_string(), "must be 1-255"),
                    )?;
                addrs.push(config::services::Address::Netrom { alias, quality });
            }
            _ => {}
        }
    }
    Ok(addrs)
}

fn parse_heard(doc: &KdlDocument) -> Result<config::services::HeardConfig, ConfigError> {
    let fallback = config::services::HeardConfig::default();
    let keep = match kdl_usize(doc, "keep")? {
        None => fallback.keep,
        Some(0) => return Err(invalid("heard keep", 0, "expected a count of one or more")),
        Some(keep) => keep,
    };
    let every = match kdl_str(doc, "every")? {
        None => fallback.every,
        Some(s) => duration_of("heard every", &s)?,
    };
    Ok(config::services::HeardConfig { keep, every })
}

fn parse_beacons(doc: &KdlDocument) -> Result<Vec<config::services::BeaconConfig>, ConfigError> {
    let mut beacons = Vec::new();
    for node in nodes_named(doc, "beacon") {
        let text = node
            .get(0)
            .and_then(KdlValue::as_string)
            .ok_or_else(|| ConfigError::Missing("beacon text".into()))?
            .to_owned();
        let named = |key: &str| node.get(key).and_then(|v| v.as_string()).map(str::to_owned);
        let call = |key: &str| -> Result<Option<station::Id>, ConfigError> {
            named(key)
                .map(|s| {
                    station::Id::parse(&s)
                        .map_err(|e| invalid(&format!("beacon {key}"), s, e.to_string()))
                })
                .transpose()
        };
        let to = call("to")?.ok_or_else(|| ConfigError::Missing("beacon to".into()))?;
        let via = match named("via") {
            Some(path) => path
                .split(',')
                .map(|hop| {
                    station::Id::parse(hop.trim())
                        .map_err(|e| invalid("beacon via", hop, e.to_string()))
                })
                .collect::<Result<_, _>>()?,
            None => Vec::new(),
        };
        let ports: Vec<String> = match named("port") {
            Some(named) => named.split(',').map(|p| p.trim().to_owned()).collect(),
            None => Vec::new(),
        };
        let every = named("every")
            .ok_or_else(|| ConfigError::Missing("beacon every".into()))
            .and_then(|s| duration_of("beacon every", &s))?;
        beacons.push(config::services::BeaconConfig {
            name: named("name").unwrap_or_else(|| to.to_string()),
            from: call("from")?,
            to,
            via,
            ports,
            every,
            text,
        });
    }
    Ok(beacons)
}

/// Parse an `address tcp "host" port` node into a [`TcpBinding`].
fn parse_tcp_binding_node(node: &KdlNode) -> Result<config::services::TcpBinding, ConfigError> {
    let host = match node.get(1) {
        Some(KdlValue::String(s)) => s.as_str(),
        Some(other) => return Err(invalid("address tcp", shown(other), "expected a host")),
        None => return Err(invalid("address tcp", "", "expected a host and a port")),
    };
    let port = match node.get(2) {
        Some(value) => {
            ranged::<u16>("address tcp", integer_of("address tcp", value)?, 0, u16::MAX.into())?
        }
        None => return Err(invalid("address tcp", host, "expected a host and a port")),
    };
    let ip: std::net::IpAddr = if host == "*" {
        std::net::Ipv6Addr::UNSPECIFIED.into()
    } else {
        host.parse().map_err(|_| invalid("address tcp", host, "expected an IP address or *"))?
    };
    let addr = std::net::SocketAddr::new(ip, port);
    let tls = match node.children().and_then(|c| kdl_children(c, "tls")) {
        Some(tls_doc) => {
            let cert = kdl_str(tls_doc, "cert")?
                .ok_or_else(|| ConfigError::Missing("tls.cert".to_string()))?;
            let key = kdl_str(tls_doc, "key")?
                .ok_or_else(|| ConfigError::Missing("tls.key".to_string()))?;
            Some(config::services::TlsConfig { cert: cert.into(), key: key.into() })
        }
        None => None,
    };
    Ok(config::services::TcpBinding { addr, tls })
}

fn parse_chat_link_config(doc: &KdlDocument) -> Result<ChatLinkConfig, ConfigError> {
    let remote = kdl_station_id(doc, "remote")?
        .ok_or_else(|| ConfigError::Missing("link.remote".to_string()))?;
    let alias = kdl_str(doc, "alias")?.unwrap_or_default();
    Ok(ChatLinkConfig { remote, alias })
}

/// `ax25 port="name"` beside a partner's callsign, with `via="A,B"` for
/// digipeaters.  Absent, the partner is reached by NET/ROM.
fn parse_forward_via(doc: &KdlDocument) -> Result<ForwardVia, ConfigError> {
    let Some(node) = doc.get("ax25") else {
        return Ok(ForwardVia::Netrom);
    };
    let port = match node.get("port") {
        None => return Err(ConfigError::Missing("forward remote ax25 port".to_string())),
        Some(value) => string_of("ax25 port", value)?,
    };
    let via = match node.get("via") {
        None => Vec::new(),
        Some(value) => string_of("ax25 via", value)?
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|call| station_id_of("ax25 via", call))
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok(ForwardVia::Ax25 { port, via })
}

fn parse_abtp_partner(doc: &KdlDocument) -> Result<Option<config::AbtpPartner>, ConfigError> {
    let Some(node) = kdl_node(doc, "abtp") else {
        return Ok(None);
    };
    let named = |name: &str| node.get(name).and_then(KdlValue::as_string);
    let invalid = |key: &str, value: &str, reason: String| ConfigError::InvalidValue {
        key: key.to_string(),
        value: value.to_string(),
        reason,
    };
    let password = match named("password") {
        Some(password) => crate::types::abtp::Password::new(password)
            .map_err(|e| invalid("forward_remote > abtp password", password, e.to_string()))?,
        None => {
            let id = kdl_str(doc, "id")?.unwrap_or_default();
            return Err(invalid(
                "forward_remote > abtp",
                &id,
                "an abtp block names the password".into(),
            ));
        }
    };
    let id = match named("id") {
        Some(call) => Some(
            station::Id::parse(call)
                .map_err(|e| invalid("forward_remote > abtp id", call, e.to_string()))?,
        ),
        None => None,
    };
    Ok(Some(config::AbtpPartner { password, id }))
}

fn parse_forward_remote_config(doc: &KdlDocument) -> Result<ForwardRemoteConfig, ConfigError> {
    let id = kdl_station_id(doc, "id")?
        .ok_or_else(|| ConfigError::Missing("forward_remote.id".to_string()))?;
    let mut cfg = ForwardRemoteConfig {
        via: parse_forward_via(doc)?,
        abtp: parse_abtp_partner(doc)?,
        ..ForwardRemoteConfig::new(id)
    };
    set_bool!(doc, cfg, enabled);
    set_string_list!(doc, cfg, to_calls);
    set_string_list!(doc, cfg, at_calls);
    set_string_list!(doc, cfg, ha_patterns);
    set_string_list!(doc, cfg, ha_patterns_personal);
    if let Some(interval) = kdl_duration(doc, "fwd_interval")? {
        cfg.fwd_interval = (!interval.is_zero()).then_some(interval);
    }
    if let Some(interval) = kdl_duration(doc, "rev_fwd_interval")? {
        cfg.rev_fwd_interval = (!interval.is_zero()).then_some(interval);
    }
    set_bool!(doc, cfg, reverse_flag);
    set_usize!(doc, cfg, max_fbb_block_size);
    set_bool!(doc, cfg, allow_b1);
    set_bool!(doc, cfg, allow_b2);
    if let Some(node) = kdl_node(doc, "mbl") {
        if cfg.allow_b1 || cfg.allow_b2 {
            return Err(ConfigError::InvalidValue {
                key: "forward_remote > mbl".to_owned(),
                value: "mbl".to_owned(),
                reason: "a partner forwarded MBL style takes no compressed body, \
                         so it offers neither allow_b1 nor allow_b2"
                    .to_owned(),
            });
        }
        let ctrl_z = node.get("ctrl_z").and_then(kdl::KdlValue::as_bool).unwrap_or(false);
        cfg.forwarding = config::Forwarding::Mbl { ctrl_z };
    }
    set_bool!(doc, cfg, personal_only);
    set_bool!(doc, cfg, send_new);
    if let Some(timeout) = kdl_duration(doc, "con_timeout")? {
        cfg.con_timeout = timeout;
    }
    set_str!(doc, cfg, hierarchical_address);
    cfg.fwd_times = kdl_string_list(doc, "fwd_times")?
        .iter()
        .map(|band| {
            config::TimeBand::parse(band)
                .map_err(|e| invalid("forward_remote fwd_times", band, e.to_string()))
        })
        .collect::<Result<_, _>>()?;
    set_string_list!(doc, cfg, connect_script);
    Ok(cfg)
}

fn parse_fbb_filter_config(doc: &KdlDocument) -> Result<FbbFilterConfig, ConfigError> {
    let mut cfg = FbbFilterConfig::default();
    if let Some(c) = kdl_char(doc, "action")? {
        cfg.action = match c.to_ascii_uppercase() {
            'A' => FilterResult::Accept,
            'R' => FilterResult::Reject,
            'H' => FilterResult::Hold,
            _ => return Err(invalid("fbb_filter action", c, "expected A, R or H")),
        };
    }
    if let Some(c) = kdl_char(doc, "msg_type")? {
        cfg.msg_type = match c {
            '*' => None,
            c => Some(
                message::Type::from_char(c)
                    .ok_or_else(|| invalid("fbb_filter msg_type", c, "expected P, B, T or *"))?,
            ),
        };
    }
    set_str!(doc, cfg, from);
    set_str!(doc, cfg, at);
    set_str!(doc, cfg, to);
    set_str!(doc, cfg, bid);
    if let Some(len) = kdl_usize(doc, "max_len")? {
        cfg.max_len = (len > 0).then_some(len);
    }
    Ok(cfg)
}

fn parse_tnc_emu_port_config(
    doc: &KdlDocument,
) -> Result<config::tnc_emu::PortConfig, ConfigError> {
    use config::tnc_emu::{PortConfig, Streams};
    Ok(PortConfig {
        enabled: kdl_bool(doc, "enabled")?.unwrap_or(true),
        pty_path: match kdl_str(doc, "pty_path")? {
            None => return Err(ConfigError::Missing("tnc_emu_port pty_path".into())),
            Some(path) if path.is_empty() => {
                return Err(invalid("tnc_emu_port pty_path", "", "expected a path"));
            }
            Some(path) => path.into(),
        },
        streams: match kdl_u8(doc, "streams")? {
            None => Streams::default(),
            Some(n) => Streams::new(n).ok_or_else(|| {
                invalid("tnc_emu_port streams", n, "expected a count from 1 to 26")
            })?,
        },
        id: kdl_station_id(doc, "id")?
            .ok_or_else(|| ConfigError::Missing("tnc_emu_port id".into()))?,
    })
}

fn parse_lifetime_override(doc: &KdlDocument) -> Result<LifetimeOverride, ConfigError> {
    let mut cfg = LifetimeOverride::default();
    set_str!(doc, cfg, call);
    set_u32!(doc, cfg, days);
    Ok(cfg)
}

/// Parse a list of `LifetimeOverride` from dash-children.
fn parse_lifetime_override_list(
    doc: &KdlDocument,
    key: &str,
) -> Result<Vec<LifetimeOverride>, ConfigError> {
    dash_items(doc, key).filter_map(|n| n.children().map(parse_lifetime_override)).collect()
}

fn parse_mqtt_config(doc: &KdlDocument) -> Result<MqttConfig, ConfigError> {
    let (host, port) = parse_peer(doc, "services.mqtt.address")?;
    let mut cfg = MqttConfig { host, port, ..MqttConfig::default() };
    set_str!(doc, cfg, user);
    set_str!(doc, cfg, password);
    Ok(cfg)
}

fn parse_peer(doc: &KdlDocument, missing: &str) -> Result<(String, u16), ConfigError> {
    let (_, node) = addresses(doc)
        .find(|(kind, _)| *kind == "tcp")
        .ok_or_else(|| ConfigError::Missing(missing.to_string()))?;
    let host = match node.get(1) {
        Some(value) => string_of("address tcp", value)?,
        None => return Err(invalid("address tcp", "", "expected a host and a port")),
    };
    let port = match node.get(2) {
        Some(value) => {
            ranged::<u16>("address tcp", integer_of("address tcp", value)?, 0, u16::MAX.into())?
        }
        None => return Err(invalid("address tcp", host, "expected a host and a port")),
    };
    Ok((host, port))
}

fn parse_security(
    doc: &KdlDocument,
    key: &str,
    port: u16,
) -> Result<config::Security, ConfigError> {
    match kdl_str(doc, key)? {
        None => Ok(config::Security::for_port(port)),
        Some(value) => value.parse().map_err(|_| ConfigError::InvalidValue {
            key: format!("isp > {key}"),
            reason: format!("{value:?} is not one of {}", config::Security::VARIANTS.join(", ")),
            value,
        }),
    }
}

fn parse_transmit(doc: &KdlDocument, service: &str) -> Result<config::Transmit, ConfigError> {
    match kdl_str(doc, "transmit")? {
        None => Ok(config::Transmit::default()),
        Some(value) => value.parse().map_err(|_| ConfigError::InvalidValue {
            key: format!("services > {service} > transmit"),
            reason: format!("{value:?} is not one of {}", config::Transmit::VARIANTS.join(", ")),
            value,
        }),
    }
}

fn parse_isp_config(doc: &KdlDocument) -> Result<IspConfig, ConfigError> {
    let smtp = match kdl_str(doc, "smtp_host")? {
        None => None,
        Some(host) => {
            let port = kdl_u16(doc, "smtp_port")?.unwrap_or(25);
            Some(config::SmtpAccount {
                host,
                port,
                security: parse_security(doc, "smtp_tls", port)?,
                auth_needed: kdl_bool(doc, "auth_needed")?.unwrap_or(false),
                ehlo_name: kdl_str(doc, "ehlo_name")?,
            })
        }
    };
    let pop3 = match kdl_str(doc, "pop3_host")? {
        None => None,
        Some(host) => {
            let port = kdl_u16(doc, "pop3_port")?.unwrap_or(110);
            Some(config::Pop3Account {
                host,
                port,
                security: parse_security(doc, "pop3_tls", port)?,
            })
        }
    };
    if smtp.is_none() && pop3.is_none() {
        return Err(ConfigError::Missing("isp smtp_host or pop3_host".into()));
    }
    let poll_interval = match kdl_duration(doc, "poll_interval")? {
        None => Duration::from_secs(300),
        Some(interval) if interval < Duration::from_secs(30) => {
            return Err(invalid(
                "poll_interval",
                crate::types::duration::friendly(interval),
                "the ISP is polled no oftener than every 30s",
            ));
        }
        Some(interval) => interval,
    };
    Ok(IspConfig {
        smtp,
        pop3,
        account: config::Credentials {
            name: kdl_str(doc, "account_name")?.unwrap_or_default(),
            password: kdl_str(doc, "account_pass")?.unwrap_or_default(),
        },
        gmail_mode: kdl_bool(doc, "gmail_mode")?.unwrap_or(false),
        my_domain: kdl_str(doc, "my_domain")?,
        poll_interval,
        remote_email: kdl_str(doc, "remote_email")?,
    })
}

fn parse_services(
    doc: &KdlDocument,
    position: Option<config::Position>,
) -> Result<config::services::ServicesConfig, ConfigError> {
    let mut svc = config::services::ServicesConfig::default();
    if let Some(d) = kdl_children(doc, "telnet")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        let transmit = parse_transmit(d, "telnet")?;
        svc.telnet = Some(config::TelnetConfig { tcp, transmit });
    }
    if let Some(d) = kdl_children(doc, "ssh")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        let host_key = kdl_str(d, "host_key")?.map(std::path::PathBuf::from);
        let transmit = parse_transmit(d, "ssh")?;
        svc.ssh = Some(config::SshConfig { tcp, host_key, transmit });
    }
    if let Some(d) = kdl_children(doc, "http")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        let rhp_enabled = kdl_bool(d, "rhp_enabled")?.unwrap_or(true);
        svc.http = Some(config::HttpConfig { tcp, rhp_enabled });
    }
    if let Some(d) = kdl_children(doc, "bbs") {
        svc.bbs = Some(parse_mail_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "finger")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        svc.finger = Some(config::FingerConfig { tcp });
    }
    if let Some(d) = kdl_children(doc, "relay")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        let fallback_to_relay = kdl_bool(d, "fallback_to_relay")?.unwrap_or(false);
        let authenticate = kdl_bool(d, "authenticate")?.unwrap_or(false);
        svc.relay = Some(RelayConfig { tcp, fallback_to_relay, authenticate });
    }
    for node in nodes_named(doc, "spawn") {
        if let Some(children) = node.children() {
            svc.spawn.push(parse_spawn_service(service_name(node, "spawn")?, children)?);
        }
    }
    for node in nodes_named(doc, "gateway") {
        if let Some(children) = node.children() {
            svc.gateway.push(parse_gateway_service(service_name(node, "gateway")?, children)?);
        }
    }
    if let Some(d) = kdl_children(doc, "chat") {
        svc.chat = Some(parse_chat_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "convers") {
        svc.convers = Some(parse_convers_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "beacons") {
        svc.beacons = parse_beacons(d)?;
    }
    if let Some(d) = kdl_children(doc, "heard") {
        svc.heard = Some(parse_heard(d)?);
    }
    if let Some(d) = kdl_children(doc, "node") {
        svc.node = Some(config::services::NodeService { address: parse_address_block(d)? });
    }
    if let Some(d) = kdl_children(doc, "aprs") {
        svc.aprs = Some(parse_aprs_config(d, position)?);
    }
    if kdl_children(doc, "upnp").is_some() {
        svc.upnp = Some(config::UpnpConfig {});
    }
    if let Some(d) = kdl_children(doc, "mqtt") {
        svc.mqtt = Some(parse_mqtt_config(d)?);
    }
    Ok(svc)
}

// ---------------------------------------------------------------------------
// Top-level station::Config parser
// ---------------------------------------------------------------------------

/// Parse a [`KdlDocument`] directly into a [`station::Config`].
///
/// This is the main entry point for the direct KDL parser, eliminating the
/// `serde_json::Value` intermediary used by the legacy parser.
pub fn parse_station_config(doc: &KdlDocument) -> Result<station::Config, ConfigError> {
    let Some(station_doc) = kdl_children(doc, "station") else {
        return Err(ConfigError::Missing("station.id".to_string()));
    };
    let station = parse_station_stanza(station_doc)?;
    let position = station.position;
    let mut cfg = station::Config {
        station,
        netrom: kdl_children(doc, "netrom")
            .map(|d| {
                kdl_station_id(d, "id")?
                    .map(|id| config::NetromStation { id })
                    .ok_or_else(|| ConfigError::Missing("netrom id".into()))
            })
            .transpose()?,
        tls: kdl_children(doc, "tls").map(parse_tls_config).transpose()?.flatten(),
        services: kdl_children(doc, "services").map(|d| parse_services(d, position)).transpose()?,
        telemetry: kdl_children(doc, "telemetry")
            .map(parse_telemetry_config)
            .transpose()?
            .unwrap_or_default(),
        isp: kdl_children(doc, "isp").map(parse_isp_config).transpose()?,
        tnc_emu: kdl_collect_singular(doc, "tnc_emu_port", parse_tnc_emu_port_config)?,
        sessions: None,
        tnc: None,
        daemon: None,
        storage: config::StorageConfig::default(),
    };
    if let Some(dir) = kdl_str(station_doc, "storage")? {
        cfg.storage.sqlite_data_dir = dir.into();
    }
    if let Some(d) = kdl_children(doc, "sessions") {
        let (kind, node) = addresses(d)
            .next()
            .ok_or_else(|| ConfigError::Missing("sessions.address".to_string()))?;
        let address = match kind {
            "unix" => {
                let path = node.get(1).and_then(KdlValue::as_string).unwrap_or_default();
                config::sessions::Address::Unix(path.into())
            }
            _ => config::sessions::Address::Tcp(parse_tcp_binding_node(node)?.addr),
        };
        cfg.sessions = Some(config::SessionsConfig { address });
    }
    // A section that names no address is a configuration error rather
    // than an unattached station: the operator asked for an engine
    // and did not say where it is.
    if let Some(d) = kdl_children(doc, "tnc") {
        cfg.tnc = Some(config::TncConfig { address: session_interface(d, "tnc")? });
    }
    if let Some(d) = kdl_children(doc, "daemon") {
        cfg.daemon = Some(config::DaemonConfig { address: session_interface(d, "daemon")? });
    }
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_without_a_station_is_refused() {
        let doc: KdlDocument = "".parse().unwrap();
        assert_eq!(
            parse_station_config(&doc).unwrap_err().to_string(),
            crate::config::ConfigError::Missing("station.id".to_string()).to_string()
        );
    }

    #[test]
    fn a_station_without_an_id_is_refused() {
        let doc: KdlDocument = "station { ctext \"hi\" }".parse().unwrap();
        assert_eq!(
            parse_station_config(&doc).unwrap_err().to_string(),
            crate::config::ConfigError::Missing("station.id".to_string()).to_string()
        );
    }

    #[test]
    fn the_station_stanza_takes_a_source_for_links_this_node_places() {
        let doc: KdlDocument = "station {\n    id \"N7LEM\"\n}\nservices {\n    node {\n        address ax25 \"N7LEM-5\"\n    }\n}\n"
            .parse()
            .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.station.id, station::Id::parse("N7LEM").unwrap());
        assert_eq!(
            cfg.services.unwrap().node.unwrap().ax25_callsign(),
            Some(&station::Id::parse("N7LEM-5").unwrap())
        );
    }

    #[test]
    fn a_station_with_no_link_source_leaves_it_unset() {
        let doc: KdlDocument = "station {\n    id \"N7LEM\"\n}\n".parse().unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert!(cfg.services.is_none_or(|svc| svc.node.is_none()));
    }

    /// Naming the engine is what attaches the station to it.
    #[test]
    fn the_tnc_section_says_where_the_protocol_engine_is() {
        let doc: KdlDocument =
            "tnc {\n    address url \"http://127.0.0.1:9100\"\n}\nstation { id \"N7LEM\" }\n"
                .parse()
                .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(
            cfg.tnc,
            Some(config::TncConfig {
                address: config::tnc::Address::parse("http://127.0.0.1:9100").unwrap()
            })
        );
        assert_eq!(value_error("tnc { }"), "missing tnc.address");
    }

    #[test]
    fn a_tnc_address_that_is_not_an_endpoint_is_a_configuration_error() {
        let doc: KdlDocument =
            "tnc {\n    address url \"not an endpoint\"\n}\nstation { id \"N7LEM\" }\n"
                .parse()
                .unwrap();
        assert_eq!(
            parse_station_config(&doc).unwrap_err().to_string(),
            "invalid value for address url: 'not an endpoint' (not a gRPC endpoint: invalid uri character)"
        );
    }

    /// A station that names no engine is unattached, which is a
    /// working station rather than an error.
    #[test]
    fn a_config_with_no_engine_section_is_unattached() {
        let doc: KdlDocument = "station {\n    id \"N7LEM\"\n}\n".parse().unwrap();
        assert_eq!(parse_station_config(&doc).unwrap().tnc, None);
    }

    /// An engine section that names no address is the operator asking
    /// for an engine without saying where it is.
    #[test]
    fn a_tnc_section_without_an_address_is_rejected() {
        let doc: KdlDocument = "tnc {\n    \n}\nstation { id \"N7LEM\" }\n".parse().unwrap();
        assert_eq!(
            parse_station_config(&doc).unwrap_err().to_string(),
            "missing required parameter: tnc.address"
        );
    }

    /// An `ftp` block with no `port` or `tcp` node yields no FTP
    /// service — the parser proves every service has a binding, so
    /// interior code may index `tcp[0]`.
    #[test]
    fn ftp_block_without_binding_is_rejected() {
        let doc: KdlDocument = r#"
services {
    bbs {
        ftp {
            passive_ports 60000 60100
        }
    }
}
station { id "N7LEM" }
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.mail().unwrap().ftp, None);
    }

    /// A well-formed `ftp` block parses to the exact address and
    /// passive range.
    #[test]
    fn ftp_block_with_binding_parses() {
        let doc: KdlDocument = r#"
services {
    bbs {
        ftp {
            address tcp "127.0.0.1" 8021
            passive_ports 60000 60100
        }
    }
}
station { id "N7LEM" }
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let ftp = cfg.services.unwrap().bbs.unwrap().ftp.unwrap();
        assert_eq!(ftp.tcp[0].addr, "127.0.0.1:8021".parse().unwrap());
        assert_eq!(ftp.passive_ports, (60000, 60100));
    }

    /// `host_key` under `ssh` names the persistent host key file.
    #[test]
    fn ssh_host_key_parses() {
        let doc: KdlDocument = r#"
services {
    ssh {
        address tcp "127.0.0.1" 8022
        host_key "/etc/usrv/ssh_host_key"
    }
}
station { id "N7LEM" }
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let ssh = cfg.services.unwrap().ssh.unwrap();
        assert_eq!(ssh.host_key.as_deref(), Some(std::path::Path::new("/etc/usrv/ssh_host_key")));
    }

    #[test]
    fn parse_station_stanza() {
        let doc: KdlDocument = r#"
station {
    id "VK2DOT"
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.station.id.to_string(), "VK2DOT");
    }

    #[test]
    fn the_top_level_holds_the_tls_certificate() {
        let doc: KdlDocument = r#"
station {
    id "N7LEM"
}
tls {
    cert_path "/etc/noded/cert.pem"
    key_path "/etc/noded/key.pem"
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(
            cfg.tls,
            Some(config::Tls::Pem {
                cert: "/etc/noded/cert.pem".into(),
                key: "/etc/noded/key.pem".into()
            })
        );
        assert_eq!(accept("tls { auto_cert #true }").tls, Some(config::Tls::SelfSigned));
        assert_eq!(accept("station { id \"N7LEM\" }").tls, None);
        assert_eq!(
            parse("tls { cert_path \"/etc/noded/cert.pem\" }").unwrap_err().to_string(),
            "missing required parameter: tls.key_path"
        );
        assert_eq!(
            parse("tls { cert_path \"c.pem\"; key_path \"k.pem\"; auto_cert #true }")
                .unwrap_err()
                .to_string(),
            "invalid value for tls.auto_cert: '#true' (cert_path and key_path already name a certificate)"
        );
    }

    #[test]
    fn the_bbs_offers_srp_to_its_callers() {
        let doc: KdlDocument = r#"
station {
    id "N7LEM"
}
services {
    bbs {
        srp #true
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert!(cfg.mail().unwrap().srp);
    }
    #[test]
    fn a_station_stanza_names_the_station() {
        let doc: KdlDocument = r#"
station {
    id "N7LEM"
    ctext "Welcome\r"
    info "A node in a shed"
    locator "FN20xx"
    storage "/var/lib/noded"
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(
            cfg.station,
            config::StationConfig {
                id: station::Id::parse("N7LEM").unwrap(),
                ctext: "Welcome\r".into(),
                info: "A node in a shed".into(),
                locator: "FN20xx".into(),
                position: None,
            }
        );
        assert_eq!(cfg.storage.sqlite_data_dir, std::path::Path::new("/var/lib/noded"));
    }

    #[test]
    fn the_mqtt_broker_is_an_address() {
        let cfg = accept(
            r#"
station {
    id "N7LEM"
}
services {
    mqtt {
        address tcp "mqtt.example.net" 1883
        user "node"
    }
}
"#,
        );
        assert_eq!(
            cfg.mqtt(),
            Some(&config::MqttConfig {
                host: "mqtt.example.net".into(),
                port: 1883,
                user: "node".into(),
                password: String::new(),
            })
        );
        assert_eq!(
            value_error("services { mqtt { user \"node\" } }"),
            "missing services.mqtt.address"
        );
        assert_eq!(
            value_error("services { mqtt { address tcp \"mqtt.example.net\" 70000 } }"),
            "address tcp = \"70000\": expected an integer from 0 to 65535"
        );
    }

    #[test]
    fn upnp_is_a_service_that_runs_because_it_is_present() {
        let doc: KdlDocument =
            "station {\n    id \"N7LEM\"\n}\nservices {\n    upnp {}\n}\n".parse().unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.services.unwrap().upnp, Some(config::UpnpConfig {}));
        let doc: KdlDocument =
            "station {\n    id \"N7LEM\"\n}\nservices {\n    telnet { address tcp \"*\" 8010 }\n}\n"
                .parse()
                .unwrap();
        assert_eq!(parse_station_config(&doc).unwrap().services.unwrap().upnp, None);
    }

    #[test]
    fn the_aprs_service_is_under_services_and_names_its_callsign() {
        let cfg = accept(
            r#"
station {
    id "N7LEM"
    position 47.6 -122.3
}
services {
    aprs {
        id "N7LEM-9"
        ports "vhf0" "vhf1"
        beacon {
            interval 600
            path "WIDE1-1"
            symbol "/" "-"
            phg "5130"
            status "N7LEM packet node"
        }
        igate {
            address tcp "noam.aprs2.net" 14580
            passcode 15504
            filter "m/50"
            path "WIDE2-1"
        }
        digipeat {
            trace "WIDE" hops=7
            flood "TEMP" hops=2
        }
    }
}
"#,
        );
        let position = config::Position::new(47.6, -122.3);
        assert_eq!(cfg.station.position, Some(position));
        assert_eq!(
            cfg.aprs(),
            Some(&config::AprsStationConfig {
                id: station::Id::parse("N7LEM-9").unwrap(),
                dest: "APBPQR".into(),
                ports: vec!["vhf0".to_owned(), "vhf1".to_owned()],
                rx_only: false,
                max_stations: 5000,
                icon_file: None,
                beacon: Some(config::AprsBeacon {
                    interval: Duration::from_secs(600),
                    path: vec!["WIDE1-1".into()],
                    symbol: config::Symbol::new(b'/', b'-'),
                    position,
                    phg: "5130".into(),
                    status: "N7LEM packet node".into(),
                }),
                igate: Some(config::AprsIgate {
                    host: "noam.aprs2.net".into(),
                    port: 14580,
                    passcode: Some(Passcode::new(15504)),
                    filter: "m/50".into(),
                    path: vec!["WIDE2-1".into()],
                }),
                digipeat: config::AprsDigipeat {
                    trace: vec![AprsPathAlias { call: "WIDE".into(), hops: 7 }],
                    flood: vec![AprsPathAlias { call: "TEMP".into(), hops: 2 }],
                },
            })
        );
        assert_eq!(
            value_error("services { aprs { igate { address tcp \"noam.aprs2.net\" 14580 } } }"),
            "missing services.aprs.id"
        );
    }

    #[test]
    fn a_beacon_needs_the_station_position_and_an_igate_its_address() {
        let aprs = accept("station { id \"N7LEM\" }\nservices { aprs { id \"N7LEM-9\" } }");
        assert!(aprs.aprs().is_some());
        assert_eq!(
            value_error("services { aprs { id \"N7LEM-9\"; beacon { } } }"),
            "missing station.position"
        );
        assert_eq!(
            value_error("services { aprs { id \"N7LEM-9\"; igate { passcode 1 } } }"),
            "missing services.aprs.igate.address"
        );
        assert_eq!(
            value_error(
                "services { aprs { id \"N7LEM-9\"; igate { address tcp \"h\" 14580; passcode 12345 } } }"
            ),
            "igate passcode = \"12345\": not the passcode for N7LEM-9"
        );
        assert_eq!(
            value_error(
                "station { id \"N7LEM\"; position 47.6 -122.3 }\nservices { aprs { id \"N7LEM-9\"; beacon { symbol \"//\" \"-\" } } }"
            ),
            "symbol = \"//\": expected one character"
        );
        assert_eq!(
            value_error("services { aprs { id \"N7LEM-9\"; ports 0 } }"),
            "ports = \"0\": expected a string"
        );
        assert_eq!(
            value_error(
                "services { aprs { id \"N7LEM-9\"; digipeat { trace \"WIDE\" hops=300 } } }"
            ),
            "trace hops = \"300\": expected an integer from 0 to 255"
        );
        assert_eq!(
            value_error("station { position 47.6 \"west\" }"),
            "position = \"west\": expected a number"
        );
    }

    #[test]
    fn the_bbs_is_one_mail_service_with_its_settings_and_its_listeners() {
        let cfg = accept(
            r#"
station {
    id "N7LEM"
}
services {
    bbs {
        personal_lifetime_days 60
        forward_remote {
            id "VK2DOT"
        }
        address ax25 "N7LEM-1"
        smtp {
            address tcp "127.0.0.1" 2525
        }
    }
}
"#,
        );
        let mail = cfg.mail().unwrap();
        assert_eq!(mail.personal_lifetime_days, 60);
        assert_eq!(mail.forward_remotes[0].id.to_string(), "VK2DOT");
        assert_eq!(
            mail.address,
            vec![config::services::Address::Ax25 {
                id: station::Id::parse("N7LEM-1").unwrap(),
                ports: crate::types::config::services::Ports::Every
            }]
        );
        assert_eq!(mail.smtp.as_ref().unwrap().tcp[0].addr.port(), 2525);
        assert_eq!(parse("services { telnet { address tcp \"*\" 8010 } }").unwrap().mail(), None);
    }

    #[test]
    fn an_address_is_read_by_its_kind() {
        let cfg = accept(
            r#"
station {
    id "N7LEM"
}
tnc {
    address unix "/run/ukza/sessions.sock"
}
services {
    telnet {
        address tcp "127.0.0.1" 8010
        address tcp "*" 8443 { tls { cert "c.pem"; key "k.pem" } }
    }
    node {
        address ax25 "N7LEM-2"
        address netrom "LEMHUB" quality=200
        address tcp "127.0.0.1" 8023
    }
}
"#,
        );
        assert_eq!(
            cfg.tnc.unwrap().address,
            config::tnc::Address::Unix("/run/ukza/sessions.sock".into())
        );
        let svc = cfg.services.unwrap();
        let telnet = svc.telnet.unwrap();
        assert_eq!(telnet.tcp[0].addr, "127.0.0.1:8010".parse().unwrap());
        assert_eq!(telnet.tcp[1].addr, "[::]:8443".parse().unwrap());
        assert_eq!(
            telnet.tcp[1].tls,
            Some(config::services::TlsConfig { cert: "c.pem".into(), key: "k.pem".into() })
        );
        assert_eq!(
            svc.node.unwrap().address,
            vec![
                config::services::Address::Ax25 {
                    id: station::Id::parse("N7LEM-2").unwrap(),
                    ports: crate::types::config::services::Ports::Every
                },
                config::services::Address::Netrom {
                    alias: crate::types::netrom::Alias::parse("LEMHUB").unwrap(),
                    quality: crate::types::netrom::routing::Quality::new(200).unwrap(),
                },
                config::services::Address::Tcp(config::services::TcpBinding {
                    addr: "127.0.0.1:8023".parse().unwrap(),
                    tls: None,
                }),
            ]
        );
        assert_eq!(
            value_error("tnc { address url \"not an endpoint\" }"),
            "address url = \"not an endpoint\": not a gRPC endpoint: invalid uri character"
        );
        assert_eq!(
            value_error("services { telnet { address tcp \"not a host\" 1 } }"),
            "address tcp = \"not a host\": expected an IP address or *"
        );
    }

    #[test]
    fn the_node_service_answers_where_its_address_block_says() {
        let doc: KdlDocument = r#"
station {
    id "N7LEM"
}
services {
    node {
        address ax25 "N7LEM-2"
        address netrom "LEMHUB" quality=200
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(
            cfg.services.as_ref().unwrap().node,
            Some(config::services::NodeService {
                address: vec![
                    config::services::Address::Ax25 {
                        id: station::Id::parse("N7LEM-2").unwrap(),
                        ports: crate::types::config::services::Ports::Every
                    },
                    config::services::Address::Netrom {
                        alias: crate::types::netrom::Alias::parse("LEMHUB").unwrap(),
                        quality: crate::types::netrom::routing::Quality::new(200).unwrap(),
                    },
                ],
            })
        );
        assert_eq!(cfg.node_alias().map(ToString::to_string), Some("LEMHUB".to_string()));
    }

    #[test]
    fn a_quoted_node_name_is_the_same_key_as_its_bare_spelling() {
        let cfg = parse(
            r#"
"station" {
    "id" "N7LEM"
}
"services" {
    "bbs" {
        "forward_remote" {
            "id" "VK2DOT"
        }
    }
}
"#,
        )
        .unwrap();
        assert_eq!(cfg.station.id.to_string(), "N7LEM");
        let mail = cfg.mail().unwrap();
        assert_eq!(mail.forward_remotes[0].id.to_string(), "VK2DOT");
    }

    fn value_error(kdl: &str) -> String {
        match parse(kdl) {
            Err(crate::config::ConfigError::InvalidValue { key, value, reason }) => {
                format!("{key} = {value:?}: {reason}")
            }
            Err(crate::config::ConfigError::Missing(what)) => format!("missing {what}"),
            Err(other) => panic!("not a value error: {other}"),
            Ok(_) => panic!("accepted: {kdl}"),
        }
    }

    #[test]
    fn a_value_of_the_wrong_type_is_an_error_not_a_default() {
        assert_eq!(value_error("station { id 5 }"), "id = \"5\": expected a string");
        assert_eq!(
            value_error("services { bbs { wp_enabled \"yes\" } }"),
            "wp_enabled = \"yes\": expected #true or #false"
        );
        assert_eq!(
            value_error("services { bbs { personal_lifetime_days \"lots\" } }"),
            "personal_lifetime_days = \"lots\": expected an integer"
        );
        assert_eq!(
            value_error("station { position \"north\" -122.3 }"),
            "position = \"north\": expected a number"
        );
    }

    #[test]
    fn a_port_is_named_not_numbered() {
        let cfg = accept(
            "station { id \"N7LEM\" }\nservices { aprs { id \"N7LEM-9\"; ports \"vhf1\" \"70cm\" } }",
        );
        assert_eq!(cfg.aprs().unwrap().ports, ["vhf1", "70cm"]);
        assert_eq!(
            value_error("services { aprs { id \"N7LEM-9\"; ports 2 } }"),
            "ports = \"2\": expected a string"
        );
        assert_eq!(
            value_error("services { bbs { forward_remote { id \"VK2DOT\"\n ax25 port=2 } } }"),
            "ax25 port = \"2\": expected a string"
        );
    }

    #[test]
    fn a_value_out_of_range_is_an_error() {
        assert_eq!(
            value_error("tnc_emu_port { id \"N7LEM-7\"; pty_path \"/dev/tnc0\"; streams 300 }"),
            "streams = \"300\": expected an integer from 0 to 255"
        );
    }

    #[test]
    fn a_tnc_emulator_offers_one_to_twenty_six_streams() {
        let port = |streams: &str| {
            value_error(&format!(
                "tnc_emu_port {{ id \"N7LEM-7\"; pty_path \"/dev/tnc0\"; streams {streams} }}"
            ))
        };
        assert_eq!(port("0"), "tnc_emu_port streams = \"0\": expected a count from 1 to 26");
        assert_eq!(port("27"), "tnc_emu_port streams = \"27\": expected a count from 1 to 26");
        let sc = parse("tnc_emu_port { id \"N7LEM-7\"; pty_path \"/dev/tnc0\" }").unwrap();
        assert_eq!(
            sc.tnc_emu,
            [config::tnc_emu::PortConfig {
                enabled: true,
                pty_path: "/dev/tnc0".into(),
                streams: config::tnc_emu::Streams::new(1).unwrap(),
                id: station::Id::parse("N7LEM-7").unwrap(),
            }]
        );
    }

    #[test]
    fn a_tnc_emulator_names_its_pty_and_its_id() {
        assert_eq!(value_error("tnc_emu_port { id \"N7LEM-7\" }"), "missing tnc_emu_port pty_path");
        assert_eq!(
            value_error("tnc_emu_port { pty_path \"/dev/tnc0\" }"),
            "missing tnc_emu_port id"
        );
        assert_eq!(
            value_error("tnc_emu_port { id \"N7LEM-7\"; pty_path \"\" }"),
            "tnc_emu_port pty_path = \"\": expected a path"
        );
    }

    #[test]
    fn a_value_that_does_not_parse_is_an_error() {
        assert_eq!(
            value_error("station { id \"not a call\" }"),
            "id = \"not a call\": not a callsign: callsign base too long (max 6 characters): \
             not a call"
        );
        assert_eq!(
            value_error("services { bbs { maint { interval \"soon\" } } }"),
            "interval = \"soon\": not a duration such as \"24h\" or \"90m\""
        );
        assert_eq!(
            value_error("services { telnet { address tcp \"not a host\" 8010 } }"),
            "address tcp = \"not a host\": expected an IP address or *"
        );
        assert_eq!(
            value_error("services { telnet { address tcp \"127.0.0.1\" 70000 } }"),
            "address tcp = \"70000\": expected an integer from 0 to 65535"
        );
        assert_eq!(
            value_error("services { bbs { filters { fbb_filter { action \"\" } } } }"),
            "action = \"\": expected a single character"
        );
    }

    #[test]
    fn a_link_names_its_remote_and_a_command_its_program() {
        assert_eq!(
            value_error("services { chat { link { alias \"X\" } } }"),
            "missing link.remote"
        );
        assert_eq!(
            value_error("services { spawn \"WX\" { command 7 } }"),
            "command = \"7\": expected a string"
        );
    }

    #[test]
    fn a_bad_binding_is_an_error_and_a_good_one_a_listener() {
        assert_eq!(
            value_error(
                "services { telnet { address tcp \"::1\" 8010 { tls { cert 5; key \"k\" } } } }"
            ),
            "cert = \"5\": expected a string"
        );
        let cfg = parse("services { telnet { address tcp \"::1\" 8010 } }").unwrap();
        assert_eq!(
            cfg.services.unwrap().telnet.unwrap().tcp[0].addr,
            "[::1]:8010".parse().unwrap()
        );
    }

    #[test]
    fn a_relay_may_check_passwords() {
        let cfg =
            parse("services { relay { address tcp \"*\" 8772; authenticate #true } }").unwrap();
        assert!(cfg.services.unwrap().relay.unwrap().authenticate);
    }

    #[test]
    fn the_relay_binds_where_it_is_told() {
        let cfg = parse(
            r#"
services {
    relay {
        address tcp "127.0.0.1" 8772
        fallback_to_relay #true
    }
}
"#,
        )
        .unwrap();
        let relay = cfg.services.unwrap().relay.unwrap();
        assert_eq!(relay.tcp[0].addr, "127.0.0.1:8772".parse().unwrap());
        assert!(relay.fallback_to_relay);

        let cfg = parse("services { relay { address tcp \"*\" 8772 } }").unwrap();
        let relay = cfg.services.unwrap().relay.unwrap();
        assert_eq!(relay.tcp[0].addr, "[::]:8772".parse().unwrap());
        assert!(!relay.fallback_to_relay);

        let err = parse("relay { address tcp \"*\" 8772 }").unwrap_err().to_string();
        assert!(err.contains(r#"unknown key "relay""#), "{err}");
    }

    #[test]
    fn parse_services_with_ports() {
        let doc: KdlDocument = r#"
services {
    telnet {
        address tcp "*" 9000
    }
    http {
        address tcp "*" 9080
    }
}
station { id "N7LEM" }
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(
            cfg.services.as_ref().unwrap().telnet.as_ref().unwrap().tcp[0].addr.port(),
            9000
        );
        assert_eq!(cfg.services.as_ref().unwrap().http.as_ref().unwrap().tcp[0].addr.port(), 9080);
    }

    #[test]
    fn the_isp_gateway_is_secured_by_port_unless_told_otherwise() {
        use config::Security;
        let parse = |isp: &str| {
            let doc: KdlDocument = format!(
                "isp {{\nsmtp_host \"s\"\npop3_host \"p\"\n{isp}\n}}\nstation {{ id \"N7LEM\" }}"
            )
            .parse()
            .unwrap();
            parse_station_config(&doc).map(|cfg| {
                let isp = cfg.isp.unwrap();
                (isp.smtp.unwrap().security, isp.pop3.unwrap().security)
            })
        };
        assert_eq!(parse("").unwrap(), (Security::StartTls, Security::StartTls));
        assert_eq!(parse("smtp_port 465\npop3_port 995").unwrap(), (Security::Tls, Security::Tls));
        assert_eq!(
            parse("smtp_port 587\npop3_port 110").unwrap(),
            (Security::StartTls, Security::StartTls)
        );
        assert_eq!(
            parse("smtp_tls \"none\"\npop3_tls \"tls\"").unwrap(),
            (Security::None, Security::Tls)
        );
        assert_eq!(
            parse("smtp_tls \"ssl\"").unwrap_err().to_string(),
            "invalid value for isp > smtp_tls: 'ssl' (\"ssl\" is not one of none, starttls, tls)"
        );
    }

    #[test]
    fn parse_mail_section() {
        let doc: KdlDocument = r#"
services {
    bbs {
        personal_lifetime_days 60
        maint { interval "12h" }
        autofwd {
            enabled #true
            reselect_interval 7200
        }
    }
}
station { id "N7LEM" }
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let mail = cfg.mail().expect("mail should be Some");
        assert_eq!(mail.personal_lifetime_days, 60);
        assert_eq!(
            mail.maint.as_ref().unwrap().interval,
            std::time::Duration::from_secs(12 * 3600)
        );
        assert!(mail.autofwd.enabled);
        assert_eq!(mail.autofwd.reselect_interval, Duration::from_secs(7200));
    }

    #[test]
    fn mail_beacons_need_an_interval_and_send_both_kinds_unless_told_otherwise() {
        let parse = |mail: &str| {
            let doc: KdlDocument =
                format!("station {{ id \"N7LEM\" }}\nservices {{ bbs {{\n{mail}\n}} }}")
                    .parse()
                    .unwrap();
            parse_station_config(&doc).map(|cfg| cfg.mail().unwrap().beacon.clone())
        };
        assert_eq!(parse("").unwrap(), None);
        assert_eq!(
            parse("beacon { every \"30m\"; port \"2m\" \"70cm\"; mail_for #false }").unwrap(),
            Some(config::MailBeaconConfig {
                every: Duration::from_secs(1800),
                ports: vec!["2m".into(), "70cm".into()],
                headers: true,
                mail_for: false,
            })
        );
        assert!(matches!(
            parse("beacon { }").unwrap_err(),
            ConfigError::Missing(key) if key == "services.bbs.beacon.every"
        ));
        assert!(parse("beacon { every 0 }").is_err());
    }

    #[test]
    fn packet_logs_are_kept_for_whole_days_or_for_good() {
        let parse = |mail: &str| {
            let doc: KdlDocument =
                format!("station {{ id \"N7LEM\" }}\nservices {{ bbs {{\n{mail}\n}} }}")
                    .parse()
                    .unwrap();
            parse_station_config(&doc).map(|cfg| cfg.mail().unwrap().maint.clone())
        };
        assert_eq!(
            parse("maint { packet_log_days 14 }").unwrap(),
            Some(config::MaintConfig {
                packet_log_days: Some(14),
                ..config::MaintConfig::default()
            })
        );
        assert_eq!(parse("maint { }").unwrap().unwrap().packet_log_days, None);
        assert!(parse("maint { packet_log_days 0 }").is_err());
    }

    #[test]
    fn maintenance_runs_only_where_a_station_asks_for_it() {
        let parse = |mail: &str| {
            let doc: KdlDocument =
                format!("station {{ id \"N7LEM\" }}\nservices {{ bbs {{\n{mail}\n}} }}")
                    .parse()
                    .unwrap();
            parse_station_config(&doc).map(|cfg| cfg.mail().unwrap().maint.clone())
        };
        assert_eq!(parse("").unwrap(), None, "no maint block, so no maintenance");
        assert_eq!(
            parse("maint { }").unwrap(),
            Some(config::MaintConfig::default()),
            "an empty maint block runs maintenance on the usual day"
        );
        assert_eq!(
            parse("maint { interval 0 }").unwrap_err().to_string(),
            "invalid value for interval: '0' (an interval of zero never comes round: \
             leave the maint block out to run no maintenance)"
        );
    }

    #[test]
    fn parse_mail_maint_interval_compound_duration() {
        let doc: KdlDocument = r#"
services {
    bbs {
        maint { interval "1d12h" }
    }
}
station { id "N7LEM" }
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let mail = cfg.mail().expect("mail should be Some");
        assert_eq!(
            mail.maint.as_ref().unwrap().interval,
            std::time::Duration::from_secs(36 * 3600)
        );
    }

    #[test]
    fn a_forward_remote_without_an_id_is_refused() {
        let doc: KdlDocument = "services { bbs { forward_remote { to_calls { - \"N7LEM\" } } } }\nstation { id \"N7LEM\" }"
            .parse()
            .unwrap();
        let err = parse_station_config(&doc).unwrap_err();
        assert!(matches!(&err, ConfigError::Missing(key) if key == "forward_remote.id"), "{err}");
    }

    #[test]
    fn parse_forward_remotes() {
        let doc: KdlDocument = r#"
services {
    bbs {
        forward_remote {
            id "W1AW"
            to_calls {
                - "N7LEM"
                - "VK2DOT"
            }
            fwd_interval 1800
            allow_b1 #true
        }
    }
}
station { id "N7LEM" }
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let mail = cfg.mail().unwrap();
        assert_eq!(mail.forward_remotes.len(), 1);
        assert_eq!(mail.forward_remotes[0].id.to_string(), "W1AW");
        assert_eq!(mail.forward_remotes[0].to_calls, vec!["N7LEM", "VK2DOT"]);
        assert_eq!(mail.forward_remotes[0].fwd_interval, Some(Duration::from_secs(1800)));
        assert_eq!(mail.forward_remotes[0].rev_fwd_interval, None);
        assert_eq!(mail.forward_remotes[0].con_timeout, Duration::from_secs(120));
        assert!(mail.forward_remotes[0].allow_b1);
    }

    #[test]
    fn a_partners_fwd_times_are_bands_of_the_day() {
        let doc: KdlDocument = r#"
station { id "N7LEM" }
services {
    bbs {
        forward_remote {
            id "W1AW"
            fwd_times {
                - "0800-1000"
                - "2200-0200"
            }
        }
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let time = |h, m| jiff::civil::time(h, m, 0, 0);
        assert_eq!(
            cfg.mail().unwrap().forward_remotes[0].fwd_times,
            vec![
                config::TimeBand { start: time(8, 0), end: time(10, 0) },
                config::TimeBand { start: time(22, 0), end: time(2, 0) },
            ]
        );
    }

    #[test]
    fn a_fwd_times_band_is_hhmm_to_hhmm() {
        let doc: KdlDocument = r#"
station { id "N7LEM" }
services {
    bbs {
        forward_remote {
            id "W1AW"
            fwd_times {
                - "8-10"
            }
        }
    }
}
"#
        .parse()
        .unwrap();
        assert_eq!(
            parse_station_config(&doc).unwrap_err().to_string(),
            "invalid value for forward_remote fwd_times: '8-10' (a band is HHMM-HHMM, UTC)"
        );
    }

    #[test]
    fn parse_duration_integer_format() {
        let doc: KdlDocument = r#"
services {
    bbs {
        maint { interval 30 }
    }
}
station { id "N7LEM" }
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.mail().unwrap().maint.as_ref().unwrap().interval, Duration::from_secs(30));
    }

    #[test]
    fn parse_duration_serde_format() {
        let doc: KdlDocument = r#"
services {
    bbs {
        maint {
            interval {
                secs 10
                nanos 0
            }
        }
    }
}
station { id "N7LEM" }
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.mail().unwrap().maint.as_ref().unwrap().interval, Duration::from_secs(10));
    }

    #[test]
    fn parse_comprehensive_config() {
        let doc: KdlDocument = r#"
station {
    id "N7LEM"
    ctext "Welcome to N7LEM!\r\n"
    storage "./data/db"
}
telemetry {
    otlp_endpoint "http://localhost:4317"
    service_name "n7lem-node"
    log_filter "usrv=debug,tower=warn"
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
"#
        .parse()
        .unwrap();

        let sc = parse_station_config(&doc).unwrap();

        assert_eq!(sc.station.id.to_string(), "N7LEM");
        assert_eq!(sc.services.as_ref().unwrap().telnet.as_ref().unwrap().tcp[0].addr.port(), 9000);
        assert_eq!(sc.services.as_ref().unwrap().http.as_ref().unwrap().tcp[0].addr.port(), 9080);
        assert_eq!(sc.station.ctext, "Welcome to N7LEM!\r\n");
        let chat = sc.services.as_ref().unwrap().chat.as_ref().unwrap();
        assert_eq!(chat.welcome, "Welcome to chat!");
        assert_eq!(sc.telemetry.otlp_endpoint.as_deref(), Some("http://localhost:4317"));
        assert_eq!(sc.telemetry.service_name.as_deref(), Some("n7lem-node"));
        assert_eq!(sc.telemetry.log_filter, "usrv=debug,tower=warn");
        assert_eq!(sc.storage.sqlite_data_dir, std::path::Path::new("./data/db"));
        let mail = sc.mail().expect("mail should be Some");
        assert_eq!(mail.personal_lifetime_days, 60);
        assert!(mail.autofwd.enabled);
        assert_eq!(mail.autofwd.reselect_interval, Duration::from_secs(7200));
    }

    // ── Strict parsing regressions ───────────────────────────────
    //
    // Design: [config-schema](/docs/design/config-schema.md).  Each
    // config below reads a key the parser reaches only on some
    // paths, or by looking in more than one place; the schema must
    // accept every one, and the parser must read what it accepts.
    // These go through `parse_kdl_station_config`, the boundary the
    // audit sits on.

    use crate::config::parse_kdl_station_config;

    /// Parse through the auditing entry point.
    fn parse(kdl: &str) -> Result<station::Config, crate::config::ConfigError> {
        let stationed;
        let kdl = if kdl.contains("station") {
            kdl
        } else {
            stationed = format!("{kdl}\nstation {{ id \"N7LEM\" }}");
            &stationed
        };
        parse_kdl_station_config(kdl).map(|c| c.into_config())
    }

    /// Parse, expecting the file to be accepted.
    fn accept(kdl: &str) -> station::Config {
        parse(kdl).unwrap_or_else(|e| panic!("config should be accepted: {e}"))
    }

    #[test]
    fn ssh_host_key_without_a_binding_is_accepted() {
        accept("services { ssh { host_key \"/etc/usrv/hk\" } }");
    }

    #[test]
    fn the_daemon_section_names_the_session_daemon_that_serves_telnet_and_ssh() {
        let cfg = accept("daemon { address unix \"/run/usrv/sessions.sock\" }");
        assert_eq!(
            cfg.daemon,
            Some(config::DaemonConfig {
                address: config::tnc::Address::Unix("/run/usrv/sessions.sock".into()),
            })
        );
        assert_eq!(accept("station { id \"N7LEM\" }").daemon, None);
    }

    #[test]
    fn a_spawn_service_without_a_command_is_refused_by_name() {
        assert_eq!(
            parse("services { spawn \"WX\" { address tcp \"*\" 8023 } }").unwrap_err().to_string(),
            "missing required parameter: command in spawn \"WX\""
        );
        assert_eq!(
            parse("services { spawn \"WX\" { command; address tcp \"*\" 8023 } }")
                .unwrap_err()
                .to_string(),
            "configuration does not match the schema:\n  line 1: \"command\" in services > spawn takes at least 1 value, got 0",
            "the schema refuses an empty command before the parser sees it"
        );
    }

    #[test]
    fn a_spawn_service_may_answer_on_a_tcp_port() {
        let cfg = accept(
            "services { spawn \"WX\" { command \"/usr/local/bin/wx\"; address tcp \"*\" 8023 } }",
        );
        assert_eq!(
            cfg.services.unwrap().spawn[0].address,
            vec![config::services::Address::Tcp(config::services::TcpBinding {
                addr: "[::]:8023".parse().unwrap(),
                tls: None,
            })]
        );
    }

    #[test]
    fn the_sessions_section_says_where_usrv_serves_the_session_interface() {
        let cfg = accept("sessions { address unix \"/run/usrv/sessions.sock\" }");
        assert_eq!(
            cfg.sessions,
            Some(config::SessionsConfig {
                address: config::sessions::Address::Unix("/run/usrv/sessions.sock".into()),
            })
        );
        let cfg = accept("sessions { address tcp \"127.0.0.1\" 50053 }");
        assert_eq!(
            cfg.sessions.map(|s| s.address),
            Some(config::sessions::Address::Tcp("127.0.0.1:50053".parse().unwrap()))
        );
        assert_eq!(accept("station { id \"N7LEM\" }").sessions, None);
    }

    #[test]
    fn http_rhp_enabled_without_a_binding_is_accepted() {
        accept("services { http { rhp_enabled #false } }");
    }

    #[test]
    fn a_tls_pair_missing_its_certificate_is_refused() {
        assert_eq!(
            value_error(
                r#"
services {
telnet {
    address tcp "127.0.0.1" 9000 {
        tls {
            key "/k"
        }
    }
}
}
"#,
            ),
            "missing tls.cert"
        );
    }

    #[test]
    fn a_chat_link_without_a_remote_is_refused() {
        assert_eq!(
            value_error("services { chat { link { alias \"HUB\" } } }"),
            "missing link.remote"
        );
    }

    #[test]
    fn an_address_that_cannot_be_parsed_is_reported() {
        let err = parse(
            r#"
services {
    spawn "WX" {
        command "/usr/local/bin/wx"
        address ax25 "not a callsign"
    }
}
"#,
        )
        .expect_err("an unparseable callsign is an error");
        assert!(err.to_string().contains("address ax25"), "got: {err}");
    }

    /// How a partner is reached sits beside its callsign, and a
    /// partner that says nothing is reached by NET/ROM (usrv-bdz).
    #[test]
    fn a_forward_remote_says_how_it_is_reached() {
        let doc: KdlDocument = r#"
station { id "N7LEM" }
services {
    bbs {
        forward_remote {
            id "W1AW"
            ax25 port="vhf0" via="G8BPQ-1, RELAY-7"
        }
        forward_remote {
            id "VK2DOT"
        }
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let remotes = &cfg.mail().unwrap().forward_remotes;

        assert_eq!(
            remotes[0].via,
            ForwardVia::Ax25 {
                port: "vhf0".to_owned(),
                via: vec![
                    station::Id::try_from("G8BPQ-1").unwrap(),
                    station::Id::try_from("RELAY-7").unwrap(),
                ],
            }
        );
        assert_eq!(remotes[1].via, ForwardVia::Netrom, "said nothing, so NET/ROM");
        assert_eq!(
            value_error("services { bbs { forward_remote { id \"NOSUCH\"\n ax25 port=0 } } }"),
            "ax25 port = \"0\": expected a string",
            "a port is named, and a number is not quietly read as one"
        );
    }

    #[test]
    fn a_partner_may_be_reached_by_abtp_with_a_password() {
        let doc: KdlDocument = r#"
station { id "N7LEM" }
services {
    bbs {
        forward_remote {
            id "VK2DOT"
            abtp password="s3cret" id="VK2DOT-3"
        }
        forward_remote {
            id "W1AW"
            abtp password="other"
        }
        forward_remote {
            id "G8BPQ"
        }
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let remotes = &cfg.mail().unwrap().forward_remotes;
        assert_eq!(
            remotes[0].abtp,
            Some(config::AbtpPartner {
                password: crate::types::abtp::Password::new("s3cret").unwrap(),
                id: Some(station::Id::parse("VK2DOT-3").unwrap()),
            })
        );
        assert_eq!(
            remotes[1].abtp,
            Some(config::AbtpPartner {
                password: crate::types::abtp::Password::new("other").unwrap(),
                id: None,
            })
        );
        assert_eq!(remotes[2].abtp, None);
    }

    #[test]
    fn an_abtp_block_without_a_password_is_refused() {
        let err = parse(
            r#"
services {
    bbs {
        forward_remote {
            id "VK2DOT"
            abtp password=""
        }
    }
}
"#,
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid value for forward_remote > abtp password: '' (an ABTP password is not empty)"
        );
        let err = parse(
            r#"
services {
    bbs {
        forward_remote {
            id "VK2DOT"
            abtp id="VK2DOT-3"
        }
    }
}
"#,
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid value for forward_remote > abtp: 'VK2DOT' (an abtp block names the password)"
        );
    }

    #[test]
    fn the_bbs_answers_abtp_at_its_own_address() {
        let cfg = parse(
            r#"
services {
    bbs {
        abtp {
            address ax25 "N7LEM-3"
            address netrom "LEMABT" quality=200
        }
    }
}
"#,
        )
        .unwrap();
        let abtp = cfg.services.unwrap().bbs.unwrap().abtp.unwrap();
        assert_eq!(
            abtp.address,
            vec![
                config::services::Address::Ax25 {
                    id: station::Id::parse("N7LEM-3").unwrap(),
                    ports: crate::types::config::services::Ports::Every
                },
                config::services::Address::Netrom {
                    alias: netrom::Alias::parse("LEMABT").unwrap(),
                    quality: netrom::routing::Quality::new(200).unwrap(),
                },
            ]
        );
    }

    #[test]
    fn a_netrom_address_needs_a_quality() {
        let err = parse(
            r#"
services {
    spawn "WX" {
        command "/usr/local/bin/wx"
        address netrom "WX"
    }
}
"#,
        )
        .expect_err("an alias with no quality is an error");
        assert!(err.to_string().contains("quality=N"), "got: {err}");
    }

    #[test]
    fn the_bbs_and_chat_declare_where_they_answer() {
        let sc = accept(
            r#"
services {
    bbs {
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
    }
    chat {
        address ax25 "N7LEM-4"
    }
}
"#,
        );
        let svc = sc.services.as_ref().unwrap();
        assert_eq!(svc.bbs.as_ref().unwrap().address.len(), 2);
        assert_eq!(svc.chat.as_ref().unwrap().address.len(), 1);
    }

    #[test]
    fn a_rule_is_typed_at_the_boundary() {
        let sc = accept(
            r#"
services {
    bbs {
        filters {
            fbb_filter { action "h"; msg_type "B"; from "VK*"; max_len 0 }
            fbb_filter { action "R"; msg_type "*"; max_len 5000 }
            fbb_filter { }
        }
    }
}
"#,
        );
        let rules = &sc.mail().unwrap().filters.fbb_filters;
        assert_eq!(
            rules[0],
            FbbFilterConfig {
                action: FilterResult::Hold,
                msg_type: Some(message::Type::Bulletin),
                from: "VK*".to_owned(),
                ..FbbFilterConfig::default()
            }
        );
        assert_eq!(
            rules[1],
            FbbFilterConfig {
                action: FilterResult::Reject,
                max_len: Some(5000),
                ..Default::default()
            }
        );
        assert_eq!(rules[2], FbbFilterConfig::default());
        assert_eq!(
            value_error("services { bbs { filters { fbb_filter { action \"X\" } } } }"),
            "fbb_filter action = \"X\": expected A, R or H"
        );
        assert_eq!(
            value_error("services { bbs { filters { fbb_filter { msg_type \"Q\" } } } }"),
            "fbb_filter msg_type = \"Q\": expected P, B, T or *"
        );
    }

    #[test]
    fn lifetime_overrides_are_dash_items() {
        let sc = accept(
            r#"
services {
    bbs {
        lifetime_from {
            - {
                call "VK2DOT"
                days 45
            }
        }
    }
}
"#,
        );
        let lifetime_from = &sc.mail().unwrap().lifetime_from;
        assert_eq!(lifetime_from.len(), 1);
        assert_eq!(lifetime_from[0].call, "VK2DOT");
        assert_eq!(lifetime_from[0].days, 45);
    }

    #[test]
    fn a_partner_interval_of_zero_is_no_timer_at_all() {
        let sc = accept(
            r#"
services {
    bbs {
        forward_remote {
            id "W1AW"
            fwd_interval 0
            rev_fwd_interval "45m"
            con_timeout "90s"
        }
        forward_remote {
            id "VK2DOT"
            fwd_interval "2h"
            rev_fwd_interval 0
        }
    }
}
"#,
        );
        let partners = &sc.mail().unwrap().forward_remotes;
        assert_eq!(partners[0].fwd_interval, None);
        assert_eq!(partners[0].rev_fwd_interval, Some(Duration::from_secs(45 * 60)));
        assert_eq!(partners[0].con_timeout, Duration::from_secs(90));
        assert_eq!(partners[1].fwd_interval, Some(Duration::from_secs(2 * 3600)));
        assert_eq!(partners[1].rev_fwd_interval, None);
    }

    #[test]
    fn a_beacon_interval_of_zero_is_refused() {
        assert_eq!(
            value_error(
                "station { id \"N7LEM\"; position 47.6 -122.3 }\nservices { aprs { id \"N7LEM-9\"; beacon { interval 0 } } }"
            ),
            "beacon interval = \"0\": an interval of zero never comes round: \
             leave the beacon block out to send no beacon"
        );
    }

    #[test]
    fn the_isp_is_polled_no_oftener_than_every_thirty_seconds() {
        assert_eq!(
            value_error("isp { pop3_host \"p\"; poll_interval \"10s\" }"),
            "poll_interval = \"10s\": the ISP is polled no oftener than every 30s"
        );
        assert_eq!(
            accept("isp { pop3_host \"p\"; poll_interval \"30s\" }").isp.unwrap().poll_interval,
            Duration::from_secs(30)
        );
    }

    #[test]
    fn an_isp_block_names_an_smtp_or_a_pop3_server() {
        assert_eq!(
            value_error("isp { account_name \"me\" }"),
            "missing isp smtp_host or pop3_host"
        );
        assert_eq!(
            accept("isp { smtp_host \"s\"; account_name \"me\"; account_pass \"pw\" }").isp,
            Some(IspConfig {
                smtp: Some(config::SmtpAccount {
                    host: "s".into(),
                    port: 25,
                    security: config::Security::StartTls,
                    auth_needed: false,
                    ehlo_name: None,
                }),
                pop3: None,
                account: config::Credentials { name: "me".into(), password: "pw".into() },
                gmail_mode: false,
                my_domain: None,
                poll_interval: Duration::from_secs(300),
                remote_email: None,
            })
        );
    }

    #[test]
    fn chat_is_read_from_services() {
        let sc = accept(
            r#"
services {
    chat {
        welcome "in services"
    }
}
"#,
        );
        assert_eq!(sc.services.unwrap().chat.unwrap().welcome, "in services");
    }

    #[test]
    fn a_spawn_service_declares_where_it_answers() {
        let sc = accept(
            r#"
services {
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address ax25 "N7LEM-3"
        address netrom "WX" quality=200
    }
}
"#,
        );
        let spawn = &sc.services.as_ref().unwrap().spawn;
        assert_eq!(spawn.len(), 1);
        assert_eq!(spawn[0].name.as_str(), "WX");
        assert_eq!(spawn[0].program.as_path(), std::path::Path::new("/usr/local/bin/wx"));
        assert_eq!(spawn[0].address.len(), 2);
    }

    #[test]
    fn a_gateway_service_names_the_call_it_places_and_where_it_answers() {
        use config::services::{Address, GatewayCall, GatewayServiceConfig, Name};
        let id = |s: &str| station::Id::parse(s).unwrap();
        let sc = accept(
            r#"
services {
    gateway "RMS" {
        call ax25 "GB7XYZ-10" port="hf0" via="RELAY,WIDE1-1"
        address ax25 "N7LEM-10"
    }
    gateway "DX" {
        call netrom "DOTNOD"
        address ax25 "N7LEM-11"
    }
}
"#,
        );
        assert_eq!(
            sc.services.as_ref().unwrap().gateway,
            vec![
                GatewayServiceConfig {
                    name: Name::parse("RMS").unwrap(),
                    call: GatewayCall::Ax25 {
                        port: "hf0".to_owned(),
                        dst: id("GB7XYZ-10"),
                        via: vec![id("RELAY"), id("WIDE1-1")],
                    },
                    address: vec![Address::Ax25 {
                        id: id("N7LEM-10"),
                        ports: crate::types::config::services::Ports::Every
                    }],
                },
                GatewayServiceConfig {
                    name: Name::parse("DX").unwrap(),
                    call: GatewayCall::Netrom { dst: id("DOTNOD") },
                    address: vec![Address::Ax25 {
                        id: id("N7LEM-11"),
                        ports: crate::types::config::services::Ports::Every
                    }],
                },
            ]
        );
        let err = parse("services { gateway \"RMS\" { address ax25 \"N7LEM-10\" } }").unwrap_err();
        assert_eq!(
            err.to_string(),
            "missing required parameter: services > gateway \"RMS\" > call"
        );
    }

    #[test]
    fn an_ax25_address_may_answer_on_some_ports_only() {
        use config::services::{Address, Ports};
        let sc = accept(
            r#"services { spawn "WX" { command "/usr/local/bin/wx"; address ax25 "N7LEM-3" ports="vhf0, udp0" } }"#,
        );
        assert_eq!(
            sc.services.unwrap().spawn[0].address,
            vec![Address::Ax25 {
                id: station::Id::parse("N7LEM-3").unwrap(),
                ports: Ports::Only(vec!["vhf0".to_owned(), "udp0".to_owned()]),
            }]
        );
        let err = parse(
            r#"services { spawn "WX" { command "/usr/local/bin/wx"; address ax25 "N7LEM-3" ports=" , " } }"#,
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid value for address ax25 N7LEM-3 ports: ' , ' (ports are named, separated by commas)"
        );
    }

    #[test]
    fn a_legacy_application_block_is_no_longer_a_service() {
        let err = parse("services { application \"WX\" { command \"/usr/local/bin/wx\" } }")
            .expect_err("application blocks are gone");
        assert!(err.to_string().contains(r#"unknown key "application" in services"#), "got: {err}");
    }

    #[test]
    fn a_misspelled_key_is_rejected_with_its_line_and_a_suggestion() {
        let err = parse(
            r#"station {
    locater "FN20xx"
}
"#,
        )
        .expect_err("misspelled key");
        assert_eq!(
            err.to_string(),
            "configuration does not match the schema:\n  line 2: unknown key \"locater\" \
             in station (did you mean \"locator\"?)"
        );
    }

    #[test]
    fn a_terminal_listener_says_who_may_transmit_without_proving_a_callsign() {
        use config::Transmit;
        let parse = |telnet: &str| {
            let doc: KdlDocument = format!(
                "station {{ id \"N7LEM\" }}\nservices {{\n  telnet {{\n    address tcp \"127.0.0.1\" 8010\n{telnet}\n  }}\n}}"
            )
            .parse()
            .unwrap();
            parse_station_config(&doc).map(|cfg| cfg.services.unwrap().telnet.unwrap().transmit)
        };
        assert_eq!(
            parse("").unwrap(),
            Transmit::Local,
            "a listener says nothing, so only loopback"
        );
        assert_eq!(parse("    transmit \"anyone\"").unwrap(), Transmit::Anyone);
        assert_eq!(parse("    transmit \"proved\"").unwrap(), Transmit::Proved);
        assert_eq!(
            parse("    transmit \"sometimes\"").unwrap_err().to_string(),
            "invalid value for services > telnet > transmit: 'sometimes' (\"sometimes\" is not one of anyone, local, proved)"
        );
    }

    #[test]
    fn a_partner_that_takes_no_blocks_is_forwarded_mbl_style() {
        let partner = |block: &str| {
            let doc: KdlDocument = format!(
                "station {{ id \"N7LEM\" }}\nservices {{ bbs {{ forward_remote {{\n  id \"W1AW\"\n{block}\n}} }} }}"
            )
            .parse()
            .unwrap();
            parse_station_config(&doc).map(|cfg| cfg.mail().unwrap().forward_remotes[0].forwarding)
        };
        assert_eq!(partner("").unwrap(), config::Forwarding::Fbb, "FBB unless told otherwise");
        assert_eq!(partner("  mbl").unwrap(), config::Forwarding::Mbl { ctrl_z: false });
        assert_eq!(
            partner("  mbl ctrl_z=#true").unwrap(),
            config::Forwarding::Mbl { ctrl_z: true }
        );
        assert_eq!(
            partner("  mbl\n  allow_b1 #true").unwrap_err().to_string(),
            "invalid value for forward_remote > mbl: 'mbl' (a partner forwarded MBL style takes \
             no compressed body, so it offers neither allow_b1 nor allow_b2)"
        );
    }
}
