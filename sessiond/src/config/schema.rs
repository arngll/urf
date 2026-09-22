// SPDX-License-Identifier: MIT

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
    /// present: the serde spelling of a setting — `interval "24h"`
    /// written as `interval { secs 86400 }`.
    ValueOrBlock(&'static Section),
    /// The same, repeating: `address tcp "127.0.0.1" 9000 { tls { … } }`
    /// `tcp "::1" 9000`.
    ValuesOrBlocks(&'static Section),
    /// A block, which may appear once: `station { … }`.
    Block(&'static Section),
    /// A block that may repeat: `spawn "A" { … }` `spawn "B" { … }`.
    Blocks(&'static Section),
    /// Dash items with values: `bad_words { - "drat" }`.
    ValueItems,
    /// Dash items with blocks: `lifetime_from { - { call "N7LEM"; days 30 } }`.
    BlockItems(&'static Section),
    Addresses(&'static [Kind]),
}

#[derive(Debug, Clone, Copy)]
pub struct Kind {
    pub name: &'static str,
    pub values: usize,
    pub properties: &'static [&'static str],
    pub block: Option<&'static Section>,
}

const fn kind(name: &'static str, values: usize) -> Kind {
    Kind { name, values, properties: &[], block: None }
}

#[derive(Debug, Clone, Copy)]
pub enum Positional {
    Exactly(usize),
    AtLeast(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct Args {
    pub positional: Positional,
    pub properties: &'static [&'static str],
}

/// Which binary reads a key: both, the usrv daemon, or noded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Either,
    Daemon,
    Node,
}

#[derive(Debug, Clone, Copy)]
pub struct Key {
    pub name: &'static str,
    pub ty: Type,
    pub args: Args,
    pub owner: Owner,
}

pub const fn key(name: &'static str, ty: Type) -> Key {
    let positional = match ty {
        Type::Value | Type::Values | Type::ValueOrBlock(_) | Type::ValuesOrBlocks(_) => {
            Positional::Exactly(1)
        }
        Type::Block(_) | Type::Blocks(_) | Type::ValueItems | Type::BlockItems(_) => {
            Positional::Exactly(0)
        }
        Type::Addresses(_) => Positional::AtLeast(1),
    };
    Key { name, ty, args: Args { positional, properties: &[] }, owner: Owner::Either }
}

pub const fn with(name: &'static str, ty: Type, args: Args) -> Key {
    Key { name, ty, args, owner: Owner::Either }
}

pub const fn owned(key: Key, owner: Owner) -> Key {
    Key { owner, ..key }
}

const fn values(n: usize) -> Args {
    Args { positional: Positional::Exactly(n), properties: &[] }
}

const fn some_values() -> Args {
    Args { positional: Positional::AtLeast(1), properties: &[] }
}

/// One section of the configuration file.
#[derive(Debug)]
pub struct Section {
    /// The section's name in diagnostics.
    pub name: &'static str,
    /// The keys it accepts.
    pub keys: &'static [Key],
}

impl Section {
    /// The declared key named `key`, if this section accepts it.
    /// The declaration is returned because it outlives the document
    /// being validated.
    fn key_named(&self, key: &str) -> Option<&'static Key> {
        self.keys.iter().find(|k| k.name == key)
    }
}

// ── Leaf sections ────────────────────────────────────────────────

/// The serde spelling of a duration.
static DURATION: Section =
    Section { name: "duration", keys: &[key("secs", Type::Value), key("nanos", Type::Value)] };

/// A TLS certificate pair on a TCP binding.
static TLS_INLINE: Section =
    Section { name: "tls", keys: &[key("cert", Type::Value), key("key", Type::Value)] };

static MAIL_BEACON: Section = Section {
    name: "beacon",
    keys: &[
        key("every", Type::ValueOrBlock(&DURATION)),
        with("port", Type::Values, some_values()),
        key("headers", Type::Value),
        key("mail_for", Type::Value),
    ],
};

static MAINT: Section = Section {
    name: "maint",
    keys: &[key("interval", Type::ValueOrBlock(&DURATION)), key("packet_log_days", Type::Value)],
};

static TCP_BLOCK: Section =
    Section { name: "address", keys: &[key("tls", Type::Block(&TLS_INLINE))] };

static LISTENER_ADDRESS: [Kind; 1] =
    [Kind { name: "tcp", values: 2, properties: &[], block: Some(&TCP_BLOCK) }];

static GATEWAY_CALL: [Kind; 2] = [
    Kind { name: "ax25", values: 1, properties: &["port", "via"], block: None },
    kind("netrom", 1),
];

static RADIO_ADDRESS: [Kind; 3] = [
    Kind { name: "ax25", values: 1, properties: &["ports"], block: None },
    Kind { name: "netrom", values: 1, properties: &["quality"], block: None },
    Kind { name: "tcp", values: 2, properties: &[], block: Some(&TCP_BLOCK) },
];

static TNC_ADDRESS: [Kind; 2] = [kind("url", 1), kind("unix", 1)];

static SESSIONS_ADDRESS: [Kind; 2] = [kind("tcp", 2), kind("unix", 1)];

/// The keys every listening service accepts.
const BINDING_KEYS: [Key; 1] = [key("address", Type::Addresses(&LISTENER_ADDRESS))];

/// A service that only listens (SMTP, POP3, NNTP, IMAP, finger, telnet).
static LISTENER: Section = Section { name: "service", keys: &BINDING_KEYS };

static TELNET: Section = Section {
    name: "telnet",
    keys: &[key("address", Type::Addresses(&LISTENER_ADDRESS)), key("transmit", Type::Value)],
};

static SSH: Section = Section {
    name: "ssh",
    keys: &[
        key("address", Type::Addresses(&LISTENER_ADDRESS)),
        key("host_key", Type::Value),
        key("transmit", Type::Value),
    ],
};

static HTTP: Section = Section {
    name: "http",
    keys: &[key("address", Type::Addresses(&LISTENER_ADDRESS)), key("rhp_enabled", Type::Value)],
};

static FTP: Section = Section {
    name: "ftp",
    keys: &[
        key("address", Type::Addresses(&LISTENER_ADDRESS)),
        with("passive_ports", Type::Value, values(2)),
    ],
};

/// The station: its ID, texts, locator and storage.
static STATION_STANZA: Section = Section {
    name: "station",
    keys: &[
        key("id", Type::Value),
        owned(key("ctext", Type::Value), Owner::Node),
        owned(key("info", Type::Value), Owner::Node),
        owned(key("locator", Type::Value), Owner::Node),
        with("position", Type::Value, values(2)),
        key("storage", Type::Value),
    ],
};

static NETROM_STATION: Section = Section { name: "netrom", keys: &[key("id", Type::Value)] };

static SESSIONS: Section =
    Section { name: "sessions", keys: &[key("address", Type::Addresses(&SESSIONS_ADDRESS))] };

static DAEMON: Section =
    Section { name: "daemon", keys: &[key("address", Type::Addresses(&TNC_ADDRESS))] };

static TNC: Section =
    Section { name: "tnc", keys: &[key("address", Type::Addresses(&TNC_ADDRESS))] };

static OPERATOR_ADDRESS: [Kind; 1] = [kind("tcp", 2)];

static OPERATOR: Section = Section {
    name: "operator",
    keys: &[
        key("address", Type::Addresses(&OPERATOR_ADDRESS)),
        key("callsign", Type::Values),
        key("identity", Type::Value),
    ],
};

static TALK_ADDRESS: [Kind; 2] = [
    Kind { name: "ax25", values: 1, properties: &["ports"], block: None },
    Kind { name: "netrom", values: 1, properties: &["quality"], block: None },
];

static TALK: Section = Section {
    name: "talk",
    keys: &[
        key("address", Type::Addresses(&TALK_ADDRESS)),
        key("operator", Type::Block(&OPERATOR)),
        key("at_once", Type::Value),
        key("busy", Type::Value),
        key("away", Type::Value),
        key("offer", Type::Value),
    ],
};

pub static TTYLINKD: Section = Section {
    name: "the top level",
    keys: &[key("daemon", Type::Block(&DAEMON)), key("talk", Type::Block(&TALK))],
};

static TELEMETRY: Section = Section {
    name: "telemetry",
    keys: &[
        key("otlp_endpoint", Type::Value),
        key("service_name", Type::Value),
        key("log_filter", Type::Value),
    ],
};

static TLS_FILES: Section = Section {
    name: "tls",
    keys: &[
        key("cert_path", Type::Value),
        key("key_path", Type::Value),
        key("auto_cert", Type::Value),
    ],
};

static MQTT: Section = Section {
    name: "mqtt",
    keys: &[
        key("address", Type::Addresses(&PEER_ADDRESS)),
        key("user", Type::Value),
        key("password", Type::Value),
    ],
};

static ISP: Section = Section {
    name: "isp",
    keys: &[
        key("smtp_host", Type::Value),
        key("smtp_port", Type::Value),
        key("smtp_tls", Type::Value),
        key("pop3_host", Type::Value),
        key("pop3_port", Type::Value),
        key("pop3_tls", Type::Value),
        key("account_name", Type::Value),
        key("account_pass", Type::Value),
        key("auth_needed", Type::Value),
        key("gmail_mode", Type::Value),
        key("ehlo_name", Type::Value),
        key("my_domain", Type::Value),
        key("poll_interval", Type::Value),
        key("remote_email", Type::Value),
    ],
};

static RELAY: Section = Section {
    name: "relay",
    keys: &[
        key("address", Type::Addresses(&LISTENER_ADDRESS)),
        key("fallback_to_relay", Type::Value),
        key("authenticate", Type::Value),
    ],
};

static TNC_EMU: Section = Section {
    name: "tnc_emu_port",
    keys: &[
        key("enabled", Type::Value),
        key("pty_path", Type::Value),
        key("streams", Type::Value),
        key("id", Type::Value),
    ],
};

static UPNP: Section = Section { name: "upnp", keys: &[] };

static PEER_ADDRESS: [Kind; 1] = [kind("tcp", 2)];

static APRS_BEACON: Section = Section {
    name: "beacon",
    keys: &[
        key("interval", Type::Value),
        with("path", Type::Values, some_values()),
        with("symbol", Type::Value, values(2)),
        key("phg", Type::Value),
        key("status", Type::Value),
    ],
};

static APRS_IGATE: Section = Section {
    name: "igate",
    keys: &[
        key("address", Type::Addresses(&PEER_ADDRESS)),
        key("passcode", Type::Value),
        key("filter", Type::Value),
        with("path", Type::Values, some_values()),
    ],
};

static APRS_DIGIPEAT: Section = Section {
    name: "digipeat",
    keys: &[
        with(
            "trace",
            Type::Values,
            Args { positional: Positional::Exactly(1), properties: &["hops"] },
        ),
        with(
            "flood",
            Type::Values,
            Args { positional: Positional::Exactly(1), properties: &["hops"] },
        ),
    ],
};

static APRS: Section = Section {
    name: "aprs",
    keys: &[
        key("id", Type::Value),
        key("dest", Type::Value),
        with("ports", Type::Values, some_values()),
        key("rx_only", Type::Value),
        key("max_stations", Type::Value),
        key("icon_file", Type::Value),
        key("beacon", Type::Block(&APRS_BEACON)),
        key("igate", Type::Block(&APRS_IGATE)),
        key("digipeat", Type::Block(&APRS_DIGIPEAT)),
    ],
};

static LIFETIME: Section = Section {
    name: "lifetime override",
    keys: &[key("call", Type::Value), key("days", Type::Value)],
};

static FBB_FILTER: Section = Section {
    name: "fbb_filter",
    keys: &[
        key("action", Type::Value),
        key("msg_type", Type::Value),
        key("from", Type::Value),
        key("at", Type::Value),
        key("to", Type::Value),
        key("bid", Type::Value),
        key("max_len", Type::Value),
    ],
};

static MAIL_FILTERS: Section = Section {
    name: "filters",
    keys: &[
        key("rej_from", Type::ValueItems),
        key("rej_to", Type::ValueItems),
        key("rej_at", Type::ValueItems),
        key("rej_bid", Type::ValueItems),
        key("hold_from", Type::ValueItems),
        key("hold_to", Type::ValueItems),
        key("hold_at", Type::ValueItems),
        key("hold_bid", Type::ValueItems),
        key("bad_words", Type::ValueItems),
        key("filter_wp_bulls", Type::Value),
        key("dont_check_from_call", Type::Value),
        key("refuse_bulls", Type::Value),
        key("fbb_filter", Type::Blocks(&FBB_FILTER)),
    ],
};

static AUTOFWD: Section = Section {
    name: "autofwd",
    keys: &[key("enabled", Type::Value), key("reselect_interval", Type::Value)],
};

static FORWARD_REMOTE: Section = Section {
    name: "forward_remote",
    keys: &[
        key("id", Type::Value),
        key("enabled", Type::Value),
        key("to_calls", Type::ValueItems),
        key("at_calls", Type::ValueItems),
        key("ha_patterns", Type::ValueItems),
        key("ha_patterns_personal", Type::ValueItems),
        key("fwd_interval", Type::Value),
        key("rev_fwd_interval", Type::Value),
        key("reverse_flag", Type::Value),
        key("max_fbb_block_size", Type::Value),
        with(
            "mbl",
            Type::Value,
            Args { positional: Positional::Exactly(0), properties: &["ctrl_z"] },
        ),
        key("allow_b1", Type::Value),
        key("allow_b2", Type::Value),
        key("personal_only", Type::Value),
        key("send_new", Type::Value),
        key("con_timeout", Type::Value),
        key("hierarchical_address", Type::Value),
        key("fwd_times", Type::ValueItems),
        key("connect_script", Type::ValueItems),
        with(
            "ax25",
            Type::Value,
            Args { positional: Positional::Exactly(0), properties: &["port", "via"] },
        ),
        with(
            "abtp",
            Type::Value,
            Args { positional: Positional::Exactly(0), properties: &["password", "id"] },
        ),
    ],
};

/// `services { bbs { … } }` — where the BBS answers, and its
/// protocol services.
static ABTP: Section =
    Section { name: "abtp", keys: &[key("address", Type::Addresses(&RADIO_ADDRESS))] };

/// `services { bbs { … } }` — the BBS: its settings, its forwarding
/// partners, where it answers, and its listeners.
static SERVICES_MAIL: Section = Section {
    name: "bbs",
    keys: &[
        key("data_dir", Type::Value),
        key("otp_keyphrase", Type::Value),
        key("operator", Type::Value),
        key("wp_enabled", Type::Value),
        key("srp", Type::Value),
        key("personal_lifetime_days", Type::Value),
        key("bulletin_lifetime_days", Type::Value),
        key("traffic_lifetime_days", Type::Value),
        key("bid_lifetime_days", Type::Value),
        key("maint", Type::Block(&MAINT)),
        key("beacon", Type::Block(&MAIL_BEACON)),
        key("lifetime_from", Type::BlockItems(&LIFETIME)),
        key("lifetime_to", Type::BlockItems(&LIFETIME)),
        key("lifetime_at", Type::BlockItems(&LIFETIME)),
        key("hierarchical_address", Type::Value),
        key("four_char_continents", Type::Value),
        key("forward_personal_to_many", Type::Value),
        key("sys_messages_to_sysop", Type::Value),
        key("forward_remote", Type::Blocks(&FORWARD_REMOTE)),
        key("filters", Type::Block(&MAIL_FILTERS)),
        key("autofwd", Type::Block(&AUTOFWD)),
        key("address", Type::Addresses(&RADIO_ADDRESS)),
        key("smtp", Type::Block(&LISTENER)),
        key("pop3", Type::Block(&LISTENER)),
        key("nntp", Type::Block(&LISTENER)),
        key("imap", Type::Block(&LISTENER)),
        key("ftp", Type::Block(&FTP)),
        key("abtp", Type::Block(&ABTP)),
    ],
};

static CHAT_LINK: Section =
    Section { name: "link", keys: &[key("remote", Type::Value), key("alias", Type::Value)] };

/// `services { node { … } }` — where the node's command interface answers.
static NODE: Section =
    Section { name: "node", keys: &[key("address", Type::Addresses(&RADIO_ADDRESS))] };

static HEARD: Section =
    Section { name: "heard", keys: &[key("keep", Type::Value), key("every", Type::Value)] };

static BEACONS: Section = Section {
    name: "beacons",
    keys: &[with(
        "beacon",
        Type::Values,
        Args {
            positional: Positional::Exactly(1),
            properties: &["name", "from", "to", "via", "port", "every"],
        },
    )],
};

static CHAT: Section = Section {
    name: "chat",
    keys: &[
        key("address", Type::Addresses(&RADIO_ADDRESS)),
        key("welcome", Type::Value),
        key("link", Type::Blocks(&CHAT_LINK)),
    ],
};

static CONVERS: Section = Section {
    name: "convers",
    keys: &[
        key("address", Type::Addresses(&RADIO_ADDRESS)),
        key("host", Type::Value),
        with("channel", Type::Values, values(2)),
        with("link", Type::Values, some_values()),
    ],
};

static GATEWAY: Section = Section {
    name: "gateway",
    keys: &[
        key("call", Type::Addresses(&GATEWAY_CALL)),
        key("address", Type::Addresses(&RADIO_ADDRESS)),
    ],
};

static SPAWN: Section = Section {
    name: "spawn",
    keys: &[
        with("command", Type::Value, Args { positional: Positional::AtLeast(1), properties: &[] }),
        key("address", Type::Addresses(&RADIO_ADDRESS)),
    ],
};

/// The services a station may offer, so that one written at the top
/// level can be reported as belonging under `services`.
const SERVICE_KEYS: [Key; 16] = [
    owned(key("telnet", Type::Block(&TELNET)), Owner::Node),
    owned(key("ssh", Type::Block(&SSH)), Owner::Node),
    owned(key("http", Type::Block(&HTTP)), Owner::Node),
    owned(key("finger", Type::Block(&LISTENER)), Owner::Node),
    owned(key("node", Type::Block(&NODE)), Owner::Node),
    owned(key("beacons", Type::Block(&BEACONS)), Owner::Node),
    owned(key("heard", Type::Block(&HEARD)), Owner::Node),
    owned(key("chat", Type::Block(&CHAT)), Owner::Node),
    owned(key("convers", Type::Block(&CONVERS)), Owner::Node),
    owned(key("aprs", Type::Block(&APRS)), Owner::Node),
    owned(key("upnp", Type::Block(&UPNP)), Owner::Node),
    owned(key("mqtt", Type::Block(&MQTT)), Owner::Node),
    owned(key("bbs", Type::Block(&SERVICES_MAIL)), Owner::Node),
    owned(key("relay", Type::Block(&RELAY)), Owner::Node),
    owned(with("spawn", Type::Blocks(&SPAWN), values(1)), Owner::Node),
    owned(with("gateway", Type::Blocks(&GATEWAY), values(1)), Owner::Node),
];

static SERVICES: Section = Section { name: "services", keys: &SERVICE_KEYS };

/// The whole configuration file.
pub static STATION: Section = Section {
    name: "the top level",
    keys: &[
        key("station", Type::Block(&STATION_STANZA)),
        key("tnc", Type::Block(&TNC)),
        owned(key("sessions", Type::Block(&SESSIONS)), Owner::Daemon),
        owned(key("daemon", Type::Block(&DAEMON)), Owner::Node),
        key("services", Type::Block(&SERVICES)),
        key("netrom", Type::Block(&NETROM_STATION)),
        owned(key("tls", Type::Block(&TLS_FILES)), Owner::Node),
        key("telemetry", Type::Block(&TELEMETRY)),
        owned(key("isp", Type::Block(&ISP)), Owner::Node),
        owned(key("tnc_emu_port", Type::Blocks(&TNC_EMU)), Owner::Daemon),
    ],
};

fn block(ty: Type) -> Option<&'static Section> {
    match ty {
        Type::ValueOrBlock(s)
        | Type::ValuesOrBlocks(s)
        | Type::Block(s)
        | Type::Blocks(s)
        | Type::BlockItems(s) => Some(s),
        Type::Addresses(kinds) => kinds.iter().find_map(|k| k.block),
        Type::Value | Type::Values | Type::ValueItems => None,
    }
}

/// The keys in `root` that the binary `here` does not read, each
/// with its line and the config it belongs in.
pub fn misplaced(source: &str, root: &KdlDocument, here: Owner) -> Vec<String> {
    fn place(
        source: &str,
        doc: &KdlDocument,
        section: &'static Section,
        path: &mut Vec<&'static str>,
        here: Owner,
        found: &mut Vec<String>,
    ) {
        for node in doc.nodes() {
            let name = node.name().value();
            let Some(key) = section.key_named(name) else { continue };
            let elsewhere = match key.owner {
                owner if here == Owner::Either || owner == here || owner == Owner::Either => None,
                Owner::Daemon => Some("the usrv daemon's config (usrv.kdl)"),
                Owner::Node | Owner::Either => Some("noded's config (noded.kdl)"),
            };
            if let Some(elsewhere) = elsewhere {
                let place = if path.is_empty() {
                    "at the top level".to_string()
                } else {
                    format!("in {}", path.join(" > "))
                };
                found.push(format!(
                    "line {}: {name} {place} belongs in {elsewhere}",
                    line_of(source, node)
                ));
                continue;
            }
            if let (Some(inner), Some(children)) = (block(key.ty), node.children()) {
                path.push(key.name);
                place(source, children, inner, path, here, found);
                path.pop();
            }
        }
    }
    let mut found = Vec::new();
    place(source, root, &STATION, &mut Vec::new(), here, &mut found);
    found
}

/// Every key the schema accepts, as `section.path.key`, each section
/// named by the path it is first reached on.
pub fn inventory() -> Vec<String> {
    inventory_of(&STATION)
}

pub fn inventory_of(root: &'static Section) -> Vec<String> {
    fn walk(
        section: &'static Section,
        path: &str,
        seen: &mut Vec<*const Section>,
        out: &mut Vec<String>,
    ) {
        for key in section.keys {
            let full =
                if path.is_empty() { key.name.to_string() } else { format!("{path}.{}", key.name) };
            out.push(full.clone());
            if let Some(inner) = block(key.ty)
                && !seen.contains(&std::ptr::from_ref(inner))
            {
                seen.push(std::ptr::from_ref(inner));
                walk(inner, &full, seen, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, "", &mut vec![std::ptr::from_ref(root)], &mut out);
    out
}

/// Whether `key` names a service, so one written at the top level
/// can be reported as misplaced rather than unknown.
pub fn is_service_key(key: &str) -> bool {
    SERVICE_KEYS.iter().any(|k| k.name == key)
}

// ── Audit ────────────────────────────────────────────────────────

/// Hold `root` to the schema, reporting everything that does not fit.
///
/// `source` is the file the document was parsed from, used to turn
/// node spans into line numbers.
pub fn validate(source: &str, root: &KdlDocument) -> Result<(), ConfigError> {
    validate_against(source, root, &STATION)
}

pub fn validate_against(
    source: &str,
    root: &KdlDocument,
    schema: &'static Section,
) -> Result<(), ConfigError> {
    let mut errors = Vec::new();
    walk(source, root, schema, &mut Vec::new(), &mut errors);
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

        let Some(key) = section.key_named(name) else {
            errors.push(unknown_key(line, name, &place, section));
            continue;
        };
        let (declared, ty) = (key.name, key.ty);
        let block_instead = matches!(ty, Type::ValueOrBlock(_)) && node.children().is_some();
        if !matches!(ty, Type::Addresses(_)) {
            audit_entries(line, node, What::Key(name), &place, &key.args, block_instead, errors);
        }

        let once = !matches!(
            ty,
            Type::Values | Type::ValuesOrBlocks(_) | Type::Blocks(_) | Type::Addresses(_)
        );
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
            Type::Addresses(kinds) => {
                audit_address(source, node, line, &place, path, kinds, errors)
            }
            Type::Value | Type::Values => {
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
            Type::Block(sub) | Type::Blocks(sub) => match node.children() {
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
                    } else {
                        audit_entries(
                            item_line,
                            item,
                            What::Item,
                            &format!("{place} > {name}"),
                            &values(1),
                            false,
                            errors,
                        );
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
                        audit_entries(
                            item_line,
                            item,
                            What::Item,
                            &format!("{place} > {name}"),
                            &values(0),
                            false,
                            errors,
                        );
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

/// What an audit names: a key by its name, or a dash item.
enum What<'a> {
    Key(&'a str),
    Item,
}

impl std::fmt::Display for What<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            What::Key(name) => write!(f, "\"{name}\""),
            What::Item => f.write_str("item"),
        }
    }
}

fn audit_entries(
    line: usize,
    node: &KdlNode,
    what: What<'_>,
    place: &str,
    args: &Args,
    block_instead: bool,
    errors: &mut Vec<String>,
) {
    let positional = node.entries().iter().filter(|e| e.name().is_none()).count();
    let block_instead = block_instead && positional == 0;
    let fits = match args.positional {
        Positional::Exactly(n) => positional == n || block_instead,
        Positional::AtLeast(n) => positional >= n,
    };
    if !fits {
        let takes = match args.positional {
            Positional::Exactly(0) => "no values".to_string(),
            Positional::Exactly(1) => "1 value".to_string(),
            Positional::Exactly(n) => format!("{n} values"),
            Positional::AtLeast(1) => "at least 1 value".to_string(),
            Positional::AtLeast(n) => format!("at least {n} values"),
        };
        errors.push(format!("line {line}: {what} {place} takes {takes}, got {positional}"));
    }
    for entry in node.entries() {
        let Some(property) = entry.name() else { continue };
        let property = property.value();
        if args.properties.contains(&property) {
            continue;
        }
        if args.properties.is_empty() {
            errors.push(format!(
                "line {line}: {what} {place} takes no properties, got \"{property}\""
            ));
        } else {
            let hint = nearest(property, args.properties)
                .map(|near| format!(" (did you mean \"{near}\"?)"))
                .unwrap_or_default();
            errors.push(format!(
                "line {line}: unknown property \"{property}\" on {what} {place}{hint}"
            ));
        }
    }
}

fn audit_address(
    source: &str,
    node: &KdlNode,
    line: usize,
    place: &str,
    path: &mut Vec<&'static str>,
    kinds: &'static [Kind],
    errors: &mut Vec<String>,
) {
    let names: Vec<&str> = kinds.iter().map(|k| k.name).collect();
    let listed = match names.as_slice() {
        [one] => one.to_string(),
        [head @ .., last] => format!("{} or {last}", head.join(", ")),
        [] => String::new(),
    };
    let Some(first) = node.entries().iter().find(|e| e.name().is_none()) else {
        errors.push(format!("line {line}: \"address\" {place} takes a kind: {listed}"));
        return;
    };
    let Some(kind_name) = first.value().as_string() else {
        errors.push(format!("line {line}: \"address\" {place} takes a kind: {listed}"));
        return;
    };
    let Some(kind) = kinds.iter().find(|k| k.name == kind_name) else {
        let whose = path.last().copied().unwrap_or("the");
        let hint = match nearest(kind_name, &names) {
            Some(near) => format!(" (did you mean \"{near}\"?)"),
            None => format!("; a {whose} address is {listed}"),
        };
        errors.push(format!("line {line}: unknown address kind \"{kind_name}\" {place}{hint}"));
        return;
    };
    let what = format!("\"address {}\"", kind.name);
    let positional = node.entries().iter().filter(|e| e.name().is_none()).count() - 1;
    if positional != kind.values {
        let takes = match kind.values {
            1 => "1 value".to_string(),
            n => format!("{n} values"),
        };
        errors.push(format!("line {line}: {what} {place} takes {takes}, got {positional}"));
    }
    for entry in node.entries() {
        let Some(property) = entry.name() else { continue };
        let property = property.value();
        if kind.properties.contains(&property) {
            continue;
        }
        if kind.properties.is_empty() {
            errors.push(format!(
                "line {line}: {what} {place} takes no properties, got \"{property}\""
            ));
        } else {
            let hint = nearest(property, kind.properties)
                .map(|near| format!(" (did you mean \"{near}\"?)"))
                .unwrap_or_default();
            errors.push(format!(
                "line {line}: unknown property \"{property}\" on {what} {place}{hint}"
            ));
        }
    }
    match (node.children(), kind.block) {
        (Some(children), Some(block)) => descend(source, children, block, "address", path, errors),
        (Some(_), None) => {
            errors.push(format!("line {line}: {what} {place} takes a value, not a block"));
        }
        (None, _) => {}
    }
}

/// The message for a key no section accepts.
fn unknown_key(line: usize, name: &str, place: &str, section: &'static Section) -> String {
    // A service written where services are not read is misplaced
    // rather than misspelled.
    if is_service_key(name) {
        return format!(
            "line {line}: unknown key \"{name}\" {place} (services belong under `services`)"
        );
    }
    let hint = match nearest_key(name, section) {
        Some(near) => format!(" (did you mean \"{near}\"?)"),
        None => String::new(),
    };
    format!("line {line}: unknown key \"{name}\" {place}{hint}")
}

/// The key most plausibly intended: a completion of what was typed,
/// else the nearest spelling.
fn nearest_key(name: &str, section: &'static Section) -> Option<&'static str> {
    let candidates: Vec<&'static str> = section.keys.iter().map(|k| k.name).collect();
    nearest(name, &candidates)
}

fn nearest(name: &str, candidates: &[&'static str]) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    // A truncation or an extension of a real key: `telem` for
    // `telemetry`, `sqlite_data_dirs` for `sqlite_data_dir`.
    let completion = candidates
        .iter()
        .filter(|key| {
            let key = key.to_ascii_lowercase();
            !lower.is_empty()
                && lower.len() >= 3
                && (key.starts_with(&lower) || lower.starts_with(&key))
        })
        .min_by_key(|key| key.len().abs_diff(name.len()));
    if let Some(key) = completion {
        return Some(key);
    }
    candidates
        .iter()
        .map(|key| (strsim::osa_distance(&lower, &key.to_ascii_lowercase()), *key))
        .filter(|(d, _)| *d <= 2 && *d < name.len())
        .min()
        .map(|(_, key)| key)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_inventory_names_each_section_by_the_path_it_is_first_reached_on() {
        let inventory = super::inventory();
        let listener = |name: &str| {
            inventory
                .iter()
                .filter(|p| p.starts_with(&format!("{name}.")))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            listener("services.telnet"),
            [
                "services.telnet.address",
                "services.telnet.address.tls",
                "services.telnet.address.tls.cert",
                "services.telnet.address.tls.key",
                "services.telnet.transmit",
            ]
        );
        assert_eq!(listener("services.finger"), ["services.finger.address"]);
        assert_eq!(listener("telnet"), Vec::<String>::new());
        assert!(!inventory.iter().any(|p| p.as_str() == "telnet"), "no service at the top level");
    }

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
    fn each_binary_refuses_the_keys_the_other_reads_and_says_where_they_go() {
        let kdl = "station {\n    id \"N7LEM\"\n    ctext \"hi\"\n}\nsessions {\n    address unix \"/run/s\"\n}\ntnc_emu_port {\n    id \"N7LEM-7\"\n    pty_path \"/dev/tnc0\"\n}\nisp {\n    pop3_host \"p\"\n}\nservices {\n    telnet {\n        address tcp \"*\" 8010\n    }\n    spawn \"WX\" {\n        command \"/bin/wx\"\n    }\n}\n";
        let doc: KdlDocument = kdl.parse().unwrap();
        assert_eq!(
            misplaced(kdl, &doc, Owner::Daemon),
            [
                "line 3: ctext in station belongs in noded's config (noded.kdl)",
                "line 12: isp at the top level belongs in noded's config (noded.kdl)",
                "line 16: telnet in services belongs in noded's config (noded.kdl)",
                "line 19: spawn in services belongs in noded's config (noded.kdl)",
            ]
        );
        assert_eq!(
            misplaced(kdl, &doc, Owner::Node),
            [
                "line 5: sessions at the top level belongs in the usrv daemon's config (usrv.kdl)",
                "line 8: tnc_emu_port at the top level belongs in the usrv daemon's config (usrv.kdl)",
            ]
        );
        assert_eq!(misplaced(kdl, &doc, Owner::Either), Vec::<String>::new());
    }

    #[test]
    fn a_key_set_twice_in_a_section_is_reported() {
        let err = report("station { id \"A\"\n id \"B\" }").expect("duplicate");
        assert_eq!(err.lines().last().unwrap().trim(), "line 2: \"id\" is already set in station");
        let err = report("services { bbs { maint { interval \"1h\"\n interval { secs 10 } } } }")
            .expect("duplicate");
        assert!(
            err.contains("\"interval\" is already set in services > bbs > maint"),
            "got: {err}"
        );
        let err = report(
            "services { bbs { filters { bad_words { - \"A\" }\n bad_words { - \"B\" } } } }",
        )
        .expect("duplicate");
        assert!(
            err.contains("\"bad_words\" is already set in services > bbs > filters"),
            "got: {err}"
        );
    }

    #[test]
    fn keys_that_repeat_by_design_are_not_duplicates() {
        assert_eq!(
            report(
                r#"
services {
    telnet {
        address tcp "127.0.0.1" 8010
        address tcp "::1" 8010
    }
    bbs {
        address ax25 "N7LEM-1"
        address ax25 "N7LEM-2"
        address netrom "LEMBBS" quality=200
        address netrom "LEMBB2" quality=100
        forward_remote { id "A" }
        forward_remote { id "B" }
    }
    spawn "A" { command "/bin/a" }
    spawn "B" { command "/bin/b" }
}
"#
            ),
            None
        );
    }

    #[test]
    fn a_misspelled_property_is_reported_with_the_intended_one() {
        let err = report("services { bbs { address netrom \"HUB\" qualiti=200 } }")
            .expect("bad property");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: unknown property \"qualiti\" on \"address netrom\" in services > bbs \
             (did you mean \"quality\"?)"
        );
        let err = report("station { id \"A\" alias=\"x\" }").expect("bad property");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: \"id\" in station takes no properties, got \"alias\""
        );
    }

    #[test]
    fn the_number_of_values_is_audited() {
        let err = report("station { id \"A\" \"B\" }").expect("extra value");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: \"id\" in station takes 1 value, got 2"
        );
        let err =
            report("services { telnet { address tcp \"127.0.0.1\" } }").expect("short binding");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: \"address tcp\" in services > telnet takes 2 values, got 1"
        );
        let err = report("services { bbs { forward_remote { id \"A\"\n abtp \"x\" } } }")
            .expect("positional");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 2: \"abtp\" in services > bbs > forward_remote takes no values, got 1"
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
        let err = report("services { bbs { filters { bad_words { - \"A\" \"B\" } } } }")
            .expect("two-value item");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: item in services > bbs > filters > bad_words takes 1 value, got 2"
        );
        let err = report("services { bbs { ftp { address tcp \"*\" 21\n passive_ports 50000 } } }")
            .expect("one port");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 2: \"passive_ports\" in services > bbs > ftp takes 2 values, got 1"
        );
    }

    #[test]
    fn the_forms_the_parser_reads_pass_the_argument_audit() {
        assert_eq!(
            report(
                r#"
station { id "N7LEM" }
services {
    bbs {
        maint { interval "1h" }
        lifetime_from { - { call "W1AW"; days 30 } }
        forward_remote {
            id "VK2DOT"
            ax25 port=1 via="A,B"
            abtp password="s3cret" id="VK2DOT-3"
        }
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
        ftp { address tcp "*" 21; passive_ports 50000 50100 }
    }
    telnet { address tcp "127.0.0.1" 8010 }
    http { address tcp "*" 8443 { tls { cert "c.pem"; key "k.pem" } } }
    spawn "WX" { command "/usr/local/bin/wx" "--raw" }
}
"#
            ),
            None
        );
        assert_eq!(report("services { bbs { maint { interval { secs 3600 } } } }"), None);
    }

    #[test]
    fn config_nothing_reads_is_not_accepted() {
        for (kdl, key) in [
            ("wl2k { enabled #true }", "wl2k"),
            ("logging { save_mh #true }", "logging"),
            ("node_enabled #true", "node_enabled"),
            ("host_cmd_enabled #true", "host_cmd_enabled"),
            ("autosave #true", "autosave"),
            ("simple #true", "simple"),
            ("buffers 500", "buffers"),
            ("embedded_configs { a \"1\" }", "embedded_configs"),
            ("services { upnp { upnp_mapping { protocol \"TCP\" } } }", "upnp_mapping"),
            ("tnc_emu_port { appl_mask 1 }", "appl_mask"),
            ("station { srp_enable_internode #true }", "srp_enable_internode"),
            (
                "services { aprs { id \"N7LEM-9\"; gps_source { Gpsd { host \"h\" } } } }",
                "gps_source",
            ),
            ("services { aprs { id \"N7LEM-9\"; save_msgs #true } }", "save_msgs"),
        ] {
            let err = report(kdl).unwrap_or_else(|| panic!("{key} is still accepted"));
            assert!(err.contains(&format!("unknown key \"{key}\"")), "{key}: {err}");
        }
        assert_eq!(
            report(
                "netrom { id \"N7LEM-2\" }\nservices { aprs { id \"N7LEM-9\"; icon_file \"x\" } }"
            ),
            None
        );
        assert_eq!(report("services { upnp {} }"), None);
    }

    #[test]
    fn the_sections_the_station_stanza_replaced_are_not_accepted() {
        for (kdl, key) in [
            ("identity { node_id \"N7LEM\" }", "identity"),
            ("beacons { ctext \"hi\" }", "beacons"),
            ("location { locator \"FN20xx\" }", "location"),
            ("storage { sqlite_data_dir \"/x\" }", "storage"),
        ] {
            let err = report(kdl).unwrap_or_else(|| panic!("{key} is still accepted"));
            assert!(err.contains(&format!("unknown key \"{key}\"")), "{key}: {err}");
        }
        assert_eq!(
            report(
                "station { id \"N7LEM\"; ctext \"hi\"; info \"x\"; locator \"FN20xx\"; storage \"/x\" }"
            ),
            None
        );
    }

    #[test]
    fn the_bbs_is_one_service_under_services() {
        let err = report("bbs { personal_lifetime_days 60 }").expect("the bbs is a service");
        assert!(
            err.contains("unknown key \"bbs\" at the top level (services belong under `services`)"),
            "{err}"
        );
        let err =
            report("services { smtp { address tcp \"*\" 25 } }").expect("a protocol is the BBS's");
        assert!(err.contains("unknown key \"smtp\" in services"), "{err}");
        assert_eq!(
            report(
                "services { bbs { personal_lifetime_days 60; address ax25 \"N7LEM-1\"; smtp { address tcp \"*\" 25 } } }"
            ),
            None
        );
    }

    #[test]
    fn an_address_names_its_kind() {
        assert_eq!(
            report(
                r#"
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
tnc {
    address unix "/run/ukza/sessions.sock"
}
"#
            ),
            None
        );
        assert_eq!(report("tnc { address url \"http://127.0.0.1:50052\" }"), None);
        let err = report("services { telnet { tcp \"127.0.0.1\" 8010 } }").expect("bare tcp");
        assert!(err.contains("unknown key \"tcp\" in services > telnet"), "{err}");
        let err = report("services { telnet { port 8010 } }").expect("legacy port");
        assert!(err.contains("unknown key \"port\" in services > telnet"), "{err}");
        let err = report("services { node { address { ax25 \"N7LEM-2\" } } }").expect("block");
        assert!(
            err.contains(
                "line 1: \"address\" in services > node takes a kind: ax25, netrom or tcp"
            ),
            "{err}"
        );
        let err = report("services { telnet { address tpc \"127.0.0.1\" 8010 } }").expect("kind");
        assert!(
            err.contains(
                "line 1: unknown address kind \"tpc\" in services > telnet (did you mean \"tcp\"?)"
            ),
            "{err}"
        );
        let err = report("services { telnet { address ax25 \"N7LEM\" } }").expect("wrong kind");
        assert!(
            err.contains("line 1: unknown address kind \"ax25\" in services > telnet; a telnet address is tcp"),
            "{err}"
        );
        let err = report("services { telnet { address tcp \"127.0.0.1\" } }").expect("short");
        assert!(
            err.contains("line 1: \"address tcp\" in services > telnet takes 2 values, got 1"),
            "{err}"
        );
        let err =
            report("services { bbs { address netrom \"HUB\" qualiti=200 } }").expect("property");
        assert!(
            err.contains("line 1: unknown property \"qualiti\" on \"address netrom\" in services > bbs (did you mean \"quality\"?)"),
            "{err}"
        );
        let err =
            report("services { node { address ax25 \"N7LEM-2\" { junk 1 } } }").expect("block");
        assert!(
            err.contains("line 1: \"address ax25\" in services > node takes a value, not a block"),
            "{err}"
        );
        let err = report("services { telnet { address tcp \"*\" 1 { tls { certt \"c\" } } } }")
            .expect("tls");
        assert!(
            err.contains("unknown key \"certt\" in services > telnet > address > tls"),
            "{err}"
        );
        let err = report("tnc { address tcp \"127.0.0.1\" 50052 }").expect("tnc kind");
        assert!(
            err.contains("unknown address kind \"tcp\" in tnc; a tnc address is url or unix"),
            "{err}"
        );
    }

    #[test]
    fn mqtt_is_a_service() {
        let err = report("mqtt { address tcp \"x\" 1883 }").expect("mqtt is a service");
        assert!(err.contains("unknown key \"mqtt\" at the top level"), "{err}");
        assert_eq!(report("services { mqtt { address tcp \"x\" 1883 } }"), None);
    }

    #[test]
    fn upnp_is_a_service() {
        let err = report("upnp { enabled #true }").expect("upnp is a service");
        assert!(err.contains("unknown key \"upnp\""), "{err}");
        assert_eq!(report("services { upnp {} }"), None);
        let err = report("services { upnp { enabled #true } }").expect("presence is enough");
        assert!(err.contains("unknown key \"enabled\" in services > upnp"), "{err}");
    }

    #[test]
    fn tls_is_at_the_top_level() {
        let err = report("station { id \"N7LEM\"; tls { auto_cert #true } }")
            .expect("tls left the station stanza");
        assert!(err.contains("unknown key \"tls\" in station"), "{err}");
        assert_eq!(report("tls { auto_cert #true }"), None);
    }

    #[test]
    fn srp_is_the_bbs_s_own() {
        let err = report("station { id \"N7LEM\"; srp_enable_bbs #true }")
            .expect("srp_enable_bbs left the station stanza");
        assert!(err.contains("unknown key \"srp_enable_bbs\" in station"), "{err}");
        assert_eq!(report("services { bbs { srp #true } }"), None);
    }

    #[test]
    fn config_the_binary_sets_itself_is_not_accepted() {
        for (kdl, key) in [
            ("services { spawn \"X\" { command \"/bin/x\"; timeout 5 } }", "timeout"),
            ("station { config_file_path \"/etc/noded.kdl\" }", "config_file_path"),
            ("station { data_dir \"/var/lib/noded\" }", "data_dir"),
        ] {
            let err = report(kdl).unwrap_or_else(|| panic!("{key} is still accepted"));
            assert!(err.contains(&format!("unknown key \"{key}\"")), "{key}: {err}");
        }
        assert_eq!(report("station { storage \"/var/lib/noded/db\" }"), None);
    }

    #[test]
    fn distance_counts_a_transposition_as_one_slip() {
        assert_eq!(strsim::osa_distance("tsl", "tls"), 1);
        assert_eq!(strsim::osa_distance("node_idd", "node_id"), 1);
        assert_eq!(strsim::osa_distance("", ""), 0);
        assert_eq!(strsim::osa_distance("abc", ""), 3);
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
            r#"station {
    id "N7LEM"
    locater "FN20xx"
}
"#,
        )
        .expect("unknown key");
        assert_eq!(
            err,
            "configuration does not match the schema:\n  line 3: unknown key \"locater\" \
             in station (did you mean \"locator\"?)"
        );
    }

    #[test]
    fn every_problem_is_reported_together() {
        let err = report(
            r#"station {
    locater "FN20xx"
}
telemetryy {
    log_filter "debug"
}
"#,
        )
        .expect("unknown keys");
        assert_eq!(
            err,
            "configuration does not match the schema:\n  line 2: unknown key \"locater\" \
             in station (did you mean \"locator\"?)\n  line 4: unknown key \"telemetryy\" \
             at the top level (did you mean \"telemetry\"?)"
        );
    }

    #[test]
    fn the_protocol_engine_is_configured_as_the_tnc() {
        let err =
            report("engine { address \"http://127.0.0.1:9100\" }").expect("engine is not a key");
        assert!(err.contains("unknown key \"engine\""), "{err}");
        assert_eq!(report("tnc { address url \"http://127.0.0.1:9100\" }"), None);
    }

    #[test]
    fn a_misspelled_tnc_key_is_reported_with_its_line() {
        assert_eq!(
            report("tnc {\n    adress \"http://127.0.0.1:9100\"\n}\n").expect("unknown key"),
            "configuration does not match the schema:\n  line 2: unknown key \"adress\" \
             in tnc (did you mean \"address\"?)"
        );
    }

    #[test]
    fn a_value_key_may_not_have_a_block() {
        let err = report("station { id \"N7LEM\" { surprise 1 } }").expect("block");
        assert!(err.contains(r#""id" in station takes a value, not a block"#), "got: {err}");
    }

    #[test]
    fn a_block_key_must_have_a_block() {
        let err = report("station\n").expect("missing block");
        assert!(err.contains(r#""station" at the top level takes a block"#), "got: {err}");
    }

    #[test]
    fn a_section_may_not_be_configured_twice() {
        let err = report(
            r#"station {
    id "N7LEM"
}
station {
    netrom { id "N7LEM-2" }
}
"#,
        )
        .expect("duplicate");
        assert!(
            err.contains(r#"line 4: "station" is already configured at the top level"#),
            "got: {err}"
        );
        assert!(!err.contains("netrom_id"), "the inner key is not blamed: {err}");
    }

    #[test]
    fn an_empty_block_does_not_hide_the_next_one() {
        let err = report("isp { }\nisp { enabled #true }\n").expect("duplicate");
        assert!(err.contains(r#""isp" is already configured"#), "got: {err}");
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
    welcome "at the top level"
}
"#,
        )
        .expect("a service at the top level");
        assert!(
            err.contains(
                r#"unknown key "chat" at the top level (services belong under `services`)"#
            ),
            "got: {err}"
        );
    }

    #[test]
    fn a_dash_list_says_what_it_takes() {
        let err = report("services { bbs { filters { bad_words { call \"N7LEM\" } } } }")
            .expect("named key in a list");
        assert!(err.contains(r#"this list takes `- "value"` items"#), "got: {err}");
    }

    #[test]
    fn a_block_list_says_what_it_takes() {
        let err = report("services { bbs { lifetime_from { call \"N7LEM\" } } }")
            .expect("named key in a list");
        assert!(err.contains("this list takes `- { … }` items"), "got: {err}");
    }

    #[test]
    fn junk_inside_a_dash_item_is_reported() {
        let err = report("services { bbs { lifetime_from { - { cal \"N7LEM\" } } } }")
            .expect("junk in item");
        assert!(
            err.contains(
                r#"unknown key "cal" in services > bbs > lifetime_from (did you mean "call"?)"#
            ),
            "got: {err}"
        );
    }

    #[test]
    fn the_aprs_service_is_a_beacon_an_igate_and_a_digipeater() {
        assert_eq!(
            report(
                r#"
station {
    id "N7LEM"
    position 47.6 -122.3
}
services {
    aprs {
        id "N7LEM-9"
        dest "APBPQR"
        ports "vhf0" "vhf1"
        rx_only #false
        max_stations 5000
        icon_file "/srv/aprs/symbols.png"
        beacon {
            interval 600
            path "WIDE1-1" "WIDE2-1"
            symbol "/" "-"
            phg "5130"
            status "N7LEM packet node"
        }
        igate {
            address tcp "noam.aprs2.net" 14580
            passcode 12345
            filter "m/50"
            path "WIDE2-1"
        }
        digipeat {
            trace "WIDE" hops=7
            flood "TEMP" hops=2
        }
    }
}
"#
            ),
            None
        );
        for (kdl, key) in [
            ("services { aprs { id \"N7LEM-9\"; is_host \"h\" } }", "is_host"),
            ("services { aprs { id \"N7LEM-9\"; is_passcode 1 } }", "is_passcode"),
            ("services { aprs { id \"N7LEM-9\"; beacon_interval 600 } }", "beacon_interval"),
            ("services { aprs { id \"N7LEM-9\"; gated_path { - \"WIDE2-1\" } } }", "gated_path"),
            ("services { aprs { id \"N7LEM-9\"; symbol_table 47 } }", "symbol_table"),
            ("services { aprs { id \"N7LEM-9\"; lat 47.6 } }", "lat"),
            ("services { aprs { id \"N7LEM-9\"; status_msg \"x\" } }", "status_msg"),
            ("services { aprs { id \"N7LEM-9\"; port_mask 2 } }", "port_mask"),
            ("services { aprs { id \"N7LEM-9\"; trace_call { call \"WIDE\" } } }", "trace_call"),
            (
                "services { aprs { id \"N7LEM-9\"; flood_calls { - { call \"X\" } } } }",
                "flood_calls",
            ),
        ] {
            let err = report(kdl).unwrap_or_else(|| panic!("{key} is still accepted"));
            assert!(err.contains(&format!("unknown key \"{key}\"")), "{key}: {err}");
        }
        let err = report("services { aprs { id \"N7LEM-9\"; digipeat { trace \"WIDE\" hop=7 } } }")
            .expect("bad property");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: unknown property \"hop\" on \"trace\" in services > aprs > digipeat \
             (did you mean \"hops\"?)"
        );
        let err = report("station { position 47.6 }").expect("half a position");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: \"position\" in station takes 2 values, got 1"
        );
        let err = report("services { aprs { id \"N7LEM-9\"; igate { address unix \"/x\" } } }")
            .expect("not a peer");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: unknown address kind \"unix\" in services > aprs > igate; a igate address is tcp"
        );
    }

    #[test]
    fn the_mqtt_broker_is_an_address_tcp() {
        assert_eq!(
            report("services { mqtt { address tcp \"mqtt.example.net\" 1883; user \"u\" } }"),
            None
        );
        let err = report("services { mqtt { host \"x\"; port 1883 } }").expect("host and port");
        assert!(err.contains("unknown key \"host\" in services > mqtt"), "{err}");
        let err = report("services { mqtt { address unix \"/x\" } }").expect("not a peer");
        assert_eq!(
            err.lines().last().unwrap().trim(),
            "line 1: unknown address kind \"unix\" in services > mqtt; a mqtt address is tcp"
        );
    }

    #[test]
    fn a_misplaced_service_says_where_services_go() {
        let err = report("bbs { telnet { port 8010 } }").expect("service inside the bbs");
        assert!(err.contains("services belong under `services`"), "got: {err}");
    }

    #[test]
    fn tls_inside_a_binding_is_audited() {
        let err = report(
            r#"services {
    telnet {
        address tcp "127.0.0.1" 9000 {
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
            err.contains(r#"unknown key "certt" in services > telnet > address > tls"#),
            "got: {err}"
        );
    }

    #[test]
    fn a_quoted_key_reads_as_its_bare_spelling() {
        let err = report("\"station\" { callsig \"N7LEM\" }").expect("unknown inner key");
        assert!(err.contains(r#"unknown key "callsig" in station"#), "got: {err}");
        assert!(!err.contains(r#""\"station\"""#), "no doubled quotes: {err}");
    }
}
