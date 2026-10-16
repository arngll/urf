// SPDX-License-Identifier: ISC

//! Parses a [`KdlDocument`] into a [`crate::config::Config`].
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

use crate::config;
use crate::config::{
    ChatLinkConfig, FbbFilterConfig, FilterResult, ForwardRemoteConfig, ForwardVia, IspConfig,
    LifetimeOverride, MailConfig, RelayConfig,
};
use crate::types::message;
use crate::types::netrom;
use crate::types::station;

use crate::config::ConfigError;
use crate::kdl::{
    duration_of, integer_of, kdl_bool, kdl_char, kdl_children, kdl_duration, kdl_node, kdl_str,
    kdl_u16, kdl_u32, kdl_usize, nodes_named, ranged, shown, string_of,
};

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
    crate::kdl::invalid(key, value, reason).into()
}

fn station_id_of(key: &str, s: &str) -> Result<station::Id, ConfigError> {
    station::Id::parse(s).map_err(|e| invalid(key, s, format!("not a callsign: {e}")))
}

/// The items of a comma-separated list, trimmed, with empty ones dropped.
fn comma_list(text: &str) -> impl Iterator<Item = &str> {
    text.split(',').map(str::trim).filter(|item| !item.is_empty())
}

fn port_of(key: &str, text: &str) -> Result<crate::types::port::Name, ConfigError> {
    crate::types::port::Name::parse(text).map_err(|e| invalid(key, text, e.to_string()))
}

fn port_list(key: &str, text: &str) -> Result<Vec<crate::types::port::Name>, ConfigError> {
    comma_list(text).map(|name| port_of(key, name)).collect()
}

/// A comma-separated list of station IDs, each read as `key` says.
fn station_list(key: &str, text: &str) -> Result<Vec<station::Id>, ConfigError> {
    comma_list(text).map(|call| station_id_of(key, call)).collect()
}

/// Parse a `station::Id` from a string-valued node.
fn kdl_station_id(doc: &KdlDocument, key: &str) -> Result<Option<station::Id>, ConfigError> {
    kdl_str(doc, key)?.map(|s| station_id_of(key, &s)).transpose()
}

fn kdl_netrom_alias(
    doc: &KdlDocument,
    key: &str,
    name: &str,
) -> Result<Option<netrom::Alias>, ConfigError> {
    kdl_str(doc, key)?
        .map(|s| netrom::Alias::parse(&s).map_err(|e| invalid(name, &s, e.to_string())))
        .transpose()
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
            string_of(key, value).map_err(ConfigError::from)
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

fn node_u16_args(node: &KdlNode, key: &str) -> Result<Vec<u16>, ConfigError> {
    node.entries()
        .iter()
        .filter(|e| e.name().is_none())
        .map(|e| {
            integer_of(key, e.value())
                .and_then(|n| ranged(key, n, 0, u16::MAX.into()))
                .map_err(ConfigError::from)
        })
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
// Per-struct parsers
// ---------------------------------------------------------------------------

fn parse_station_stanza(doc: &KdlDocument) -> Result<config::StationConfig, ConfigError> {
    let mut cfg = config::StationConfig {
        position: parse_position(doc)?,
        password_hash: parse_password_hash(doc)?,
        ..config::StationConfig::new(parse_station_id(doc)?)
    };
    override_station_fields(doc, &mut cfg)?;
    Ok(cfg)
}

fn override_station_fields(
    doc: &KdlDocument,
    cfg: &mut config::StationConfig,
) -> Result<(), ConfigError> {
    cfg.ctext = kdl_str(doc, "ctext")?.filter(|text| !text.is_empty());
    set_str!(doc, cfg, info);
    set_str!(doc, cfg, locator);
    cfg.max_data_wait = kdl_duration(doc, "max_data_wait")?.unwrap_or(cfg.max_data_wait);
    Ok(())
}

fn parse_station_id(doc: &KdlDocument) -> Result<station::Id, ConfigError> {
    kdl_station_id(doc, "id")?.ok_or_else(|| ConfigError::Missing("station.id".to_string()))
}

fn parse_password_hash(station: &KdlDocument) -> Result<argon2::Params, ConfigError> {
    use argon2::Params;
    let Some(doc) = kdl_children(station, "password_hash") else {
        return Ok(Params::DEFAULT);
    };
    let m = kdl_u32(doc, "memory_kib")?.unwrap_or(Params::DEFAULT_M_COST);
    let t = kdl_u32(doc, "passes")?.unwrap_or(Params::DEFAULT_T_COST);
    let p = kdl_u32(doc, "lanes")?.unwrap_or(Params::DEFAULT_P_COST);
    Params::new(m, t, p, None)
        .map_err(|e| invalid("station.password_hash", format!("m={m},t={t},p={p}"), e.to_string()))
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

fn parse_telemetry_config(
    doc: &KdlDocument,
) -> Result<crate::telemetry::TelemetryConfig, ConfigError> {
    let mut cfg = crate::telemetry::TelemetryConfig {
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

fn parse_aprs_config(doc: &KdlDocument) -> Result<config::AprsConfig, ConfigError> {
    Ok(config::AprsConfig {
        address: session_interface(doc, "services.aprs")?,
        icon_file: kdl_str(doc, "icon_file")?,
    })
}

fn positional_values<'a>(doc: &'a KdlDocument, key: &str) -> impl Iterator<Item = &'a KdlValue> {
    kdl_node(doc, key)
        .map(|node| node.entries().iter().filter(|e| e.name().is_none()).map(kdl::KdlEntry::value))
        .into_iter()
        .flatten()
}

fn positional_strings(doc: &KdlDocument, key: &str) -> Result<Vec<String>, ConfigError> {
    positional_values(doc, key)
        .map(|value| string_of(key, value).map_err(ConfigError::from))
        .collect()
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

/// The hierarchical address a stanza names, read as the routing tables
/// read it; nothing said is nothing.
fn hierarchical_address(
    doc: &KdlDocument,
    four_char_continents: bool,
) -> Result<Option<crate::types::ha::Address>, ConfigError> {
    kdl_str(doc, "hierarchical_address")?
        .filter(|text| !text.is_empty())
        .map(|text| {
            crate::types::ha::Address::of_route(&text, four_char_continents).ok_or_else(|| {
                invalid(
                    "hierarchical_address",
                    &text,
                    "expected a hierarchical address such as W1AW.CT.USA.NA",
                )
            })
        })
        .transpose()
}

fn parse_mail_config(doc: &KdlDocument) -> Result<MailConfig, ConfigError> {
    let four_char_continents = kdl_bool(doc, "four_char_continents")?.unwrap_or(false);
    let listener = |name: &str| -> Result<Option<config::services::Bindings>, ConfigError> {
        match kdl_children(doc, name) {
            Some(d) => parse_tcp_bindings(d),
            None => Ok(None),
        }
    };
    let mut cfg = MailConfig {
        otp_keyphrase: kdl_str(doc, "otp_keyphrase")?,
        operator: kdl_station_id(doc, "operator")?,
        lifetimes: config::Lifetimes {
            personal: kdl_u32(doc, "personal_lifetime_days")?.unwrap_or(30),
            bulletin: kdl_u32(doc, "bulletin_lifetime_days")?.unwrap_or(30),
            traffic: kdl_u32(doc, "traffic_lifetime_days")?.unwrap_or(30),
            bid: kdl_u32(doc, "bid_lifetime_days")?.unwrap_or(60),
            max_age: kdl_u32(doc, "max_age_days")?.unwrap_or(30),
            from: parse_lifetime_override_list(doc, "lifetime_from")?,
            to: parse_lifetime_override_list(doc, "lifetime_to")?,
            at: parse_lifetime_override_list(doc, "lifetime_at")?,
        },
        forward_remotes: kdl_collect_singular(doc, "forward_remote", |doc| {
            parse_forward_remote_config(doc, four_char_continents)
        })?,
        filters: kdl_children(doc, "filters")
            .map(parse_mail_filter_config)
            .transpose()?
            .unwrap_or_default(),
        autofwd: kdl_children(doc, "autofwd")
            .map(parse_autofwd_config)
            .transpose()?
            .unwrap_or_default(),
        address: parse_address_block(doc)?,
        listeners: config::Listeners {
            smtp: listener("smtp")?.map(|tcp| config::SmtpConfig { tcp }),
            pop3: listener("pop3")?.map(|tcp| config::Pop3Config { tcp }),
            nntp: listener("nntp")?.map(|tcp| config::NntpConfig { tcp }),
            imap: listener("imap")?.map(|tcp| config::ImapConfig { tcp }),
            ftp: kdl_children(doc, "ftp").map(parse_ftp).transpose()?.flatten(),
        },
        maint: kdl_node(doc, "maint").map(parse_maint).transpose()?,
        beacon: kdl_children(doc, "beacon").map(parse_mail_beacon).transpose()?,
        ..Default::default()
    };
    if let Some(dir) = kdl_str(doc, "data_dir")? {
        cfg.data_dir = dir.into();
    }
    set_bool!(doc, cfg, wp_enabled);
    cfg.wp_broadcast_to = nodes_named(doc, "wp_broadcast_to")
        .map(|node| {
            let value =
                node.get(0).ok_or_else(|| invalid("wp_broadcast_to", "", "expected a value"))?;
            let text = string_of("wp_broadcast_to", value)?;
            text.parse()
                .map_err(|e: config::NotAnAddress| invalid("wp_broadcast_to", &text, e.to_string()))
        })
        .collect::<Result<_, _>>()?;
    set_bool!(doc, cfg, srp);
    cfg.hierarchical_address = hierarchical_address(doc, four_char_continents)?;
    cfg.four_char_continents = four_char_continents;
    set_bool!(doc, cfg, forward_personal_to_many);
    set_bool!(doc, cfg, sys_messages_to_sysop);
    if let Some(d) = kdl_children(doc, "abtp") {
        cfg.abtp = Some(config::services::AbtpService { address: parse_address_block(d)? });
    }
    Ok(cfg)
}

fn parse_maint(node: &KdlNode) -> Result<config::MaintConfig, ConfigError> {
    let mut maint = config::MaintConfig::default();
    let Some(children) = node.children() else {
        return Ok(maint);
    };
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
    Ok(maint)
}

fn parse_mail_beacon(doc: &KdlDocument) -> Result<config::MailBeaconConfig, ConfigError> {
    let every = kdl_duration(doc, "every")?
        .ok_or_else(|| ConfigError::Missing("services.bbs.beacon.every".to_string()))?;
    if every.is_zero() {
        return Err(invalid(
            "beacon every",
            "0",
            "an interval of zero never comes round: leave the beacon block out \
             to send no beacon",
        ));
    }
    Ok(config::MailBeaconConfig {
        every,
        ports: match kdl_node(doc, "port") {
            Some(_) => positional_strings(doc, "port")?
                .iter()
                .map(|name| port_of("port", name))
                .collect::<Result<_, _>>()?,
            None => Vec::new(),
        },
        headers: kdl_bool(doc, "headers")?.unwrap_or(true),
        mail_for: kdl_bool(doc, "mail_for")?.unwrap_or(true),
    })
}

fn parse_ftp(doc: &KdlDocument) -> Result<Option<config::FtpConfig>, ConfigError> {
    let Some(tcp) = parse_tcp_bindings(doc)? else {
        return Ok(None);
    };
    let passive_ports = match kdl_node(doc, "passive_ports") {
        Some(n) => match node_u16_args(n, "passive_ports")?.as_slice() {
            [lo, hi] => (*lo, *hi),
            _ => return Err(invalid("passive_ports", "", "expected a low and a high port")),
        },
        None => config::FtpConfig::default_passive_ports(),
    };
    Ok(Some(config::FtpConfig { tcp, passive_ports }))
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

fn service_name(node: &KdlNode, kind: &str) -> Result<config::services::Name, ConfigError> {
    let text = node.get(0).and_then(KdlValue::as_string).unwrap_or_default();
    config::services::Name::parse(text).map_err(|e| invalid(kind, text, e.to_string()))
}

/// Parse a `spawn "NAME" { command "prog" "arg"; address ... }` node.
fn parse_spawn_service(
    name: config::services::Name,
    doc: &KdlDocument,
) -> Result<config::services::SpawnServiceConfig, ConfigError> {
    let (program, args) = parse_command_node(name.as_str(), doc)?;
    let program = config::services::Program::parse(program)
        .map_err(|e| invalid(&format!("command in spawn \"{name}\""), "", e.to_string()))?;
    Ok(config::services::SpawnServiceConfig {
        attach: parse_attach(&name, doc)?,
        name,
        program,
        args,
        address: parse_address_block(doc)?,
    })
}

fn parse_attach(
    name: &config::services::Name,
    doc: &KdlDocument,
) -> Result<config::services::Attach, ConfigError> {
    use config::services::Attach;
    let Some(node) = kdl_node(doc, "attach") else { return Ok(Attach::default()) };
    let key = format!("spawn \"{name}\" attach");
    let kind =
        node.entries().iter().find(|e| e.name().is_none()).and_then(|e| e.value().as_string());
    let signals = node
        .get("signals")
        .map(|v| v.as_bool().ok_or_else(|| invalid(&key, v, "signals is #true or #false")))
        .transpose()?;
    match (kind, signals) {
        (Some("tty"), None) => Ok(Attach::Tty),
        (Some("socket"), None) => Ok(Attach::Socket),
        (Some("pty"), signals) => Ok(Attach::Pty { signals: signals.unwrap_or(true) }),
        (Some(kind @ ("tty" | "socket")), Some(_)) => {
            Err(invalid(&key, kind, "only a pty takes signals="))
        }
        (kind, _) => Err(invalid(&key, kind.unwrap_or(""), "is tty, socket or pty")),
    }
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
    let callsign = |text: &str| station_id_of("gateway call", text);
    let call = match positional.as_slice() {
        ["ax25", dst] => {
            let port = node
                .get("port")
                .and_then(KdlValue::as_string)
                .ok_or_else(|| invalid("gateway call ax25", *dst, "needs port=\"name\""))?
                .to_owned();
            let via = match node.get("via").and_then(KdlValue::as_string) {
                Some(list) => station_list("gateway call via", list)?,
                None => Vec::new(),
            };
            GatewayCall::Ax25 {
                port: port_of("gateway call ax25 port", &port)?,
                dst: callsign(dst)?,
                via,
            }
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
                        let named = port_list("address ax25 ports", list)?;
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
    nodes_named(doc, "beacon").map(parse_beacon).collect()
}

fn parse_beacon(node: &KdlNode) -> Result<config::services::BeaconConfig, ConfigError> {
    let text = node
        .get(0)
        .and_then(KdlValue::as_string)
        .ok_or_else(|| ConfigError::Missing("beacon text".into()))?
        .to_owned();
    let to = beacon_station(node, "to")?.ok_or_else(|| ConfigError::Missing("beacon to".into()))?;
    let via = beacon_property(node, "via")
        .map(|path| station_list("beacon via", &path))
        .transpose()?
        .unwrap_or_default();
    let ports = beacon_property(node, "port")
        .map(|named| port_list("beacon port", &named))
        .transpose()?
        .unwrap_or_default();
    let every = beacon_property(node, "every")
        .ok_or_else(|| ConfigError::Missing("beacon every".into()))
        .and_then(|s| duration_of("beacon every", &s).map_err(ConfigError::from))?;
    Ok(config::services::BeaconConfig {
        name: beacon_property(node, "name").unwrap_or_else(|| to.to_string()),
        from: beacon_station(node, "from")?,
        to,
        via,
        ports,
        every,
        text,
    })
}

fn beacon_property(node: &KdlNode, key: &str) -> Option<String> {
    node.get(key).and_then(|v| v.as_string()).map(str::to_owned)
}

fn beacon_station(node: &KdlNode, key: &str) -> Result<Option<station::Id>, ConfigError> {
    beacon_property(node, key)
        .map(|s| {
            station::Id::parse(&s).map_err(|e| invalid(&format!("beacon {key}"), s, e.to_string()))
        })
        .transpose()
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
    let tls = node.children().and_then(|c| kdl_children(c, "tls")).map(binding_tls).transpose()?;
    Ok(config::services::TcpBinding { addr, tls })
}

fn binding_tls(doc: &KdlDocument) -> Result<config::services::Tls, ConfigError> {
    match (kdl_str(doc, "cert")?, kdl_str(doc, "key")?) {
        (None, None) => Ok(config::services::Tls::Station),
        (Some(cert), Some(key)) => Ok(config::services::Tls::Own(config::services::TlsConfig {
            cert: cert.into(),
            key: key.into(),
        })),
        (None, Some(_)) => Err(ConfigError::Missing("tls.cert".to_string())),
        (Some(_), None) => Err(ConfigError::Missing("tls.key".to_string())),
    }
}

type TlsAndServices = (Option<config::Tls>, Option<config::services::ServicesConfig>);

fn tls_and_services(doc: &KdlDocument) -> Result<TlsAndServices, ConfigError> {
    let tls = kdl_children(doc, "tls").map(parse_tls_config).transpose()?.flatten();
    let services =
        kdl_children(doc, "services").map(|d| services_section(d, tls.as_ref())).transpose()?;
    Ok((tls, services))
}

fn services_section(
    doc: &KdlDocument,
    tls: Option<&config::Tls>,
) -> Result<config::services::ServicesConfig, ConfigError> {
    let services = parse_services(doc)?;
    let presenting = |binding: &&config::services::TcpBinding| {
        binding.tls == Some(config::services::Tls::Station)
    };
    if tls.is_none()
        && let Some(binding) = services.bindings().find(presenting)
    {
        return Err(ConfigError::InvalidValue {
            key: "address tcp".to_string(),
            value: binding.addr.to_string(),
            reason: "its tls presents the station's certificate, and there is no tls section"
                .to_string(),
        });
    }
    Ok(services)
}

fn parse_chat_link_config(doc: &KdlDocument) -> Result<ChatLinkConfig, ConfigError> {
    let remote = kdl_station_id(doc, "remote")?
        .ok_or_else(|| ConfigError::Missing("link.remote".to_string()))?;
    let alias = kdl_netrom_alias(doc, "alias", "link.alias")?;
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
        Some(value) => station_list("ax25 via", &string_of("ax25 via", value)?)?,
    };
    Ok(ForwardVia::Ax25 { port: port_of("ax25 port", &port)?, via })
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
    let password = if let Some(password) = named("password") {
        crate::types::abtp::Password::new(password)
            .map_err(|e| invalid("forward_remote > abtp password", password, e.to_string()))?
    } else {
        let id = kdl_str(doc, "id")?.unwrap_or_default();
        return Err(invalid(
            "forward_remote > abtp",
            &id,
            "an abtp block names the password".into(),
        ));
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

fn parse_forward_remote_config(
    doc: &KdlDocument,
    four_char_continents: bool,
) -> Result<ForwardRemoteConfig, ConfigError> {
    let id = kdl_station_id(doc, "id")?
        .ok_or_else(|| ConfigError::Missing("forward_remote.id".to_string()))?;
    let mut cfg = ForwardRemoteConfig {
        via: parse_forward_via(doc)?,
        abtp: parse_abtp_partner(doc)?,
        ..ForwardRemoteConfig::new(id)
    };
    set_bool!(doc, cfg, enabled);
    cfg.to_calls =
        kdl_string_list(doc, "to_calls")?.iter().map(|call| call.as_str().into()).collect();
    cfg.at_calls = kdl_string_list(doc, "at_calls")?
        .iter()
        .map(|call| {
            call.parse().map_err(|e: config::NotAnAtCall| invalid("at_calls", call, e.to_string()))
        })
        .collect::<Result<_, _>>()?;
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
    cfg.hierarchical_address = hierarchical_address(doc, four_char_continents)?;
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
    let pattern = |key| kdl_str(doc, key).map(|value| value.filter(|s| !s.is_empty()));
    cfg.from = pattern("from")?;
    cfg.at = pattern("at")?;
    cfg.to = pattern("to")?;
    cfg.bid = pattern("bid")?;
    if let Some(len) = kdl_usize(doc, "min_len")? {
        cfg.min_len = (len > 0).then_some(len);
    }
    Ok(cfg)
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

/// One of an enum's variants named at `key`, when the stanza names
/// one; `place` is where the stanza is, as an error names it.
fn variant<T: std::str::FromStr + strum::VariantNames>(
    doc: &KdlDocument,
    place: &str,
    key: &str,
) -> Result<Option<T>, ConfigError> {
    kdl_str(doc, key)?
        .map(|value| {
            value.parse().map_err(|_| ConfigError::InvalidValue {
                key: format!("{place} > {key}"),
                reason: format!("{value:?} is not one of {}", T::VARIANTS.join(", ")),
                value,
            })
        })
        .transpose()
}

fn parse_isp_config(doc: &KdlDocument) -> Result<IspConfig, ConfigError> {
    let account = match kdl_str(doc, "account_name")? {
        None => None,
        Some(name) => Some(config::Credentials {
            name,
            password: kdl_str(doc, "account_pass")?.unwrap_or_default(),
        }),
    };
    let login_for = |what: &str| {
        account.clone().ok_or_else(|| ConfigError::Missing(format!("isp account_name for {what}")))
    };
    let smtp = match kdl_str(doc, "smtp_host")? {
        None => None,
        Some(host) => {
            let port = kdl_u16(doc, "smtp_port")?.unwrap_or(25);
            Some(config::SmtpAccount {
                host,
                port,
                security: variant(doc, "isp", "smtp_tls")?
                    .unwrap_or_else(|| config::Security::for_port(port)),
                login: if kdl_bool(doc, "auth_needed")?.unwrap_or(false) {
                    Some(login_for("auth_needed")?)
                } else {
                    None
                },
                ehlo_name: kdl_str(doc, "ehlo_name")?.unwrap_or_else(|| "ubb".to_owned()),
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
                security: variant(doc, "isp", "pop3_tls")?
                    .unwrap_or_else(|| config::Security::for_port(port)),
                login: login_for("pop3_host")?,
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
        gmail_mode: kdl_bool(doc, "gmail_mode")?.unwrap_or(false),
        my_domain: kdl_str(doc, "my_domain")?.unwrap_or_else(|| "ubb.local".to_owned()),
        poll_interval,
        remote_email: kdl_str(doc, "remote_email")?,
    })
}

fn parse_services(doc: &KdlDocument) -> Result<config::services::ServicesConfig, ConfigError> {
    let mut svc = config::services::ServicesConfig::default();
    if let Some(d) = kdl_children(doc, "telnet")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        let transmit = variant(d, "services > telnet", "transmit")?.unwrap_or_default();
        svc.telnet = Some(config::TelnetConfig { tcp, transmit });
    }
    if let Some(d) = kdl_children(doc, "ssh")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        let host_key = kdl_str(d, "host_key")?.map(std::path::PathBuf::from);
        let transmit = variant(d, "services > ssh", "transmit")?.unwrap_or_default();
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
        svc.aprs = Some(parse_aprs_config(d)?);
    }
    if kdl_children(doc, "upnp").is_some() {
        svc.upnp = Some(config::UpnpConfig {});
    }
    Ok(svc)
}

// ---------------------------------------------------------------------------
// The station's identity and routes, for packetd
// ---------------------------------------------------------------------------

fn positional<'a>(node: &'a KdlNode, key: &str) -> Result<&'a str, ConfigError> {
    node.entries()
        .iter()
        .find(|e| e.name().is_none())
        .and_then(|e| e.value().as_string())
        .ok_or_else(|| ConfigError::Missing(key.to_owned()))
}

fn named_string<'a>(node: &'a KdlNode, key: &str, name: &str) -> Result<&'a str, ConfigError> {
    node.get(name)
        .and_then(KdlValue::as_string)
        .ok_or_else(|| ConfigError::Missing(format!("{key} {name}")))
}

fn port_named(key: &str, text: &str) -> Result<crate::types::port::Name, ConfigError> {
    crate::types::port::Name::parse(text).map_err(|e| invalid(key, text, e.to_string()))
}

fn parse_netrom_station(doc: &KdlDocument) -> Result<config::NetromStation, ConfigError> {
    let id = kdl_station_id(doc, "id")?.ok_or_else(|| ConfigError::Missing("netrom id".into()))?;
    let routes =
        nodes_named(doc, "route").map(parse_netrom_route).collect::<Result<Vec<_>, _>>()?;
    Ok(config::NetromStation { id, routes })
}

fn parse_netrom_route(node: &KdlNode) -> Result<config::NetromRoute, ConfigError> {
    const KEY: &str = "netrom route";
    let neighbour = station_id_of(KEY, positional(node, KEY)?)?;
    let port = port_named(KEY, named_string(node, KEY, "port")?)?;
    let quality =
        node.get("quality").ok_or_else(|| ConfigError::Missing(format!("{KEY} quality")))?;
    let quality = quality
        .as_integer()
        .and_then(|q| u8::try_from(q).ok())
        .ok_or_else(|| invalid(KEY, quality, "a quality is 0 to 255"))?;
    let inp3 = match node.get("inp3") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| invalid(KEY, v, "inp3 is #true or #false"))?,
    };
    Ok(config::NetromRoute { neighbour, port, quality, inp3 })
}

fn x121(key: &str, text: &str) -> Result<crate::types::rose::Address, ConfigError> {
    crate::types::rose::Address::parse(text).map_err(|e| invalid(key, text, e.to_string()))
}

fn parse_rose_station(doc: &KdlDocument) -> Result<config::RoseStation, ConfigError> {
    let callsign = kdl_station_id(doc, "callsign")?
        .ok_or_else(|| ConfigError::Missing("rose callsign".into()))?;
    let addresses = nodes_named(doc, "address")
        .map(|node| x121("rose address", positional(node, "rose address")?))
        .collect::<Result<Vec<_>, _>>()?;
    let routes = nodes_named(doc, "route").map(parse_rose_route).collect::<Result<Vec<_>, _>>()?;
    Ok(config::RoseStation { callsign, addresses, routes })
}

fn parse_rose_route(node: &KdlNode) -> Result<config::RoseRoute, ConfigError> {
    const KEY: &str = "rose route";
    let digits = positional(node, KEY)?;
    let length = u8::try_from(digits.len())
        .ok()
        .filter(|n| (1..=10).contains(n) && digits.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| invalid(KEY, digits, "a prefix is 1 to 10 digits"))?;
    let prefix = x121(KEY, &format!("{digits:0<10}"))?;
    let digits = match node.get("mask") {
        None => config::RoseDigits::new(length),
        Some(mask) => {
            mask.as_integer().and_then(|m| u8::try_from(m).ok()).and_then(config::RoseDigits::new)
        }
    }
    .ok_or_else(|| {
        invalid(
            KEY,
            node.get("mask").map_or(String::new(), ToString::to_string),
            "a mask is 0 to 10 digits",
        )
    })?;
    let neighbour = station_id_of(KEY, named_string(node, KEY, "via")?)?;
    let port = port_named(KEY, named_string(node, KEY, "port")?)?;
    Ok(config::RoseRoute { prefix, digits, neighbour, port })
}

fn parse_arngll(doc: &KdlDocument) -> Result<crate::types::arngll::Address, ConfigError> {
    let text =
        kdl_str(doc, "address")?.ok_or_else(|| ConfigError::Missing("arngll address".into()))?;
    crate::types::arngll::Address::parse(&text)
        .map_err(|e| invalid("arngll address", &text, e.to_string()))
}

fn parse_port_identity(node: &KdlNode) -> Result<config::PortIdentity, ConfigError> {
    let name = port_named("port", positional(node, "port")?)?;
    let key = format!("port {name}");
    let mut port = config::PortIdentity { name, callsign: None, digipeat: Vec::new() };
    let Some(doc) = node.children() else { return Ok(port) };
    port.callsign = kdl_station_id(doc, "callsign")?;
    for digipeat in nodes_named(doc, "digipeat") {
        for entry in digipeat.entries() {
            let text = entry
                .value()
                .as_string()
                .ok_or_else(|| invalid(&key, entry.value(), "a digipeat address is a callsign"))?;
            port.digipeat.push(station_id_of(&format!("{key} digipeat"), text)?);
        }
    }
    Ok(port)
}

// ---------------------------------------------------------------------------
// Top-level crate::config::Config parser
// ---------------------------------------------------------------------------

/// Parse a [`KdlDocument`] into a [`crate::config::Config`].
pub(crate) fn parse_station_config(
    doc: &KdlDocument,
) -> Result<crate::config::Config, ConfigError> {
    let Some(station_doc) = kdl_children(doc, "station") else {
        return Err(ConfigError::Missing("station.id".to_string()));
    };
    let station = parse_station_stanza(station_doc)?;
    let (tls, services) = tls_and_services(doc)?;
    let mut cfg = crate::config::Config {
        station,
        netrom: kdl_children(doc, "netrom").map(parse_netrom_station).transpose()?,
        rose: kdl_children(doc, "rose").map(parse_rose_station).transpose()?,
        arngll: kdl_children(doc, "arngll").map(parse_arngll).transpose()?,
        ports: nodes_named(doc, "port").map(parse_port_identity).collect::<Result<_, _>>()?,
        tls,
        services,
        telemetry: kdl_children(doc, "telemetry")
            .map(parse_telemetry_config)
            .transpose()?
            .unwrap_or_default(),
        isp: kdl_children(doc, "isp").map(parse_isp_config).transpose()?,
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
                crate::listen::Listen::Unix(path.into())
            }
            _ => crate::listen::Listen::Tcp(parse_tcp_binding_node(node)?.addr),
        };
        cfg.sessions = Some(config::SessionsConfig { address });
    }
    // A section that names no address is a configuration error rather
    // than an unattached station: the operator asked for packetd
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
mod tests;
