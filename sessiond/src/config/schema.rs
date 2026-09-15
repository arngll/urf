// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The configuration schema, and the audit that holds a file to it.
//!
//! Design: [config-schema](/docs/design/config-schema.md)
//!
//! Every section of the configuration file declares the keys it
//! accepts and what each one takes — a value, a block, repeated
//! blocks, or dash-separated items.  [`validate`] walks a parsed
//! document against that declaration and reports what does not fit:
//! a key no section accepts, a block after a key that takes a value,
//! a section repeated where one is allowed, a key spelled for a
//! different section.
//!
//! The schema is data, not a by-product of parsing.  What a file may
//! contain therefore does not depend on which branches the parser
//! takes while reading it — the property an earlier design, which
//! recorded keys as they were looked up, could not hold.
//!
//! A key the parser reads must appear here or the audit rejects it;
//! the parser's own tests, which set real keys and assert the values
//! that come back, are what catch an omission.

use kdl::{KdlDocument, KdlNode};

use crate::config::ConfigError;

// ── Key types ────────────────────────────────────────────────────

/// What a key takes.
///
/// This is the key's structure — a value, a block, a list — not the
/// type of the value itself, which nothing yet checks (usrv-1ny.5).
#[derive(Debug, Clone, Copy)]
pub enum Type {
    /// A value: `key "text"`, `key 10`, `key #true`.
    Value,
    /// A value that may repeat: `ax25 "N7LEM-1"` `ax25 "N7LEM-2"`.
    Values,
    /// Values, and children that are a section of their own when
    /// present: the serde spelling of a setting — `maint_interval "24h"`
    /// written as `maint_interval { secs 86400 }`.
    ValueOrBlock(&'static Section),
    /// The same, repeating: `tcp "127.0.0.1" 9000 { tls { … } }`
    /// `tcp "::1" 9000`.
    ValuesOrBlocks(&'static Section),
    /// A block, which may appear once: `identity { … }`.
    Block(&'static Section),
    /// A block that may repeat: `spawn "A" { … }` `spawn "B" { … }`.
    Blocks(&'static Section),
    /// Dash items with values: `sysop_calls { - "N7LEM" }`.
    ValueItems,
    /// Dash items with blocks: `ltfrom { - { call "N7LEM"; days 30 } }`.
    BlockItems(&'static Section),
    /// Any key, each with a value.
    FreeForm,
}

/// One section of the configuration file.
#[derive(Debug)]
pub struct Section {
    /// The section's name in diagnostics.
    pub name: &'static str,
    /// The keys it accepts.
    pub keys: &'static [(&'static str, Type)],
}

impl Section {
    /// The declared spelling and type of `key`, if this section
    /// accepts it.  The declared spelling is returned because it
    /// outlives the document being validated.
    fn key_type(&self, key: &str) -> Option<(&'static str, Type)> {
        self.keys.iter().find(|(name, _)| *name == key).copied()
    }
}

// ── Leaf sections ────────────────────────────────────────────────

/// The serde spelling of a duration.
static DURATION: Section =
    Section { name: "duration", keys: &[("secs", Type::Value), ("nanos", Type::Value)] };

/// A TLS certificate pair on a TCP binding.
static TLS_INLINE: Section =
    Section { name: "tls", keys: &[("cert", Type::Value), ("key", Type::Value)] };

/// One `tcp "host" port` binding, which may have a TLS pair.
static TCP_BINDING: Section = Section { name: "tcp", keys: &[("tls", Type::Block(&TLS_INLINE))] };

/// The keys every listening service accepts.  A `tcp` binding
/// takes its host and port as arguments; its block is optional.
const BINDING_KEYS: [(&str, Type); 2] =
    [("port", Type::Value), ("tcp", Type::ValuesOrBlocks(&TCP_BINDING))];

/// A service that only listens (SMTP, POP3, NNTP, IMAP, finger, telnet).
static LISTENER: Section = Section { name: "service", keys: &BINDING_KEYS };

static SSH: Section = Section {
    name: "ssh",
    keys: &[
        ("port", Type::Value),
        ("tcp", Type::ValuesOrBlocks(&TCP_BINDING)),
        ("host_key", Type::Value),
    ],
};

static HTTP: Section = Section {
    name: "http",
    keys: &[
        ("port", Type::Value),
        ("tcp", Type::ValuesOrBlocks(&TCP_BINDING)),
        ("rhp_enabled", Type::Value),
    ],
};

static FTP: Section = Section {
    name: "ftp",
    keys: &[
        ("port", Type::Value),
        ("tcp", Type::ValuesOrBlocks(&TCP_BINDING)),
        ("passive_ports", Type::Value),
    ],
};

static IDENTITY: Section = Section {
    name: "identity",
    keys: &[
        ("node_id", Type::Value),
        ("node_alias", Type::Value),
        ("netrom_id", Type::Value),
        ("ax25_id", Type::Value),
    ],
};

static ENGINE: Section = Section { name: "engine", keys: &[("address", Type::Value)] };

static BEACONS: Section = Section {
    name: "beacons",
    keys: &[
        ("id_interval", Type::ValueOrBlock(&DURATION)),
        ("bt_interval", Type::ValueOrBlock(&DURATION)),
        ("id_msg", Type::Value),
        ("ctext", Type::Value),
        ("info_msg", Type::Value),
        ("btext", Type::Value),
        ("hf_ctext", Type::Value),
        ("full_ctext", Type::Value),
    ],
};

static TELEMETRY: Section = Section {
    name: "telemetry",
    keys: &[
        ("otlp_endpoint", Type::Value),
        ("service_name", Type::Value),
        ("log_filter", Type::Value),
    ],
};

static SECURITY: Section = Section {
    name: "security",
    keys: &[
        ("sysop_password", Type::Value),
        ("srp_enable_bbs", Type::Value),
        ("srp_enable_internode", Type::Value),
    ],
};

static TLS_FILES: Section = Section {
    name: "tls",
    keys: &[("cert_path", Type::Value), ("key_path", Type::Value), ("auto_cert", Type::Value)],
};

static STORAGE: Section = Section {
    name: "storage",
    keys: &[
        ("config_file_path", Type::Value),
        ("data_dir", Type::Value),
        ("sqlite_data_dir", Type::Value),
    ],
};

static LOCATION: Section = Section {
    name: "location",
    keys: &[
        ("locator", Type::Value),
        ("map_comment", Type::Value),
        ("node_map_server", Type::Value),
        ("chat_map_server", Type::Value),
        ("enable_m0lte_map", Type::Value),
        ("enable_oarc_api", Type::Value),
    ],
};

static WL2K: Section = Section {
    name: "wl2k",
    keys: &[("enabled", Type::Value), ("id", Type::Value), ("grid", Type::Value)],
};

static LOGGING: Section = Section {
    name: "logging",
    keys: &[
        ("log_all_connects", Type::Value),
        ("log_l4_connects", Type::Value),
        ("mon_to_file", Type::Value),
        ("adif_enabled", Type::Value),
        ("save_mh", Type::Value),
    ],
};

static MQTT: Section = Section {
    name: "mqtt",
    keys: &[
        ("host", Type::Value),
        ("port", Type::Value),
        ("user", Type::Value),
        ("password", Type::Value),
    ],
};

static ISP: Section = Section {
    name: "isp",
    keys: &[
        ("enabled", Type::Value),
        ("smtp_host", Type::Value),
        ("smtp_port", Type::Value),
        ("smtp_tls", Type::Value),
        ("pop3_host", Type::Value),
        ("pop3_port", Type::Value),
        ("pop3_tls", Type::Value),
        ("account_name", Type::Value),
        ("account_pass", Type::Value),
        ("auth_needed", Type::Value),
        ("gmail_mode", Type::Value),
        ("ehlo_name", Type::Value),
        ("my_domain", Type::Value),
        ("poll_interval_secs", Type::Value),
        ("ampr_direct", Type::Value),
        ("remote_email", Type::Value),
    ],
};

static RELAY: Section = Section {
    name: "relay",
    keys: &[
        ("tcp", Type::ValuesOrBlocks(&TCP_BINDING)),
        ("port", Type::Value),
        ("fallback_to_relay", Type::Value),
    ],
};

static TNC_EMU: Section = Section {
    name: "tnc_emu_port",
    keys: &[
        ("enabled", Type::Value),
        ("mode", Type::Value),
        ("pty_path", Type::Value),
        ("streams", Type::Value),
        ("callsign", Type::Value),
        ("appl_mask", Type::Value),
    ],
};

static UPNP_MAPPING: Section = Section {
    name: "upnp_mapping",
    keys: &[("protocol", Type::Value), ("lan_port", Type::Value), ("wan_port", Type::Value)],
};

static UPNP: Section = Section {
    name: "upnp",
    keys: &[("enabled", Type::Value), ("upnp_mapping", Type::Blocks(&UPNP_MAPPING))],
};

static GPSD: Section =
    Section { name: "Gpsd", keys: &[("host", Type::Value), ("port", Type::Value)] };

static BLUE_NMEA: Section =
    Section { name: "BlueNmea", keys: &[("host", Type::Value), ("port", Type::Value)] };

static SERIAL: Section =
    Section { name: "Serial", keys: &[("device", Type::Value), ("baud", Type::Value)] };

static GPS_SOURCE: Section = Section {
    name: "gps_source",
    keys: &[
        ("Gpsd", Type::Block(&GPSD)),
        ("BlueNmea", Type::Block(&BLUE_NMEA)),
        ("Serial", Type::Block(&SERIAL)),
    ],
};

static APRS_ALIAS: Section =
    Section { name: "path alias", keys: &[("call", Type::Value), ("max_hops", Type::Value)] };

static APRS: Section = Section {
    name: "aprs",
    keys: &[
        ("id", Type::Value),
        ("dest", Type::Value),
        ("is_host", Type::Value),
        ("is_port", Type::Value),
        ("is_passcode", Type::Value),
        ("is_filter", Type::Value),
        ("beacon_interval", Type::Value),
        ("beacon_path", Type::ValueItems),
        ("gated_path", Type::ValueItems),
        ("symbol_table", Type::Value),
        ("symbol_code", Type::Value),
        ("lat", Type::Value),
        ("lon", Type::Value),
        ("phg", Type::Value),
        ("status_msg", Type::Value),
        ("port_mask", Type::Value),
        ("rx_only", Type::Value),
        ("trace_call", Type::Blocks(&APRS_ALIAS)),
        ("trace_calls", Type::BlockItems(&APRS_ALIAS)),
        ("flood_call", Type::Blocks(&APRS_ALIAS)),
        ("flood_calls", Type::BlockItems(&APRS_ALIAS)),
        ("max_stations", Type::Value),
        ("icon_file", Type::Value),
        ("gps_source", Type::Block(&GPS_SOURCE)),
        ("save_msgs", Type::Value),
    ],
};

static LIFETIME: Section =
    Section { name: "lifetime override", keys: &[("call", Type::Value), ("days", Type::Value)] };

static FBB_FILTER: Section = Section {
    name: "fbb_filter",
    keys: &[
        ("action", Type::Value),
        ("msg_type", Type::Value),
        ("from", Type::Value),
        ("at", Type::Value),
        ("to", Type::Value),
        ("bid", Type::Value),
        ("max_len", Type::Value),
    ],
};

static MAIL_FILTERS: Section = Section {
    name: "filters",
    keys: &[
        ("rej_from", Type::ValueItems),
        ("rej_to", Type::ValueItems),
        ("rej_at", Type::ValueItems),
        ("rej_bid", Type::ValueItems),
        ("hold_from", Type::ValueItems),
        ("hold_to", Type::ValueItems),
        ("hold_at", Type::ValueItems),
        ("hold_bid", Type::ValueItems),
        ("bad_words", Type::ValueItems),
        ("filter_wp_bulls", Type::Value),
        ("dont_check_from_call", Type::Value),
        ("refuse_bulls", Type::Value),
        ("fbb_filter", Type::Blocks(&FBB_FILTER)),
    ],
};

static AUTOFWD: Section = Section {
    name: "autofwd",
    keys: &[
        ("enabled", Type::Value),
        ("reselect_interval_secs", Type::Value),
        ("persist", Type::Value),
        ("file", Type::Value),
    ],
};

static FORWARD_REMOTE: Section = Section {
    name: "forward_remote",
    keys: &[
        ("id", Type::Value),
        ("enabled", Type::Value),
        ("to_calls", Type::ValueItems),
        ("at_calls", Type::ValueItems),
        ("ha_patterns", Type::ValueItems),
        ("ha_patterns_personal", Type::ValueItems),
        ("fwd_interval", Type::Value),
        ("rev_fwd_interval", Type::Value),
        ("reverse_flag", Type::Value),
        ("max_fbb_block_size", Type::Value),
        ("allow_blocked", Type::Value),
        ("allow_compressed", Type::Value),
        ("allow_b1", Type::Value),
        ("allow_b2", Type::Value),
        ("send_ctrl_z", Type::Value),
        ("personal_only", Type::Value),
        ("send_new", Type::Value),
        ("con_timeout", Type::Value),
        ("bbsha", Type::Value),
        ("fwd_times", Type::ValueItems),
        ("connect_script", Type::ValueItems),
        ("ax25", Type::Value),
        ("abtp", Type::Value),
    ],
};

/// `services { mail { … } }` — where the BBS answers, and its
/// protocol services.
static ABTP: Section = Section { name: "abtp", keys: &[("address", Type::Block(&ADDRESS))] };

static SERVICES_MAIL: Section = Section {
    name: "mail",
    keys: &[
        ("address", Type::Block(&ADDRESS)),
        ("smtp", Type::Block(&LISTENER)),
        ("pop3", Type::Block(&LISTENER)),
        ("nntp", Type::Block(&LISTENER)),
        ("imap", Type::Block(&LISTENER)),
        ("ftp", Type::Block(&FTP)),
        ("abtp", Type::Block(&ABTP)),
    ],
};

static MAIL: Section = Section {
    name: "mail",
    keys: &[
        // Mail settings.
        ("data_dir", Type::Value),
        ("sysop_calls", Type::ValueItems),
        ("otp_keyphrase", Type::Value),
        ("wp_enabled", Type::Value),
        ("personal_lifetime_days", Type::Value),
        ("bulletin_lifetime_days", Type::Value),
        ("traffic_lifetime_days", Type::Value),
        ("bid_lifetime_days", Type::Value),
        ("maint_interval", Type::ValueOrBlock(&DURATION)),
        ("ltfrom_entry", Type::Blocks(&LIFETIME)),
        ("ltfrom", Type::BlockItems(&LIFETIME)),
        ("ltto_entry", Type::Blocks(&LIFETIME)),
        ("ltto", Type::BlockItems(&LIFETIME)),
        ("ltat_entry", Type::Blocks(&LIFETIME)),
        ("ltat", Type::BlockItems(&LIFETIME)),
        ("four_char_cont", Type::Value),
        ("readdress_local", Type::Value),
        ("readdress_received", Type::Value),
        ("warn_no_route", Type::Value),
        ("send_p_to_multiple", Type::Value),
        ("max_tx_size", Type::Value),
        ("max_rx_size", Type::Value),
        ("dont_hold_new_users", Type::Value),
        ("send_sys_to_sysop_call", Type::Value),
        ("send_bbs_to_sysop_call", Type::Value),
        ("send_non_delivery_msgs", Type::Value),
        ("localtime", Type::Value),
        ("max_age_days", Type::Value),
        ("user_lifetime_days", Type::Value),
        ("fwd_aliases", Type::ValueItems),
        ("override_unsent", Type::Value),
        ("suppress_maint_email", Type::Value),
        ("generate_traffic_report", Type::Value),
        ("forward_remote", Type::Blocks(&FORWARD_REMOTE)),
        ("filters", Type::Block(&MAIL_FILTERS)),
        ("autofwd", Type::Block(&AUTOFWD)),
        // Where the BBS answers callers.
        ("address", Type::Block(&ADDRESS)),
        // The protocol services may also be written here.
        ("smtp", Type::Block(&LISTENER)),
        ("pop3", Type::Block(&LISTENER)),
        ("nntp", Type::Block(&LISTENER)),
        ("imap", Type::Block(&LISTENER)),
        ("ftp", Type::Block(&FTP)),
    ],
};

static CHAT_LINK: Section =
    Section { name: "link", keys: &[("remote", Type::Value), ("alias", Type::Value)] };

static CHAT: Section = Section {
    name: "chat",
    keys: &[
        ("address", Type::Block(&ADDRESS)),
        ("welcome", Type::Value),
        ("link", Type::Blocks(&CHAT_LINK)),
        ("chat_link", Type::Blocks(&CHAT_LINK)),
    ],
};

static ADDRESS: Section = Section {
    name: "address",
    keys: &[
        ("tcp", Type::ValuesOrBlocks(&TCP_BINDING)),
        ("ax25", Type::Values),
        ("netrom", Type::Values),
    ],
};

static SPAWN: Section = Section {
    name: "spawn",
    keys: &[("command", Type::Value), ("timeout", Type::Value), ("address", Type::Block(&ADDRESS))],
};

static FREE_FORM: Section = Section { name: "embedded_configs", keys: &[("", Type::FreeForm)] };

/// The services a station may offer, written under `services` or —
/// the legacy layout — at the top level.
const SERVICE_KEYS: [(&str, Type); 11] = [
    ("relay", Type::Block(&RELAY)),
    ("telnet", Type::Block(&LISTENER)),
    ("ssh", Type::Block(&SSH)),
    ("http", Type::Block(&HTTP)),
    ("finger", Type::Block(&LISTENER)),
    ("chat", Type::Block(&CHAT)),
    ("smtp", Type::Block(&LISTENER)),
    ("pop3", Type::Block(&LISTENER)),
    ("nntp", Type::Block(&LISTENER)),
    ("imap", Type::Block(&LISTENER)),
    ("ftp", Type::Block(&FTP)),
];

static SERVICES: Section = Section {
    name: "services",
    keys: &[
        ("telnet", Type::Block(&LISTENER)),
        ("ssh", Type::Block(&SSH)),
        ("http", Type::Block(&HTTP)),
        ("finger", Type::Block(&LISTENER)),
        ("chat", Type::Block(&CHAT)),
        ("mail", Type::Block(&SERVICES_MAIL)),
        ("smtp", Type::Block(&LISTENER)),
        ("pop3", Type::Block(&LISTENER)),
        ("nntp", Type::Block(&LISTENER)),
        ("imap", Type::Block(&LISTENER)),
        ("ftp", Type::Block(&FTP)),
        ("relay", Type::Block(&RELAY)),
        ("spawn", Type::Blocks(&SPAWN)),
    ],
};

/// The whole configuration file.
pub static STATION: Section = Section {
    name: "the top level",
    keys: &[
        ("identity", Type::Block(&IDENTITY)),
        ("engine", Type::Block(&ENGINE)),
        ("beacons", Type::Block(&BEACONS)),
        ("services", Type::Block(&SERVICES)),
        ("telemetry", Type::Block(&TELEMETRY)),
        ("security", Type::Block(&SECURITY)),
        ("tls", Type::Block(&TLS_FILES)),
        ("storage", Type::Block(&STORAGE)),
        ("aprs", Type::Block(&APRS)),
        ("mail", Type::Block(&MAIL)),
        ("location", Type::Block(&LOCATION)),
        ("wl2k", Type::Block(&WL2K)),
        ("upnp", Type::Block(&UPNP)),
        ("logging", Type::Block(&LOGGING)),
        ("mqtt", Type::Block(&MQTT)),
        ("isp", Type::Block(&ISP)),
        ("tnc_emu_port", Type::Blocks(&TNC_EMU)),
        ("embedded_configs", Type::Block(&FREE_FORM)),
        ("node_enabled", Type::Value),
        ("host_cmd_enabled", Type::Value),
        ("autosave", Type::Value),
        ("simple", Type::Value),
        ("buffers", Type::Value),
        // The legacy layout writes services at the top level.
        ("telnet", Type::Block(&LISTENER)),
        ("ssh", Type::Block(&SSH)),
        ("http", Type::Block(&HTTP)),
        ("finger", Type::Block(&LISTENER)),
        ("chat", Type::Block(&CHAT)),
        ("smtp", Type::Block(&LISTENER)),
        ("pop3", Type::Block(&LISTENER)),
        ("nntp", Type::Block(&LISTENER)),
        ("imap", Type::Block(&LISTENER)),
        ("ftp", Type::Block(&FTP)),
        ("spawn", Type::Blocks(&SPAWN)),
    ],
};

/// Whether `key` names a service, so the legacy top-level spelling
/// can be reported as superseded rather than unknown.
pub fn is_service_key(key: &str) -> bool {
    SERVICE_KEYS.iter().any(|(name, _)| *name == key)
}

// ── Audit ────────────────────────────────────────────────────────

/// Hold `root` to the schema, reporting everything that does not fit.
///
/// `source` is the file the document was parsed from, used to turn
/// node spans into line numbers.
pub fn validate(source: &str, root: &KdlDocument) -> Result<(), ConfigError> {
    let mut errors = Vec::new();
    walk(source, root, &STATION, &mut Vec::new(), &mut errors);
    if errors.is_empty() { Ok(()) } else { Err(ConfigError::Schema(errors)) }
}

/// The 1-based line a node starts on.
fn line_of(source: &str, node: &KdlNode) -> usize {
    let offset = node.span().offset().min(source.len());
    source[..offset].matches('\n').count() + 1
}

fn walk(
    source: &str,
    doc: &KdlDocument,
    section: &'static Section,
    path: &mut Vec<&'static str>,
    errors: &mut Vec<String>,
) {
    let mut seen: Vec<&str> = Vec::new();
    for node in doc.nodes() {
        let name = node.name().value();
        let line = line_of(source, node);
        let place = if path.is_empty() {
            "at the top level".to_string()
        } else {
            format!("in {}", path.join(" > "))
        };

        let Some((declared, ty)) = section.key_type(name) else {
            if matches!(section.keys.first(), Some((_, Type::FreeForm))) {
                if node.children().is_some() {
                    errors.push(format!(
                        "line {line}: \"{name}\" {place} takes a value, not a block"
                    ));
                }
                continue;
            }
            errors.push(unknown_key(line, name, &place, section));
            continue;
        };

        let once = !matches!(ty, Type::Values | Type::ValuesOrBlocks(_) | Type::Blocks(_));
        if once {
            if seen.contains(&name) {
                let what = match ty {
                    Type::Block(_) => "configured",
                    _ => "set",
                };
                errors.push(format!("line {line}: \"{name}\" is already {what} {place}"));
                continue;
            }
            seen.push(name);
        }

        match ty {
            Type::Value | Type::Values | Type::FreeForm => {
                if node.children().is_some() {
                    errors.push(format!(
                        "line {line}: \"{name}\" {place} takes a value, not a block"
                    ));
                }
            }
            Type::ValueOrBlock(sub) | Type::ValuesOrBlocks(sub) => {
                if let Some(children) = node.children() {
                    descend(source, children, sub, declared, path, errors);
                }
            }
            Type::Block(sub) => match node.children() {
                Some(children) => descend(source, children, sub, declared, path, errors),
                None => errors.push(format!("line {line}: \"{name}\" {place} takes a block")),
            },
            Type::Blocks(sub) => match node.children() {
                Some(children) => descend(source, children, sub, declared, path, errors),
                None => errors.push(format!("line {line}: \"{name}\" {place} takes a block")),
            },
            Type::ValueItems => {
                let Some(children) = node.children() else { continue };
                for item in children.nodes() {
                    let item_line = line_of(source, item);
                    if item.name().value() != "-" {
                        errors.push(format!(
                            "line {item_line}: \"{}\" {place} > {name}: this list takes \
                             `- \"value\"` items",
                            item.name().value()
                        ));
                    } else if item.children().is_some() {
                        errors.push(format!(
                            "line {item_line}: item {place} > {name} takes a value, not a block"
                        ));
                    }
                }
            }
            Type::BlockItems(sub) => {
                let Some(children) = node.children() else { continue };
                for item in children.nodes() {
                    let item_line = line_of(source, item);
                    if item.name().value() != "-" {
                        errors.push(format!(
                            "line {item_line}: \"{}\" {place} > {name}: this list takes \
                             `- {{ … }}` items",
                            item.name().value()
                        ));
                    } else if let Some(item_children) = item.children() {
                        path.push(declared);
                        walk(source, item_children, sub, path, errors);
                        path.pop();
                    }
                }
            }
        }
    }
}

fn descend(
    source: &str,
    children: &KdlDocument,
    sub: &'static Section,
    name: &'static str,
    path: &mut Vec<&'static str>,
    errors: &mut Vec<String>,
) {
    path.push(name);
    walk(source, children, sub, path, errors);
    path.pop();
}

/// The message for a key no section accepts.
fn unknown_key(line: usize, name: &str, place: &str, section: &'static Section) -> String {
    let hint = match nearest_key(name, section) {
        Some(near) => format!(" (did you mean \"{near}\"?)"),
        // A service written where services are not read is misplaced
        // rather than misspelled.
        None if is_service_key(name) => {
            " (services belong at the top level or under `services`)".to_string()
        }
        None => String::new(),
    };
    format!("line {line}: unknown key \"{name}\" {place}{hint}")
}

/// The key most plausibly intended: a completion of what was typed,
/// else the nearest spelling.
fn nearest_key(name: &str, section: &'static Section) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    // A truncation or an extension of a real key: `telem` for
    // `telemetry`, `sqlite_data_dirs` for `sqlite_data_dir`.
    let completion = section
        .keys
        .iter()
        .filter(|(key, _)| {
            let key = key.to_ascii_lowercase();
            !lower.is_empty()
                && lower.len() >= 3
                && (key.starts_with(&lower) || lower.starts_with(&key))
        })
        .min_by_key(|(key, _)| key.len().abs_diff(name.len()));
    if let Some((key, _)) = completion {
        return Some(key);
    }
    section
        .keys
        .iter()
        .map(|(key, _)| (distance(&lower, &key.to_ascii_lowercase()), *key))
        .filter(|(d, _)| *d <= 2 && *d < name.len())
        .min()
        .map(|(_, key)| key)
}

/// Optimal string alignment distance: Levenshtein, plus adjacent
/// transposition at cost one, since transposing is the commonest
/// typing slip.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit a config, returning the report or `None` when accepted.
    fn report(kdl: &str) -> Option<String> {
        let doc: KdlDocument = kdl.parse().expect("valid KDL");
        match validate(kdl, &doc) {
            Ok(()) => None,
            Err(e) => Some(e.to_string()),
        }
    }

    #[test]
    fn a_key_set_twice_in_a_section_is_reported() {
        let err = report("identity { node_id \"A\"\n node_id \"B\" }").expect("duplicate");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 2: \"node_id\" is already set in identity"
        );
        let err = report("mail { maint_interval \"1h\"\n maint_interval { secs 10 } }")
            .expect("duplicate");
        assert!(err.contains("\"maint_interval\" is already set in mail"), "got: {err}");
        let err = report("mail { sysop_calls { - \"A\" }\n sysop_calls { - \"B\" } }")
            .expect("duplicate");
        assert!(err.contains("\"sysop_calls\" is already set in mail"), "got: {err}");
    }

    #[test]
    fn keys_that_repeat_by_design_are_not_duplicates() {
        assert_eq!(
            report(
                r#"
services {
    telnet {
        tcp "127.0.0.1" 8010
        tcp "::1" 8010
    }
    mail {
        address {
            ax25 "N7LEM-1"
            ax25 "N7LEM-2"
            netrom "LEMBBS" quality=200
            netrom "LEMBB2" quality=100
        }
    }
    spawn "A" { command "/bin/a" }
    spawn "B" { command "/bin/b" }
}
mail {
    forward_remote { id "A" }
    forward_remote { id "B" }
}
"#
            ),
            None
        );
    }

    #[test]
    #[ignore]
    fn a_misspelled_property_is_reported_with_the_intended_one() {
        let err = report("services { mail { address { netrom \"HUB\" qualiti=200 } } }")
            .expect("bad property");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: unknown property \"qualiti\" on \"netrom\" in services > mail > address \
             (did you mean \"quality\"?)"
        );
        let err = report("identity { node_id \"A\" alias=\"x\" }").expect("bad property");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: \"node_id\" in identity takes no properties, got \"alias\""
        );
    }

    #[test]
    #[ignore]
    fn the_number_of_values_is_audited() {
        let err = report("identity { node_id \"A\" \"B\" }").expect("extra value");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: \"node_id\" in identity takes 1 value, got 2"
        );
        let err = report("services { telnet { tcp \"127.0.0.1\" } }").expect("short binding");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: \"tcp\" in services > telnet takes 2 values, got 1"
        );
        let err = report("mail { forward_remote { id \"A\"\n abtp \"x\" } }").expect("positional");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 2: \"abtp\" in mail > forward_remote takes no values, got 1"
        );
        let err = report("services { spawn { command \"/bin/a\" } }").expect("no name");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: \"spawn\" in services takes 1 value, got 0"
        );
        let err = report("services { spawn \"A\" { command } }").expect("no program");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: \"command\" in services > spawn takes at least 1 value, got 0"
        );
        let err = report("mail { sysop_calls { - \"A\" \"B\" } }").expect("two-value item");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: item in mail > sysop_calls takes 1 value, got 2"
        );
        let err = report("services { ftp { port 21\n passive_ports 50000 } }").expect("one port");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 2: \"passive_ports\" in services > ftp takes 2 values, got 1"
        );
    }

    #[test]
    #[ignore]
    fn the_forms_the_parser_reads_pass_the_argument_audit() {
        assert_eq!(
            report(
                r#"
identity { node_id "N7LEM" }
mail {
    maint_interval "1h"
    sysop_calls { - "N7LEM" }
    ltfrom { - { call "W1AW"; days 30 } }
    forward_remote {
        id "VK2DOT"
        ax25 port=1 via="A,B"
        abtp password="s3cret" call="VK2DOT-3"
    }
}
services {
    telnet { tcp "127.0.0.1" 8010 }
    http { tcp "*" 8443 { tls { cert "c.pem"; key "k.pem" } } }
    ftp { tcp "*" 21; passive_ports 50000 50100 }
    mail { address { ax25 "N7LEM-1"; netrom "LEMBBS" quality=200 } }
    spawn "WX" { command "/usr/local/bin/wx" "--raw"; timeout 30 }
}
embedded_configs { anything "goes" }
"#
            ),
            None
        );
        assert_eq!(report("mail { maint_interval { secs 3600 } }"), None);
    }

    #[test]
    fn distance_counts_a_transposition_as_one_slip() {
        assert_eq!(distance("tsl", "tls"), 1);
        assert_eq!(distance("node_idd", "node_id"), 1);
        assert_eq!(distance("", ""), 0);
        assert_eq!(distance("abc", ""), 3);
    }

    #[test]
    fn transposed_key_suggests_the_key_transposed() {
        let err = report("tsl { auto_cert #true }").expect("unknown key");
        assert!(err.contains(r#"did you mean "tls""#), "got: {err}");
    }

    #[test]
    fn truncated_section_suggests_its_completion() {
        let err = report("telem { log_filter \"debug\" }").expect("unknown key");
        assert!(err.contains(r#"did you mean "telemetry""#), "got: {err}");
    }

    #[test]
    fn report_names_the_line() {
        let err = report(
            r#"identity {
    node_id "N7LEM"
    node_idd "N7LEM"
}
"#,
        )
        .expect("unknown key");
        assert_eq!(
            err,
            "configuration does not match the schema:\n  line 3: unknown key \"node_idd\" \
             in identity (did you mean \"node_id\"?)"
        );
    }

    #[test]
    fn every_problem_is_reported_together() {
        let err = report(
            r#"identity {
    node_idd "N7LEM"
}
telemetryy {
    log_filter "debug"
}
"#,
        )
        .expect("unknown keys");
        assert_eq!(
            err,
            "configuration does not match the schema:\n  line 2: unknown key \"node_idd\" \
             in identity (did you mean \"node_id\"?)\n  line 4: unknown key \"telemetryy\" \
             at the top level (did you mean \"telemetry\"?)"
        );
    }

    #[test]
    fn a_misspelled_engine_key_is_reported_with_its_line() {
        assert_eq!(
            report("engine {\n    adress \"http://127.0.0.1:9100\"\n}\n").expect("unknown key"),
            "configuration does not match the schema:\n  line 2: unknown key \"adress\" \
             in engine (did you mean \"address\"?)"
        );
    }

    #[test]
    fn a_value_key_may_not_carry_a_block() {
        let err = report("identity { node_id \"N7LEM\" { surprise 1 } }").expect("block");
        assert!(err.contains(r#""node_id" in identity takes a value, not a block"#), "got: {err}");
    }

    #[test]
    fn a_block_key_must_carry_a_block() {
        let err = report("identity\n").expect("missing block");
        assert!(err.contains(r#""identity" at the top level takes a block"#), "got: {err}");
    }

    #[test]
    fn a_section_may_not_be_configured_twice() {
        let err = report(
            r#"identity {
    node_id "N7LEM"
}
identity {
    node_alias "LEMHUB"
}
"#,
        )
        .expect("duplicate");
        assert!(
            err.contains(r#"line 4: "identity" is already configured at the top level"#),
            "got: {err}"
        );
        assert!(!err.contains("node_alias"), "the inner key is not blamed: {err}");
    }

    #[test]
    fn an_empty_block_does_not_hide_the_next_one() {
        let err =
            report("embedded_configs { }\nembedded_configs { a \"1\" }\n").expect("duplicate");
        assert!(err.contains(r#""embedded_configs" is already configured"#), "got: {err}");
    }

    #[test]
    fn repeated_blocks_are_allowed_where_the_schema_says_so() {
        assert_eq!(
            report(
                r#"tnc_emu_port {
    pty_path "/dev/ptmx"
}
tnc_emu_port {
    pty_path "/dev/ptmx2"
}
"#
            ),
            None
        );
    }

    #[test]
    fn junk_in_a_losing_alternative_is_still_reported() {
        let err = report(
            r#"services {
    chat {
        welcome "in services"
    }
}
chat {
    wecome "legacy"
}
"#,
        )
        .expect("junk in the legacy block");
        assert!(err.contains(r#"unknown key "wecome" in chat"#), "got: {err}");
    }

    #[test]
    fn a_dash_list_says_what_it_takes() {
        let err = report("mail { sysop_calls { call \"N7LEM\" } }").expect("named key in a list");
        assert!(err.contains(r#"this list takes `- "value"` items"#), "got: {err}");
    }

    #[test]
    fn a_block_list_says_what_it_takes() {
        let err = report("mail { ltfrom { call \"N7LEM\" } }").expect("named key in a list");
        assert!(err.contains("this list takes `- { … }` items"), "got: {err}");
    }

    #[test]
    fn junk_inside_a_dash_item_is_reported() {
        let err = report("mail { ltfrom { - { cal \"N7LEM\" } } }").expect("junk in item");
        assert!(
            err.contains(r#"unknown key "cal" in mail > ltfrom (did you mean "call"?)"#),
            "got: {err}"
        );
    }

    #[test]
    fn a_misplaced_service_says_where_services_go() {
        let err = report("mail { telnet { port 8010 } }").expect("service inside mail");
        assert!(err.contains("services belong at the top level or under `services`"), "got: {err}");
    }

    #[test]
    fn embedded_configs_accepts_any_key() {
        assert_eq!(report("embedded_configs { anything \"goes\" }"), None);
    }

    #[test]
    fn tls_inside_a_binding_is_audited() {
        let err = report(
            r#"services {
    telnet {
        tcp "127.0.0.1" 9000 {
            tls {
                certt "/c"
            }
        }
    }
}
"#,
        )
        .expect("junk in tls");
        assert!(
            err.contains(r#"unknown key "certt" in services > telnet > tcp > tls"#),
            "got: {err}"
        );
    }

    #[test]
    fn a_quoted_key_reads_as_its_bare_spelling() {
        let err = report("\"identity\" { node_idd \"N7LEM\" }").expect("unknown inner key");
        assert!(err.contains(r#"unknown key "node_idd" in identity"#), "got: {err}");
        assert!(!err.contains(r#""\"identity\"""#), "no doubled quotes: {err}");
    }
}
