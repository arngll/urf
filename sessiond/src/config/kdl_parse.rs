// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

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

use std::collections::HashMap;
use std::time::Duration;

use kdl::{KdlDocument, KdlNode, KdlValue};

use crate::types::config;
use crate::types::config::{
    AprsPathAlias, ChatLinkConfig, FbbFilterConfig, ForwardRemoteConfig, ForwardVia,
    GpsSourceConfig, IspConfig, LifetimeOverride, MailConfig, MqttConfig, Passcode, RelayConfig,
    TncEmuPortConfig, UpnpMapping,
};
use crate::types::netrom;
use crate::types::station;

use crate::types::config::ConfigBuildError;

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

/// Set a `u8` field from KDL if present.
macro_rules! set_u8 {
    ($doc:expr, $cfg:expr, $field:ident) => {
        if let Some(v) = kdl_u8($doc, stringify!($field))? {
            $cfg.$field = v;
        }
    };
}

/// Set a `u16` field from KDL if present.
macro_rules! set_u16 {
    ($doc:expr, $cfg:expr, $field:ident) => {
        if let Some(v) = kdl_u16($doc, stringify!($field))? {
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

/// Set a `u64` field from KDL if present.
macro_rules! set_u64 {
    ($doc:expr, $cfg:expr, $field:ident) => {
        if let Some(v) = kdl_u64($doc, stringify!($field))? {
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
macro_rules! set_station_id {
    ($doc:expr, $cfg:expr, $field:ident) => {
        if let Some(id) = kdl_station_id($doc, stringify!($field))? {
            $cfg.$field = Some(id);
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
// Builder field-setting macros
// ---------------------------------------------------------------------------
//
// Parallel to the `set_*` macros above, these populate a `derive_builder`
// builder via its setter methods instead of assigning struct fields directly.

/// Set a `String` builder field from KDL if present.
macro_rules! bset_str {
    ($doc:expr, $b:expr, $field:ident) => {
        if let Some(v) = kdl_str($doc, stringify!($field))? {
            $b.$field(v);
        }
    };
}

/// Set a `bool` builder field from KDL if present.
macro_rules! bset_bool {
    ($doc:expr, $b:expr, $field:ident) => {
        if let Some(v) = kdl_bool($doc, stringify!($field))? {
            $b.$field(v);
        }
    };
}

/// Set a `u16` builder field from KDL if present.
macro_rules! bset_u16 {
    ($doc:expr, $b:expr, $field:ident) => {
        if let Some(v) = kdl_u16($doc, stringify!($field))? {
            $b.$field(v);
        }
    };
}

/// Set a `u32` builder field from KDL if present.
macro_rules! bset_u32 {
    ($doc:expr, $b:expr, $field:ident) => {
        if let Some(v) = kdl_u32($doc, stringify!($field))? {
            $b.$field(v);
        }
    };
}

/// Set a `usize` builder field from KDL if present.
macro_rules! bset_usize {
    ($doc:expr, $b:expr, $field:ident) => {
        if let Some(v) = kdl_usize($doc, stringify!($field))? {
            $b.$field(v);
        }
    };
}

/// Set an `f64` builder field from KDL if present.
macro_rules! bset_f64 {
    ($doc:expr, $b:expr, $field:ident) => {
        if let Some(v) = kdl_f64($doc, stringify!($field))? {
            $b.$field(v);
        }
    };
}

/// Set an `Option<station::Id>` builder field from KDL if present.
macro_rules! bset_station_id {
    ($doc:expr, $b:expr, $field:ident) => {
        if let Some(id) = kdl_station_id($doc, stringify!($field))? {
            $b.$field(Some(id));
        }
    };
}

/// Set an `Option<String>` builder field from KDL if present.
macro_rules! bset_opt_str {
    ($doc:expr, $b:expr, $field:ident) => {
        if let Some(v) = kdl_str($doc, stringify!($field))? {
            $b.$field(Some(v));
        }
    };
}

/// Set a `Vec<String>` builder field from KDL dash-children if present.
macro_rules! bset_string_list {
    ($doc:expr, $b:expr, $field:ident) => {
        let v = kdl_string_list($doc, stringify!($field))?;
        if !v.is_empty() {
            $b.$field(v);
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
    doc.nodes().iter().find(|n| n.name().value() == key)
}

fn first_positional(node: &KdlNode) -> Option<&KdlValue> {
    node.entries().iter().find(|e| e.name().is_none()).map(|e| e.value())
}

fn kdl_value<'a>(doc: &'a KdlDocument, key: &str) -> Result<Option<&'a KdlValue>, ConfigError> {
    let Some(node) = kdl_node(doc, key) else { return Ok(None) };
    first_positional(node).map(Some).ok_or_else(|| invalid(key, "", "expected a value"))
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

fn kdl_f64(doc: &KdlDocument, key: &str) -> Result<Option<f64>, ConfigError> {
    match kdl_value(doc, key)? {
        None => Ok(None),
        Some(KdlValue::Float(f)) => Ok(Some(*f)),
        Some(KdlValue::Integer(n)) => Ok(Some(*n as f64)),
        Some(other) => Err(invalid(key, shown(other), "expected a number")),
    }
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
    kdl_children(doc, key)
        .map(|c| c.nodes().iter().filter(|n| n.name().value() == "-"))
        .into_iter()
        .flatten()
}

/// Extract a list of strings from dash-children of a named node.
///
/// Handles the KDL pattern: `field { - "a"; - "b" }`.
fn kdl_string_list(doc: &KdlDocument, key: &str) -> Result<Vec<String>, ConfigError> {
    dash_items(doc, key)
        .map(|n| {
            let value = first_positional(n).ok_or_else(|| invalid(key, "", "expected a value"))?;
            string_of(key, value)
        })
        .collect()
}

/// Extract a list of `station::Id` from dash-children of a named node.
fn kdl_station_id_list(doc: &KdlDocument, key: &str) -> Result<Vec<station::Id>, ConfigError> {
    kdl_string_list(doc, key)?.iter().map(|s| station_id_of(key, s)).collect()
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
    doc.nodes()
        .iter()
        .filter(|n| n.name().value() == singular_name)
        .filter_map(|n| n.children().map(&parser))
        .collect()
}

/// Parse a `Duration` from a KDL node.
///
/// Accepts three formats:
/// - Human-readable string: `field "2h30m"` → `Duration::from_secs(9000)`
///   Supports days (`d`), hours (`h`), minutes (`m`), seconds (`s`), and ISO 8601 (`PT...`).
/// - Integer seconds: `field 10` → `Duration::from_secs(10)`
/// - Serde struct: `field { secs 10 nanos 0 }` → `Duration::new(10, 0)`
fn kdl_duration(doc: &KdlDocument, key: &str) -> Result<Option<Duration>, ConfigError> {
    let Some(node) = kdl_node(doc, key) else { return Ok(None) };
    if let Some(children) = node.children() {
        let secs = kdl_u64(children, "secs")?.unwrap_or(0);
        let nanos = kdl_u32(children, "nanos")?.unwrap_or(0);
        return Ok(Some(Duration::new(secs, nanos)));
    }
    let value = first_positional(node).ok_or_else(|| invalid(key, "", "expected a duration"))?;
    match value {
        KdlValue::String(s) => {
            let not_a_duration = || invalid(key, s, "not a duration such as \"24h\" or \"90m\"");
            let span = s.parse::<jiff::Span>().map_err(|_| not_a_duration())?;
            let signed = span
                .to_duration(jiff::SpanRelativeTo::days_are_24_hours())
                .map_err(|_| not_a_duration())?;
            signed.try_into().map(Some).map_err(|_| not_a_duration())
        }
        KdlValue::Integer(n) => {
            ranged::<u64>(key, *n, 0, u64::MAX.into()).map(|secs| Some(Duration::from_secs(secs)))
        }
        other => Err(invalid(key, shown(other), "expected a duration")),
    }
}

/// Parse an `Option<Duration>` field, distinguishing absent from present.
///
/// Returns `Some(Some(d))` if the node is present with a parseable value,
/// `Some(None)` if present but null/false (explicitly disabled),
/// `None` if the node is absent (caller should use default).
fn kdl_opt_duration(doc: &KdlDocument, key: &str) -> Result<Option<Option<Duration>>, ConfigError> {
    let Some(node) = kdl_node(doc, key) else { return Ok(None) };
    if let Some(KdlValue::Null | KdlValue::Bool(false)) = first_positional(node) {
        return Ok(Some(None));
    }
    kdl_duration(doc, key).map(|d| d.map(Some))
}

fn node_u16_args(node: &KdlNode, key: &str) -> Result<Vec<u16>, ConfigError> {
    node.entries()
        .iter()
        .filter(|e| e.name().is_none())
        .map(|e| integer_of(key, e.value()).and_then(|n| ranged(key, n, 0, u16::MAX.into())))
        .collect()
}

/// Parse TCP bindings from a service block.
///
/// Supports two formats:
/// - Old: `port <n>` → single binding on all interfaces
/// - `tcp "host" port` nodes, each with an optional `tls` block.
///
/// Returns `None` if neither format is present.
fn parse_tcp_bindings(
    doc: &KdlDocument,
) -> Result<Option<Vec<config::services::TcpBinding>>, ConfigError> {
    // Legacy BPQ format: `port <n>`
    if let Some(port) = kdl_u16(doc, "port")? {
        return Ok(Some(vec![config::services::TcpBinding::any(port)]));
    }
    let bindings = doc
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "tcp")
        .map(parse_tcp_binding_node)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(if bindings.is_empty() { None } else { Some(bindings) })
}

// ---------------------------------------------------------------------------
// Complex type parsers
// ---------------------------------------------------------------------------

/// Parse a `GpsSourceConfig` from a KDL children document.
///
/// Expected format: `gps_source { Gpsd { host "…" port N } }` (tagged enum).
fn parse_gps_source(doc: &KdlDocument) -> Result<Option<GpsSourceConfig>, ConfigError> {
    if let Some(children) = kdl_children(doc, "Gpsd") {
        let host = kdl_str(children, "host")?.unwrap_or_default();
        let port = kdl_u16(children, "port")?.unwrap_or(2947);
        return Ok(Some(GpsSourceConfig::Gpsd { host, port }));
    }
    if let Some(children) = kdl_children(doc, "BlueNmea") {
        let host = kdl_str(children, "host")?.unwrap_or_default();
        let port = kdl_u16(children, "port")?.unwrap_or(4352);
        return Ok(Some(GpsSourceConfig::BlueNmea { host, port }));
    }
    if let Some(children) = kdl_children(doc, "Serial") {
        let device = kdl_str(children, "device")?.unwrap_or_default();
        let baud = kdl_u32(children, "baud")?.unwrap_or(9600);
        return Ok(Some(GpsSourceConfig::Serial { device, baud }));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Per-struct parsers
// ---------------------------------------------------------------------------

fn parse_identity_config(doc: &KdlDocument) -> Result<config::IdentityConfig, ConfigError> {
    let mut b = config::IdentityConfigBuilder::default();
    bset_station_id!(doc, b, node_id);
    bset_str!(doc, b, node_alias);
    bset_station_id!(doc, b, netrom_id);
    bset_station_id!(doc, b, ax25_id);
    Ok(b.build()?)
}

fn parse_beacon_config(doc: &KdlDocument) -> Result<config::BeaconConfig, ConfigError> {
    let mut b = config::BeaconConfigBuilder::default();
    if let Some(opt) = kdl_opt_duration(doc, "id_interval")? {
        b.id_interval(opt);
    }
    if let Some(opt) = kdl_opt_duration(doc, "bt_interval")? {
        b.bt_interval(opt);
    }
    bset_str!(doc, b, id_msg);
    bset_str!(doc, b, ctext);
    bset_str!(doc, b, info_msg);
    bset_str!(doc, b, btext);
    bset_str!(doc, b, hf_ctext);
    bset_bool!(doc, b, full_ctext);
    Ok(b.build()?)
}

fn parse_chat_config(doc: &KdlDocument) -> Result<config::ChatConfig, ConfigError> {
    let mut b = config::ChatConfigBuilder::default();
    bset_str!(doc, b, welcome);
    b.address(parse_address_block(doc)?);
    // Legacy format: `chat_link { ... }`.
    let mut links = kdl_collect_singular(doc, "chat_link", parse_chat_link_config)?;
    // Target format: `link { remote "..."; alias "..." }`.
    links.extend(kdl_collect_singular(doc, "link", parse_chat_link_config)?);
    if !links.is_empty() {
        b.links(links);
    }
    Ok(b.build()?)
}

fn parse_telemetry_config(doc: &KdlDocument) -> Result<config::TelemetryConfig, ConfigError> {
    let mut b = config::TelemetryConfigBuilder::default();
    bset_opt_str!(doc, b, otlp_endpoint);
    bset_str!(doc, b, service_name);
    bset_str!(doc, b, log_filter);
    Ok(b.build()?)
}

fn parse_security_config(doc: &KdlDocument) -> Result<config::SecurityConfig, ConfigError> {
    let mut b = config::SecurityConfigBuilder::default();
    bset_str!(doc, b, sysop_password);
    bset_bool!(doc, b, srp_enable_bbs);
    bset_bool!(doc, b, srp_enable_internode);
    Ok(b.build()?)
}

fn parse_tls_config(doc: &KdlDocument) -> Result<config::TlsConfig, ConfigError> {
    let mut b = config::TlsConfigBuilder::default();
    bset_opt_str!(doc, b, cert_path);
    bset_opt_str!(doc, b, key_path);
    bset_bool!(doc, b, auto_cert);
    Ok(b.build()?)
}

fn parse_storage_config(doc: &KdlDocument) -> Result<config::StorageConfig, ConfigError> {
    let mut b = config::StorageConfigBuilder::default();
    bset_str!(doc, b, config_file_path);
    bset_str!(doc, b, data_dir);
    bset_str!(doc, b, sqlite_data_dir);
    Ok(b.build()?)
}

fn parse_aprs_config(doc: &KdlDocument) -> Result<config::AprsStationConfig, ConfigError> {
    let mut b = config::AprsStationConfigBuilder::default();
    bset_station_id!(doc, b, id);
    bset_str!(doc, b, dest);
    bset_str!(doc, b, is_host);
    bset_u16!(doc, b, is_port);
    if let Some(v) = kdl_u16(doc, "is_passcode")? {
        b.is_passcode(Some(Passcode::new(v)));
    }
    bset_str!(doc, b, is_filter);
    bset_u32!(doc, b, beacon_interval);
    bset_string_list!(doc, b, beacon_path);
    bset_string_list!(doc, b, gated_path);
    if let Some(v) = kdl_u8(doc, "symbol_table")? {
        b.symbol_table(v);
    }
    if let Some(v) = kdl_u8(doc, "symbol_code")? {
        b.symbol_code(v);
    }
    bset_f64!(doc, b, lat);
    bset_f64!(doc, b, lon);
    bset_str!(doc, b, phg);
    bset_str!(doc, b, status_msg);
    bset_u32!(doc, b, port_mask);
    bset_bool!(doc, b, rx_only);
    // trace_calls: try singular nodes first, then dash-children format.
    let mut trace = kdl_collect_singular(doc, "trace_call", parse_aprs_path_alias)?;
    if trace.is_empty() || kdl_node(doc, "trace_calls").is_some() {
        let tc = parse_aprs_path_alias_list(doc, "trace_calls")?;
        if !tc.is_empty() {
            trace = tc;
        }
    }
    if !trace.is_empty() {
        b.trace_calls(trace);
    }
    // flood_calls: same pattern.
    let mut flood = kdl_collect_singular(doc, "flood_call", parse_aprs_path_alias)?;
    if flood.is_empty() || kdl_node(doc, "flood_calls").is_some() {
        let fc = parse_aprs_path_alias_list(doc, "flood_calls")?;
        if !fc.is_empty() {
            flood = fc;
        }
    }
    if !flood.is_empty() {
        b.flood_calls(flood);
    }
    bset_usize!(doc, b, max_stations);
    bset_opt_str!(doc, b, icon_file);
    if let Some(gps_doc) = kdl_children(doc, "gps_source") {
        b.gps_source(parse_gps_source(gps_doc)?);
    }
    bset_bool!(doc, b, save_msgs);
    Ok(b.build()?)
}

fn parse_mail_config(doc: &KdlDocument) -> Result<MailConfig, ConfigError> {
    let mut b = config::MailConfigBuilder::default();
    bset_str!(doc, b, data_dir);
    let calls = kdl_station_id_list(doc, "sysop_calls")?;
    if !calls.is_empty() {
        b.sysop_calls(calls);
    }
    bset_opt_str!(doc, b, otp_keyphrase);
    bset_bool!(doc, b, wp_enabled);
    bset_u32!(doc, b, personal_lifetime_days);
    bset_u32!(doc, b, bulletin_lifetime_days);
    bset_u32!(doc, b, traffic_lifetime_days);
    bset_u32!(doc, b, bid_lifetime_days);
    if let Some(d) = kdl_duration(doc, "maint_interval")? {
        b.maint_interval(if d.is_zero() { None } else { Some(d) });
    }
    // Lifetime overrides: try singular nodes, fall back to dash-children.
    let mut ltfrom = kdl_collect_singular(doc, "ltfrom_entry", parse_lifetime_override)?;
    if ltfrom.is_empty() {
        ltfrom = parse_lifetime_override_list(doc, "ltfrom")?;
    }
    if !ltfrom.is_empty() {
        b.ltfrom(ltfrom);
    }
    let mut ltto = kdl_collect_singular(doc, "ltto_entry", parse_lifetime_override)?;
    if ltto.is_empty() {
        ltto = parse_lifetime_override_list(doc, "ltto")?;
    }
    if !ltto.is_empty() {
        b.ltto(ltto);
    }
    let mut ltat = kdl_collect_singular(doc, "ltat_entry", parse_lifetime_override)?;
    if ltat.is_empty() {
        ltat = parse_lifetime_override_list(doc, "ltat")?;
    }
    if !ltat.is_empty() {
        b.ltat(ltat);
    }
    bset_bool!(doc, b, four_char_cont);
    bset_bool!(doc, b, readdress_local);
    bset_bool!(doc, b, readdress_received);
    bset_bool!(doc, b, warn_no_route);
    bset_bool!(doc, b, send_p_to_multiple);
    bset_u32!(doc, b, max_tx_size);
    bset_u32!(doc, b, max_rx_size);
    bset_bool!(doc, b, dont_hold_new_users);
    bset_bool!(doc, b, send_sys_to_sysop_call);
    bset_bool!(doc, b, send_bbs_to_sysop_call);
    bset_bool!(doc, b, send_non_delivery_msgs);
    bset_bool!(doc, b, localtime);
    bset_u32!(doc, b, max_age_days);
    bset_u32!(doc, b, user_lifetime_days);
    bset_string_list!(doc, b, fwd_aliases);
    bset_bool!(doc, b, override_unsent);
    bset_bool!(doc, b, suppress_maint_email);
    bset_bool!(doc, b, generate_traffic_report);
    let fwds = kdl_collect_singular(doc, "forward_remote", parse_forward_remote_config)?;
    if !fwds.is_empty() {
        b.forward_remotes(fwds);
    }
    if let Some(filters_doc) = kdl_children(doc, "filters") {
        b.filters(parse_mail_filter_config(filters_doc)?);
    }
    if let Some(autofwd_doc) = kdl_children(doc, "autofwd") {
        b.autofwd(parse_autofwd_config(autofwd_doc)?);
    }
    Ok(b.build()?)
}

fn parse_mail_filter_config(doc: &KdlDocument) -> Result<config::MailFilterConfig, ConfigError> {
    let mut b = config::MailFilterConfigBuilder::default();
    bset_string_list!(doc, b, rej_from);
    bset_string_list!(doc, b, rej_to);
    bset_string_list!(doc, b, rej_at);
    bset_string_list!(doc, b, rej_bid);
    bset_string_list!(doc, b, hold_from);
    bset_string_list!(doc, b, hold_to);
    bset_string_list!(doc, b, hold_at);
    bset_string_list!(doc, b, hold_bid);
    bset_string_list!(doc, b, bad_words);
    bset_bool!(doc, b, filter_wp_bulls);
    bset_bool!(doc, b, dont_check_from_call);
    bset_bool!(doc, b, refuse_bulls);
    let fbb = kdl_collect_singular(doc, "fbb_filter", parse_fbb_filter_config)?;
    if !fbb.is_empty() {
        b.fbb_filters(fbb);
    }
    Ok(b.build()?)
}

fn parse_autofwd_config(doc: &KdlDocument) -> Result<config::AutofwdConfig, ConfigError> {
    let mut b = config::AutofwdConfigBuilder::default();
    bset_bool!(doc, b, enabled);
    bset_u32!(doc, b, reselect_interval_secs);
    bset_bool!(doc, b, persist);
    bset_str!(doc, b, file);
    Ok(b.build()?)
}

fn parse_location_config(doc: &KdlDocument) -> Result<config::LocationConfig, ConfigError> {
    let mut b = config::LocationConfigBuilder::default();
    bset_str!(doc, b, locator);
    bset_str!(doc, b, map_comment);
    bset_str!(doc, b, node_map_server);
    bset_str!(doc, b, chat_map_server);
    bset_bool!(doc, b, enable_m0lte_map);
    bset_bool!(doc, b, enable_oarc_api);
    Ok(b.build()?)
}

fn parse_wl2k_config(doc: &KdlDocument) -> Result<config::Wl2kConfig, ConfigError> {
    let mut b = config::Wl2kConfigBuilder::default();
    bset_bool!(doc, b, enabled);
    bset_station_id!(doc, b, id);
    bset_str!(doc, b, grid);
    Ok(b.build()?)
}

fn parse_upnp_config(doc: &KdlDocument) -> Result<config::UpnpConfig, ConfigError> {
    let mut b = config::UpnpConfigBuilder::default();
    bset_bool!(doc, b, enabled);
    let mappings = kdl_collect_singular(doc, "upnp_mapping", parse_upnp_mapping)?;
    if !mappings.is_empty() {
        b.mappings(mappings);
    }
    Ok(b.build()?)
}

fn parse_logging_config(doc: &KdlDocument) -> Result<config::LoggingConfig, ConfigError> {
    let mut b = config::LoggingConfigBuilder::default();
    bset_bool!(doc, b, log_all_connects);
    bset_bool!(doc, b, log_l4_connects);
    bset_bool!(doc, b, mon_to_file);
    bset_bool!(doc, b, adif_enabled);
    bset_bool!(doc, b, save_mh);
    Ok(b.build()?)
}

// ---------------------------------------------------------------------------
// Array-element parsers
// ---------------------------------------------------------------------------

/// Parse a `spawn "NAME" { command "prog" "arg"; timeout N; address { ... } }` node.
fn parse_spawn_service(
    name: &str,
    doc: &KdlDocument,
) -> Result<config::services::SpawnServiceConfig, ConfigError> {
    let (program, args) = parse_command_node(doc)?;
    let timeout = kdl_u64(doc, "timeout")?.map(std::time::Duration::from_secs);
    let address = parse_address_block(doc)?;
    config::services::SpawnServiceConfigBuilder::default()
        .name(name)
        .program(program)
        .args(args)
        .timeout(timeout)
        .address(address)
        .build()
        .map_err(|e: ConfigBuildError| ConfigError::InvalidValue {
            key: format!("spawn \"{}\"", name),
            value: String::new(),
            reason: e.to_string(),
        })
}

/// Parse `command "program" "arg1" "arg2"` — first positional arg is the
/// program, the rest are arguments.
fn parse_command_node(
    doc: &KdlDocument,
) -> Result<(std::path::PathBuf, Vec<std::ffi::OsString>), ConfigError> {
    let Some(node) = kdl_node(doc, "command") else {
        return Ok((std::path::PathBuf::new(), Vec::new()));
    };
    let args = node
        .entries()
        .iter()
        .filter(|e| e.name().is_none())
        .map(|e| string_of("command", e.value()))
        .collect::<Result<Vec<String>, _>>()?;
    let program = args.first().map(|s| s.into()).unwrap_or_default();
    let rest = args.into_iter().skip(1).map(std::ffi::OsString::from).collect();
    Ok((program, rest))
}

fn parse_address_block(doc: &KdlDocument) -> Result<Vec<config::services::Address>, ConfigError> {
    let children = match kdl_children(doc, "address") {
        Some(c) => c,
        None => return Ok(Vec::new()),
    };
    let invalid = |key: &str, value: String, reason: &str| ConfigError::InvalidValue {
        key: key.to_string(),
        value,
        reason: reason.to_string(),
    };
    let mut addrs = Vec::new();
    for node in children.nodes() {
        let name = node.name().value();
        let first = node
            .entries()
            .iter()
            .find(|e| e.name().is_none())
            .and_then(|e| e.value().as_string())
            .unwrap_or_default();
        match name {
            "tcp" => {
                addrs.push(config::services::Address::Tcp(parse_tcp_binding_node(node)?));
            }
            "ax25" => {
                let id = station::Id::parse(first)
                    .map_err(|e| invalid("address > ax25", first.to_string(), &e.to_string()))?;
                addrs.push(config::services::Address::Ax25(id));
            }
            "netrom" => {
                let alias = netrom::Alias::parse(first)
                    .map_err(|e| invalid("address > netrom", first.to_string(), &e.to_string()))?;
                let quality = node
                    .entries()
                    .iter()
                    .find(|e| e.name().is_some_and(|n| n.value() == "quality"))
                    .and_then(|e| e.value().as_integer())
                    .ok_or_else(|| {
                        invalid("address > netrom", alias.to_string(), "needs quality=N (1-255)")
                    })?;
                let quality = u8::try_from(quality)
                    .ok()
                    .and_then(netrom::routing::Quality::new)
                    .ok_or_else(|| {
                        invalid("address > netrom quality", quality.to_string(), "must be 1-255")
                    })?;
                addrs.push(config::services::Address::Netrom { alias, quality });
            }
            _ => {}
        }
    }
    Ok(addrs)
}

/// Parse a single `tcp "host" port` node into a [`TcpBinding`].
fn parse_tcp_binding_node(node: &KdlNode) -> Result<config::services::TcpBinding, ConfigError> {
    let entries: Vec<&KdlValue> =
        node.entries().iter().filter(|e| e.name().is_none()).map(|e| e.value()).collect();
    let host = match entries.first() {
        Some(KdlValue::String(s)) => s.as_str(),
        Some(other) => return Err(invalid("tcp", shown(other), "expected a host")),
        None => return Err(invalid("tcp", "", "expected a host and a port")),
    };
    let port = match entries.get(1) {
        Some(value) => ranged::<u16>("tcp", integer_of("tcp", value)?, 0, u16::MAX.into())?,
        None => return Err(invalid("tcp", host, "expected a host and a port")),
    };
    let ip: std::net::IpAddr = if host == "*" {
        std::net::Ipv6Addr::UNSPECIFIED.into()
    } else {
        host.parse().map_err(|_| invalid("tcp", host, "expected an IP address or *"))?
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

fn parse_upnp_mapping(doc: &KdlDocument) -> Result<UpnpMapping, ConfigError> {
    let mut cfg = UpnpMapping::default();
    set_str!(doc, cfg, protocol);
    set_u16!(doc, cfg, lan_port);
    set_u16!(doc, cfg, wan_port);
    Ok(cfg)
}

/// `ax25 port=N` beside a partner's callsign, with `via="A,B"` for
/// digipeaters.  Absent, the partner is reached by NET/ROM.
fn parse_forward_via(doc: &KdlDocument) -> Result<ForwardVia, ConfigError> {
    let Some(node) = doc.get("ax25") else {
        return Ok(ForwardVia::Netrom);
    };
    let port = match node.get("port") {
        None => crate::types::port::Num::new(1).expect("port 1 is a port"),
        Some(value) => {
            let n = integer_of("ax25 port", value)?;
            u8::try_from(n)
                .ok()
                .and_then(crate::types::port::Num::new)
                .ok_or_else(|| invalid("ax25 port", n, "expected a port number from 1 to 128"))?
        }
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
    let named = |name: &str| {
        node.entries()
            .iter()
            .find(|e| e.name().is_some_and(|n| n.value() == name))
            .and_then(|e| e.value().as_string())
    };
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
    let call = match named("call") {
        Some(call) => Some(
            station::Id::parse(call)
                .map_err(|e| invalid("forward_remote > abtp call", call, e.to_string()))?,
        ),
        None => None,
    };
    Ok(Some(config::AbtpPartner { password, call }))
}

fn parse_forward_remote_config(doc: &KdlDocument) -> Result<ForwardRemoteConfig, ConfigError> {
    let mut cfg = ForwardRemoteConfig {
        via: parse_forward_via(doc)?,
        abtp: parse_abtp_partner(doc)?,
        ..Default::default()
    };
    set_station_id!(doc, cfg, id);
    set_bool!(doc, cfg, enabled);
    set_string_list!(doc, cfg, to_calls);
    set_string_list!(doc, cfg, at_calls);
    set_string_list!(doc, cfg, ha_patterns);
    set_string_list!(doc, cfg, ha_patterns_personal);
    set_u32!(doc, cfg, fwd_interval);
    set_u32!(doc, cfg, rev_fwd_interval);
    set_bool!(doc, cfg, reverse_flag);
    set_usize!(doc, cfg, max_fbb_block_size);
    set_bool!(doc, cfg, allow_blocked);
    set_bool!(doc, cfg, allow_compressed);
    set_bool!(doc, cfg, allow_b1);
    set_bool!(doc, cfg, allow_b2);
    set_bool!(doc, cfg, send_ctrl_z);
    set_bool!(doc, cfg, personal_only);
    set_bool!(doc, cfg, send_new);
    set_u32!(doc, cfg, con_timeout);
    set_str!(doc, cfg, bbsha);
    set_string_list!(doc, cfg, fwd_times);
    set_string_list!(doc, cfg, connect_script);
    Ok(cfg)
}

fn parse_fbb_filter_config(doc: &KdlDocument) -> Result<FbbFilterConfig, ConfigError> {
    let mut cfg = FbbFilterConfig::default();
    if let Some(c) = kdl_char(doc, "action")? {
        cfg.action = c;
    }
    if let Some(c) = kdl_char(doc, "msg_type")? {
        cfg.msg_type = c;
    }
    set_str!(doc, cfg, from);
    set_str!(doc, cfg, at);
    set_str!(doc, cfg, to);
    set_str!(doc, cfg, bid);
    set_usize!(doc, cfg, max_len);
    Ok(cfg)
}

fn parse_tnc_emu_port_config(doc: &KdlDocument) -> Result<TncEmuPortConfig, ConfigError> {
    let mut cfg = TncEmuPortConfig::default();
    set_bool!(doc, cfg, enabled);
    set_str!(doc, cfg, mode);
    set_str!(doc, cfg, pty_path);
    set_u8!(doc, cfg, streams);
    set_station_id!(doc, cfg, callsign);
    set_u32!(doc, cfg, appl_mask);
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

fn parse_aprs_path_alias(doc: &KdlDocument) -> Result<AprsPathAlias, ConfigError> {
    let mut cfg = AprsPathAlias::default();
    set_str!(doc, cfg, call);
    set_u8!(doc, cfg, max_hops);
    Ok(cfg)
}

/// Parse a list of `AprsPathAlias` from dash-children.
fn parse_aprs_path_alias_list(
    doc: &KdlDocument,
    key: &str,
) -> Result<Vec<AprsPathAlias>, ConfigError> {
    dash_items(doc, key).filter_map(|n| n.children().map(parse_aprs_path_alias)).collect()
}

fn parse_mqtt_config(doc: &KdlDocument) -> Result<MqttConfig, ConfigError> {
    let mut cfg = MqttConfig::default();
    set_str!(doc, cfg, host);
    set_u16!(doc, cfg, port);
    set_str!(doc, cfg, user);
    set_str!(doc, cfg, password);
    Ok(cfg)
}

fn parse_security(
    doc: &KdlDocument,
    key: &str,
    port: u16,
) -> Result<config::Security, ConfigError> {
    match kdl_str(doc, key)? {
        None => Ok(config::Security::for_port(port)),
        Some(value) => value.parse().map_err(|reason| ConfigError::InvalidValue {
            key: format!("isp > {key}"),
            value,
            reason,
        }),
    }
}

fn parse_isp_config(doc: &KdlDocument) -> Result<IspConfig, ConfigError> {
    let mut cfg = IspConfig::default();
    set_bool!(doc, cfg, enabled);
    set_str!(doc, cfg, smtp_host);
    set_u16!(doc, cfg, smtp_port);
    cfg.smtp_security = parse_security(doc, "smtp_tls", cfg.smtp_port)?;
    set_str!(doc, cfg, pop3_host);
    set_u16!(doc, cfg, pop3_port);
    cfg.pop3_security = parse_security(doc, "pop3_tls", cfg.pop3_port)?;
    set_str!(doc, cfg, account_name);
    set_str!(doc, cfg, account_pass);
    set_bool!(doc, cfg, auth_needed);
    set_bool!(doc, cfg, gmail_mode);
    set_str!(doc, cfg, ehlo_name);
    set_str!(doc, cfg, my_domain);
    set_u64!(doc, cfg, poll_interval_secs);
    set_bool!(doc, cfg, ampr_direct);
    set_str!(doc, cfg, remote_email);
    Ok(cfg)
}

/// Parse a `HashMap<String, String>` from KDL children.
///
/// Each child node's name is the key and its first string argument is the value.
fn parse_string_map(doc: &KdlDocument) -> Result<HashMap<String, String>, ConfigError> {
    let mut map = HashMap::new();
    for node in doc.nodes() {
        let key = node.name().value().to_string();
        if let Some(value) = first_positional(node) {
            map.insert(key.clone(), string_of(&key, value)?);
        }
    }
    Ok(map)
}

// ---------------------------------------------------------------------------
// Top-level station::Config parser
// ---------------------------------------------------------------------------

/// Parse a [`KdlDocument`] directly into a [`station::Config`].
///
/// This is the main entry point for the direct KDL parser, eliminating the
/// `serde_json::Value` intermediary used by the legacy parser.
pub fn parse_station_config(doc: &KdlDocument) -> Result<station::Config, ConfigError> {
    let mut b = station::ConfigBuilder::default();

    let identity = if let Some(d) = kdl_children(doc, "identity") {
        parse_identity_config(d)?
    } else {
        config::IdentityConfig::default()
    };
    if let Some(d) = kdl_children(doc, "beacons") {
        b.beacons(parse_beacon_config(d)?);
    }
    // Per-service blocks → build a ServicesConfig.
    // Service blocks can appear at the top level (legacy) or inside a
    // `services { ... }` wrapper (target format from the design doc).
    // A service may be written under `services` or — the legacy
    // layout — at the top level.  Both are read, `services` winning,
    // so a block is never ignored because of where an unrelated
    // section happens to sit.
    let services_doc = kdl_children(doc, "services");
    let service = |name: &str| -> Option<&KdlDocument> {
        services_doc.and_then(|d| kdl_children(d, name)).or_else(|| kdl_children(doc, name))
    };
    let mut svc = config::services::ServicesConfig::default();
    let mut has_services = services_doc.is_some();
    if let Some(d) = service("telnet")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        svc.telnet = Some(config::TelnetConfig { tcp });
        has_services = true;
    }
    if let Some(d) = service("ssh")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        let host_key = kdl_str(d, "host_key")?;
        svc.ssh = Some(config::SshConfig { tcp, host_key });
        has_services = true;
    }
    if let Some(d) = service("http")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        let rhp_enabled = kdl_bool(d, "rhp_enabled")?.unwrap_or(true);
        svc.http = Some(config::HttpConfig { tcp, rhp_enabled });
        has_services = true;
    }
    // Mail protocols: nested under `mail { smtp { … }; pop3 { … } }`
    // or flat beside it, for backwards compatibility.
    {
        // A protocol may be written under `services { mail }`, flat
        // beside either, or under the top-level `mail` section.
        let protocol = |name: &str| -> Option<&KdlDocument> {
            services_doc
                .and_then(|d| kdl_children(d, "mail"))
                .and_then(|m| kdl_children(m, name))
                .or_else(|| service(name))
                .or_else(|| kdl_children(doc, "mail").and_then(|m| kdl_children(m, name)))
        };
        let bindings =
            |name: &str| -> Result<Option<Vec<config::services::TcpBinding>>, ConfigError> {
                match protocol(name) {
                    Some(d) => parse_tcp_bindings(d),
                    None => Ok(None),
                }
            };
        let smtp = bindings("smtp")?.map(|tcp| config::SmtpConfig { tcp });
        let pop3 = bindings("pop3")?.map(|tcp| config::Pop3Config { tcp });
        let nntp = bindings("nntp")?.map(|tcp| config::NntpConfig { tcp });
        let imap = bindings("imap")?.map(|tcp| config::ImapConfig { tcp });
        let ftp = match protocol("ftp") {
            Some(ftp_doc) => match parse_tcp_bindings(ftp_doc)? {
                Some(tcp) => {
                    let passive_ports = match kdl_node(ftp_doc, "passive_ports") {
                        Some(n) => match node_u16_args(n, "passive_ports")?.as_slice() {
                            [lo, hi] => (*lo, *hi),
                            _ => {
                                return Err(invalid(
                                    "passive_ports",
                                    "",
                                    "expected a low and a high port",
                                ));
                            }
                        },
                        None => config::FtpConfig::default_passive_ports(),
                    };
                    Some(config::FtpConfig { tcp, passive_ports })
                }
                None => None,
            },
            None => None,
        };
        // Where the BBS answers callers, written beside its protocols.
        let mail_doc = services_doc
            .and_then(|d| kdl_children(d, "mail"))
            .or_else(|| kdl_children(doc, "mail"));
        let address = match mail_doc {
            Some(d) => parse_address_block(d)?,
            None => Vec::new(),
        };
        let abtp = match mail_doc.and_then(|d| kdl_children(d, "abtp")) {
            Some(d) => Some(config::services::AbtpService { address: parse_address_block(d)? }),
            None => None,
        };
        if !address.is_empty()
            || smtp.is_some()
            || pop3.is_some()
            || nntp.is_some()
            || imap.is_some()
            || ftp.is_some()
            || abtp.is_some()
        {
            svc.mail = Some(config::services::MailProtocols {
                address,
                smtp,
                pop3,
                nntp,
                imap,
                ftp,
                abtp,
            });
            has_services = true;
        }
    }
    if let Some(d) = service("finger")
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        svc.finger = Some(config::FingerConfig { tcp });
        has_services = true;
    }
    if let Some(d) = services_doc.and_then(|d| kdl_children(d, "relay"))
        && let Some(tcp) = parse_tcp_bindings(d)?
    {
        let fallback_to_relay = kdl_bool(d, "fallback_to_relay")?.unwrap_or(false);
        svc.relay = Some(RelayConfig { tcp, fallback_to_relay });
        has_services = true;
    }
    // Decompose legacy application blocks into identity (BBS/CHAT)
    // and spawn services (everything else).
    let repeated = |name: &str| -> Vec<&KdlNode> {
        let under_services: Vec<&KdlNode> = services_doc
            .map(|d| d.nodes().iter().filter(|n| n.name().value() == name).collect())
            .unwrap_or_default();
        if under_services.is_empty() {
            doc.nodes().iter().filter(|n| n.name().value() == name).collect()
        } else {
            under_services
        }
    };
    // Parse `spawn "NAME" { ... }` nodes (target format from design doc).
    for node in repeated("spawn") {
        if let Some(children) = node.children() {
            let name = node
                .entries()
                .iter()
                .find(|e| e.name().is_none())
                .and_then(|e| match e.value() {
                    KdlValue::String(s) => Some(s.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            svc.spawn.push(parse_spawn_service(&name, children)?);
            has_services = true;
        }
    }
    // Parse `chat { ... }` inside services (or top-level for backwards compat).
    if let Some(d) = service("chat") {
        let chat_cfg = parse_chat_config(d)?;
        svc.chat = Some(chat_cfg);
        has_services = true;
    }
    b.identity(identity);
    if has_services {
        b.services(Some(svc));
    }
    // A section that names no address is a configuration error rather
    // than an unattached station: the operator asked for an engine
    // and did not say where it is.
    if let Some(d) = kdl_children(doc, "engine") {
        let address = kdl_str(d, "address")?
            .ok_or_else(|| ConfigError::Missing("engine.address".to_string()))?;
        let address =
            config::engine::Address::parse(&address).map_err(|e| ConfigError::InvalidValue {
                key: "engine.address".to_string(),
                value: address.clone(),
                reason: format!("not a gRPC endpoint: {e}"),
            })?;
        b.engine(Some(config::EngineConfig { address }));
    }
    if let Some(d) = kdl_children(doc, "telemetry") {
        b.telemetry(parse_telemetry_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "security") {
        b.security(parse_security_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "tls") {
        b.tls(parse_tls_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "storage") {
        b.storage(parse_storage_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "aprs") {
        b.aprs(parse_aprs_config(d)?);
    }
    if kdl_node(doc, "mail").is_some()
        && let Some(d) = kdl_children(doc, "mail")
    {
        b.mail(Some(parse_mail_config(d)?));
    }
    if let Some(d) = kdl_children(doc, "location") {
        b.location(parse_location_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "wl2k") {
        b.wl2k(parse_wl2k_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "upnp") {
        b.upnp(parse_upnp_config(d)?);
    }
    if let Some(d) = kdl_children(doc, "logging") {
        b.logging(parse_logging_config(d)?);
    }

    // Top-level flags.
    bset_bool!(doc, b, node_enabled);
    bset_bool!(doc, b, host_cmd_enabled);
    bset_bool!(doc, b, autosave);
    bset_bool!(doc, b, simple);
    bset_u16!(doc, b, buffers);

    // MQTT.
    if let Some(d) = kdl_children(doc, "mqtt") {
        b.mqtt(Some(parse_mqtt_config(d)?));
    }

    // ISP.
    if let Some(d) = kdl_children(doc, "isp") {
        b.isp(parse_isp_config(d)?);
    }

    // TNC emulator ports (singularized).
    let tnc = kdl_collect_singular(doc, "tnc_emu_port", parse_tnc_emu_port_config)?;
    if !tnc.is_empty() {
        b.tnc_emu(tnc);
    }

    // Embedded configs.
    if let Some(d) = kdl_children(doc, "embedded_configs") {
        b.embedded_configs(parse_string_map(d)?);
    }

    Ok(b.build()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_document() {
        let doc: KdlDocument = "".parse().unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert!(cfg.identity.node_id.is_none());
        assert!(cfg.mail.is_none());
    }

    #[test]
    fn the_identity_section_takes_a_source_for_links_this_node_places() {
        let doc: KdlDocument =
            "identity {\n    node_id \"N7LEM\"\n    ax25_id \"N7LEM-5\"\n}\n".parse().unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.identity.node_id, Some(station::Id::parse("N7LEM").unwrap()));
        assert_eq!(cfg.identity.ax25_id, Some(station::Id::parse("N7LEM-5").unwrap()));
    }

    #[test]
    fn an_identity_with_no_link_source_leaves_it_unset() {
        let doc: KdlDocument = "identity {\n    node_id \"N7LEM\"\n}\n".parse().unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.identity.ax25_id, None);
    }

    /// Naming the engine is what attaches the station to it.
    #[test]
    fn the_engine_section_says_where_the_engine_is() {
        let doc: KdlDocument =
            "engine {\n    address \"http://127.0.0.1:9100\"\n}\n".parse().unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(
            cfg.engine,
            Some(config::EngineConfig {
                address: config::engine::Address::parse("http://127.0.0.1:9100").unwrap()
            })
        );
    }

    #[test]
    fn an_engine_address_that_is_not_an_endpoint_is_a_configuration_error() {
        let doc: KdlDocument = "engine {\n    address \"not an endpoint\"\n}\n".parse().unwrap();
        assert_eq!(
            parse_station_config(&doc).unwrap_err().to_string(),
            "invalid value for engine.address: 'not an endpoint' (not a gRPC endpoint: invalid uri character)"
        );
    }

    /// A station that names no engine is unattached, which is a
    /// working station rather than an error.
    #[test]
    fn a_config_with_no_engine_section_is_unattached() {
        let doc: KdlDocument = "identity {\n    node_id \"N7LEM\"\n}\n".parse().unwrap();
        assert_eq!(parse_station_config(&doc).unwrap().engine, None);
    }

    /// An engine section that names no address is the operator asking
    /// for an engine without saying where it is.
    #[test]
    fn an_engine_section_without_an_address_is_rejected() {
        let doc: KdlDocument = "engine {\n    \n}\n".parse().unwrap();
        assert_eq!(
            parse_station_config(&doc).unwrap_err().to_string(),
            "missing required parameter: engine.address"
        );
    }

    /// An `ftp` block with no `port` or `tcp` node yields no FTP
    /// service — the parser proves every service has a binding, so
    /// interior code may index `tcp[0]`.
    #[test]
    fn ftp_block_without_binding_is_rejected() {
        let doc: KdlDocument = r#"
services {
    mail {
        ftp {
            passive_ports 60000 60100
        }
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.services.as_ref().and_then(|s| s.mail.as_ref()), None);
    }

    /// A well-formed `ftp` block parses to the exact address and
    /// passive range.
    #[test]
    fn ftp_block_with_binding_parses() {
        let doc: KdlDocument = r#"
services {
    mail {
        ftp {
            tcp "127.0.0.1" 8021
            passive_ports 60000 60100
        }
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let ftp = cfg.services.unwrap().mail.unwrap().ftp.unwrap();
        assert_eq!(ftp.tcp[0].addr, "127.0.0.1:8021".parse().unwrap());
        assert_eq!(ftp.passive_ports, (60000, 60100));
    }

    /// `host_key` under `ssh` names the persistent host key file.
    #[test]
    fn ssh_host_key_parses() {
        let doc: KdlDocument = r#"
services {
    ssh {
        tcp "127.0.0.1" 8022
        host_key "/etc/usrv/ssh_host_key"
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let ssh = cfg.services.unwrap().ssh.unwrap();
        assert_eq!(ssh.host_key.as_deref(), Some("/etc/usrv/ssh_host_key"));
    }

    #[test]
    fn parse_identity_section() {
        let doc: KdlDocument = r#"
identity {
    node_id "VK2DOT"
    node_alias "VKDOT"
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.identity.node_id.as_ref().unwrap().to_string(), "VK2DOT");
        assert_eq!(cfg.identity.node_alias, "VKDOT");
    }

    #[test]
    fn a_quoted_node_name_is_the_same_key_as_its_bare_spelling() {
        let cfg = parse(
            r#"
"identity" {
    "node_id" "N7LEM"
    "node_alias" "LEM"
}
"mail" {
    "sysop_calls" {
        "-" "N7LEM"
    }
    "forward_remote" {
        "id" "VK2DOT"
    }
}
"#,
        )
        .unwrap();
        assert_eq!(cfg.identity.node_id.unwrap().to_string(), "N7LEM");
        assert_eq!(cfg.identity.node_alias, "LEM");
        let mail = cfg.mail.unwrap();
        assert_eq!(mail.sysop_calls.iter().map(|c| c.to_string()).collect::<Vec<_>>(), ["N7LEM"]);
        assert_eq!(mail.forward_remotes[0].id.as_ref().unwrap().to_string(), "VK2DOT");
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
        assert_eq!(
            value_error("identity { node_alias 5 }"),
            "node_alias = \"5\": expected a string"
        );
        assert_eq!(
            value_error("beacons { full_ctext \"yes\" }"),
            "full_ctext = \"yes\": expected #true or #false"
        );
        assert_eq!(
            value_error("mail { max_tx_size \"lots\" }"),
            "max_tx_size = \"lots\": expected an integer"
        );
        assert_eq!(value_error("aprs { lat \"north\" }"), "lat = \"north\": expected a number");
        assert_eq!(
            value_error("mail { sysop_calls { - 42 } }"),
            "sysop_calls = \"42\": expected a string"
        );
    }

    #[test]
    fn a_value_out_of_range_is_an_error() {
        assert_eq!(
            value_error("services { telnet { port 70000 } }"),
            "port = \"70000\": expected an integer from 0 to 65535"
        );
        assert_eq!(
            value_error("tnc_emu_port { streams 300 }"),
            "streams = \"300\": expected an integer from 0 to 255"
        );
        assert_eq!(
            value_error("mail { forward_remote { id \"VK2DOT\"\n ax25 port=200 } }"),
            "ax25 port = \"200\": expected a port number from 1 to 128"
        );
    }

    #[test]
    fn a_value_that_does_not_parse_is_an_error() {
        assert_eq!(
            value_error("identity { node_id \"not a call\" }"),
            "node_id = \"not a call\": not a callsign: callsign base too long (max 6 characters): \
             not a call"
        );
        assert_eq!(
            value_error("mail { maint_interval \"soon\" }"),
            "maint_interval = \"soon\": not a duration such as \"24h\" or \"90m\""
        );
        assert_eq!(
            value_error("services { telnet { tcp \"not a host\" 8010 } }"),
            "tcp = \"not a host\": expected an IP address or *"
        );
        assert_eq!(
            value_error("services { telnet { tcp \"127.0.0.1\" 70000 } }"),
            "tcp = \"70000\": expected an integer from 0 to 65535"
        );
        assert_eq!(
            value_error("mail { filters { fbb_filter { action \"\" } } }"),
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
            value_error("services { telnet { tcp \"::1\" 8010 { tls { cert 5; key \"k\" } } } }"),
            "cert = \"5\": expected a string"
        );
        let cfg = parse("services { telnet { tcp \"::1\" 8010 } }").unwrap();
        assert_eq!(
            cfg.services.unwrap().telnet.unwrap().tcp[0].addr,
            "[::1]:8010".parse().unwrap()
        );
    }

    #[test]
    fn the_relay_binds_where_it_is_told() {
        let cfg = parse(
            r#"
services {
    relay {
        tcp "127.0.0.1" 8772
        fallback_to_relay #true
    }
}
"#,
        )
        .unwrap();
        let relay = cfg.services.unwrap().relay.unwrap();
        assert_eq!(relay.tcp[0].addr, "127.0.0.1:8772".parse().unwrap());
        assert!(relay.fallback_to_relay);

        let cfg = parse("services { relay { port 8772 } }").unwrap();
        let relay = cfg.services.unwrap().relay.unwrap();
        assert_eq!(relay.tcp[0].addr, "0.0.0.0:8772".parse().unwrap());
        assert!(!relay.fallback_to_relay);

        let err = parse("relay { port 8772 }").unwrap_err().to_string();
        assert!(err.contains(r#"unknown key "relay""#), "{err}");
    }

    #[test]
    fn parse_services_with_ports() {
        let doc: KdlDocument = r#"
telnet {
    port 9000
}
http {
    port 9080
}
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
            let doc: KdlDocument = format!("isp {{\n{isp}\n}}").parse().unwrap();
            parse_station_config(&doc).map(|cfg| (cfg.isp.smtp_security, cfg.isp.pop3_security))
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
mail {
    personal_lifetime_days 60
    maint_interval "12h"
    autofwd {
        enabled #true
        reselect_interval_secs 7200
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let mail = cfg.mail.as_ref().expect("mail should be Some");
        assert_eq!(mail.personal_lifetime_days, 60);
        assert_eq!(mail.maint_interval, Some(std::time::Duration::from_secs(12 * 3600)));
        assert!(mail.autofwd.enabled);
        assert_eq!(mail.autofwd.reselect_interval_secs, 7200);
    }

    #[test]
    fn parse_mail_maint_interval_zero_disables() {
        let doc: KdlDocument = r#"
mail {
    maint_interval 0
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let mail = cfg.mail.as_ref().expect("mail should be Some");
        assert_eq!(mail.maint_interval, None);
    }

    #[test]
    fn parse_mail_maint_interval_compound_duration() {
        let doc: KdlDocument = r#"
mail {
    maint_interval "1d12h"
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let mail = cfg.mail.as_ref().expect("mail should be Some");
        assert_eq!(mail.maint_interval, Some(std::time::Duration::from_secs(36 * 3600)));
    }

    #[test]
    fn parse_forward_remotes() {
        let doc: KdlDocument = r#"
mail {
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
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let mail = cfg.mail.as_ref().unwrap();
        assert_eq!(mail.forward_remotes.len(), 1);
        assert_eq!(mail.forward_remotes[0].id.as_ref().unwrap().to_string(), "W1AW");
        assert_eq!(mail.forward_remotes[0].to_calls, vec!["N7LEM", "VK2DOT"]);
        assert_eq!(mail.forward_remotes[0].fwd_interval, 1800);
        assert!(mail.forward_remotes[0].allow_b1);
    }

    #[test]
    fn parse_duration_integer_format() {
        let doc: KdlDocument = r#"
beacons {
    id_interval 30
    ctext "Hello"
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.beacons.id_interval, Some(Duration::from_secs(30)));
        assert_eq!(cfg.beacons.ctext, "Hello");
    }

    #[test]
    fn parse_duration_serde_format() {
        let doc: KdlDocument = r#"
beacons {
    id_interval {
        secs 10
        nanos 0
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert_eq!(cfg.beacons.id_interval, Some(Duration::from_secs(10)));
    }

    #[test]
    fn parse_top_level_flags() {
        let doc: KdlDocument = r#"
node_enabled #true
buffers 500
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        assert!(cfg.node_enabled);
        assert_eq!(cfg.buffers, 500);
    }

    #[test]
    fn parse_comprehensive_config() {
        let doc: KdlDocument = r#"
identity {
    node_id "N7LEM"
    node_alias "LEMHUB"
}
ax25 {
    max_links 32
    paclen 200
    t3 300
}
netrom {
    obs_init 8
    min_qual 20
    max_hops 5
}
transport {
    retries 5
    window 6
    max_circuits 64
}
telnet {
    port 9000
}
http {
    port 9080
}
beacons {
    ctext "Welcome to N7LEM!\r\n"
    id_msg "N7LEM NET/ROM node"
}
chat {
    enabled #true
    welcome "Welcome to chat!"
}
telemetry {
    otlp_endpoint "http://localhost:4317"
    service_name "n7lem-node"
    log_filter "ubpq=debug,tower=warn"
}
security {
    sysop_password "s3cret"
}
storage {
    sqlite_data_dir "./data/db"
}
mail {
    personal_lifetime_days 60
    autofwd {
        enabled #true
        reselect_interval_secs 7200
    }
}
"#
        .parse()
        .unwrap();

        let sc = parse_station_config(&doc).unwrap();

        assert_eq!(sc.identity.node_id.as_ref().unwrap().to_string(), "N7LEM");
        assert_eq!(sc.identity.node_alias, "LEMHUB");
        assert_eq!(sc.services.as_ref().unwrap().telnet.as_ref().unwrap().tcp[0].addr.port(), 9000);
        assert_eq!(sc.services.as_ref().unwrap().http.as_ref().unwrap().tcp[0].addr.port(), 9080);
        assert_eq!(sc.beacons.ctext, "Welcome to N7LEM!\r\n");
        assert_eq!(sc.beacons.id_msg, "N7LEM NET/ROM node");
        let chat = sc.services.as_ref().unwrap().chat.as_ref().unwrap();
        assert_eq!(chat.welcome, "Welcome to chat!");
        assert_eq!(sc.telemetry.otlp_endpoint.as_deref(), Some("http://localhost:4317"));
        assert_eq!(sc.telemetry.service_name, "n7lem-node");
        assert_eq!(sc.telemetry.log_filter, "ubpq=debug,tower=warn");
        assert_eq!(sc.security.sysop_password, "s3cret");
        assert_eq!(sc.storage.sqlite_data_dir, "./data/db");
        let mail = sc.mail.as_ref().expect("mail should be Some");
        assert_eq!(mail.personal_lifetime_days, 60);
        assert!(mail.autofwd.enabled);
        assert_eq!(mail.autofwd.reselect_interval_secs, 7200);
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
    fn http_rhp_enabled_without_a_binding_is_accepted() {
        accept("services { http { rhp_enabled #false } }");
    }

    #[test]
    fn a_flat_mail_protocol_beside_a_mail_block_is_read() {
        let sc = accept(
            r#"
mail {
    personal_lifetime_days 60
}
smtp {
    port 2525
}
"#,
        );
        let mail = sc.services.as_ref().unwrap().mail.as_ref().unwrap();
        assert_eq!(mail.smtp.as_ref().unwrap().tcp[0].addr.port(), 2525);
        assert_eq!(sc.mail.as_ref().unwrap().personal_lifetime_days, 60);
    }

    /// A protocol inside the top-level `mail` section is read whether
    /// or not an unrelated `services` block exists.
    #[test]
    fn a_protocol_inside_the_mail_section_is_read_beside_a_services_block() {
        let with_services = accept(
            r#"
services {
    telnet {
        port 8010
    }
}
mail {
    smtp {
        port 2525
    }
}
"#,
        );
        let mail = with_services.services.as_ref().unwrap().mail.as_ref().unwrap();
        assert_eq!(mail.smtp.as_ref().unwrap().tcp[0].addr.port(), 2525);
    }

    /// A service written at the top level is read even when a
    /// `services` block configures something else.
    #[test]
    fn a_legacy_top_level_service_is_read_beside_a_services_block() {
        let sc = accept(
            r#"
services {
    http {
        port 8080
    }
}
telnet {
    port 9000
}
"#,
        );
        let svc = sc.services.as_ref().unwrap();
        assert_eq!(svc.http.as_ref().unwrap().tcp[0].addr.port(), 8080);
        assert_eq!(svc.telnet.as_ref().unwrap().tcp[0].addr.port(), 9000);
    }

    #[test]
    fn a_services_block_wins_over_the_legacy_spelling() {
        let sc = accept(
            r#"
services {
    telnet {
        port 8010
    }
}
telnet {
    port 9000
}
"#,
        );
        assert_eq!(sc.services.unwrap().telnet.unwrap().tcp[0].addr.port(), 8010);
    }

    #[test]
    fn the_legacy_port_form_wins_over_a_tcp_binding() {
        let sc = accept(
            r#"
telnet {
    port 9000
    tcp "127.0.0.1" 9001
}
"#,
        );
        assert_eq!(sc.services.unwrap().telnet.unwrap().tcp[0].addr.port(), 9000);
    }

    #[test]
    fn a_tls_pair_missing_its_certificate_is_refused() {
        assert_eq!(
            value_error(
                r#"
telnet {
    tcp "127.0.0.1" 9000 {
        tls {
            key "/k"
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
        address {
            ax25 "not a callsign"
        }
    }
}
"#,
        )
        .expect_err("an unparseable callsign is an error");
        assert!(err.to_string().contains("address > ax25"), "got: {err}");
    }

    /// How a partner is reached sits beside its callsign, and a
    /// partner that says nothing is reached by NET/ROM (usrv-bdz).
    #[test]
    fn a_forward_remote_says_how_it_is_reached() {
        let doc: KdlDocument = r#"
mail {
    forward_remote {
        id "W1AW"
        ax25 port=2 via="G8BPQ-1, RELAY-7"
    }
    forward_remote {
        id "VK2DOT"
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let remotes = &cfg.mail.as_ref().unwrap().forward_remotes;

        assert_eq!(
            remotes[0].via,
            ForwardVia::Ax25 {
                port: crate::types::port::Num::new(2).unwrap(),
                via: vec![
                    station::Id::try_from("G8BPQ-1").unwrap(),
                    station::Id::try_from("RELAY-7").unwrap(),
                ],
            }
        );
        assert_eq!(remotes[1].via, ForwardVia::Netrom, "said nothing, so NET/ROM");
        assert_eq!(
            value_error("mail { forward_remote { id \"NOSUCH\"\n ax25 port=0 } }"),
            "ax25 port = \"0\": expected a port number from 1 to 128",
            "port 0 is not a port, and is not quietly read as port 1"
        );
    }

    #[test]
    fn a_partner_may_be_reached_by_abtp_with_a_password() {
        let doc: KdlDocument = r#"
mail {
    forward_remote {
        id "VK2DOT"
        abtp password="s3cret" call="VK2DOT-3"
    }
    forward_remote {
        id "W1AW"
        abtp password="other"
    }
    forward_remote {
        id "G8BPQ"
    }
}
"#
        .parse()
        .unwrap();
        let cfg = parse_station_config(&doc).unwrap();
        let remotes = &cfg.mail.as_ref().unwrap().forward_remotes;
        assert_eq!(
            remotes[0].abtp,
            Some(config::AbtpPartner {
                password: crate::types::abtp::Password::new("s3cret").unwrap(),
                call: Some(station::Id::parse("VK2DOT-3").unwrap()),
            })
        );
        assert_eq!(
            remotes[1].abtp,
            Some(config::AbtpPartner {
                password: crate::types::abtp::Password::new("other").unwrap(),
                call: None,
            })
        );
        assert_eq!(remotes[2].abtp, None);
    }

    #[test]
    fn an_abtp_block_without_a_password_is_refused() {
        let err = parse(
            r#"
mail {
    forward_remote {
        id "VK2DOT"
        abtp password=""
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
mail {
    forward_remote {
        id "VK2DOT"
        abtp call="VK2DOT-3"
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
    mail {
        abtp {
            address {
                ax25 "N7LEM-3"
                netrom "LEMABT" quality=200
            }
        }
    }
}
"#,
        )
        .unwrap();
        let abtp = cfg.services.unwrap().mail.unwrap().abtp.unwrap();
        assert_eq!(
            abtp.address,
            vec![
                config::services::Address::Ax25(station::Id::parse("N7LEM-3").unwrap()),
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
        address {
            netrom "WX"
        }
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
    mail {
        address {
            ax25 "N7LEM-1"
            netrom "LEMBBS" quality=200
        }
    }
    chat {
        address {
            ax25 "N7LEM-4"
        }
    }
}
"#,
        );
        let svc = sc.services.as_ref().unwrap();
        assert_eq!(svc.mail.as_ref().unwrap().address.len(), 2);
        assert_eq!(svc.chat.as_ref().unwrap().address.len(), 1);
    }

    #[test]
    fn both_lifetime_override_spellings_are_accepted() {
        let sc = accept(
            r#"
mail {
    ltfrom_entry {
        call "N7LEM"
        days 30
    }
    ltfrom {
        - {
            call "VK2DOT"
            days 45
        }
    }
}
"#,
        );
        // The singular spelling wins, as it did before the audit.
        let ltfrom = &sc.mail.as_ref().unwrap().ltfrom;
        assert_eq!(ltfrom.len(), 1);
        assert_eq!(ltfrom[0].call, "N7LEM");
    }

    #[test]
    fn chat_configured_in_both_places_takes_the_services_block() {
        let sc = accept(
            r#"
services {
    chat {
        welcome "in services"
    }
}
chat {
    welcome "legacy"
}
"#,
        );
        assert_eq!(sc.services.unwrap().chat.unwrap().welcome, "in services");
    }

    #[test]
    fn a_gps_source_variant_is_accepted() {
        let sc = accept(
            r#"
aprs {
    id "N7LEM-9"
    gps_source {
        Serial {
            device "/dev/ttyU0"
            baud 4800
        }
    }
}
"#,
        );
        assert!(matches!(
            sc.aprs.gps_source,
            Some(crate::types::config::GpsSourceConfig::Serial { .. })
        ));
    }

    #[test]
    fn a_spawn_service_declares_where_it_answers() {
        let sc = accept(
            r#"
services {
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address {
            ax25 "N7LEM-3"
            netrom "WX" quality=200
        }
    }
}
"#,
        );
        let spawn = &sc.services.as_ref().unwrap().spawn;
        assert_eq!(spawn.len(), 1);
        assert_eq!(spawn[0].name, "WX");
        assert_eq!(spawn[0].program, std::path::PathBuf::from("/usr/local/bin/wx"));
        assert_eq!(spawn[0].address.len(), 2);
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
            r#"identity {
    node_idd "N7LEM"
}
"#,
        )
        .expect_err("misspelled key");
        assert_eq!(
            err.to_string(),
            "configuration does not match the schema:\n  line 2: unknown key \"node_idd\" \
             in identity (did you mean \"node_id\"?)"
        );
    }
}
