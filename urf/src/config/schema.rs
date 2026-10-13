// SPDX-License-Identifier: ISC

//! The configuration schema, and the audit that holds a file to it.
//!
//! Design: [config-schema](/docs/sessiond/design/config-schema.md)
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

/// Which binary reads a key: both, the sessiond daemon, or ubbnode.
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

pub(crate) const fn key(name: &'static str, ty: Type) -> Key {
    let positional = match ty {
        Type::Value | Type::Values | Type::ValueOrBlock(_) => Positional::Exactly(1),
        Type::Block(_) | Type::Blocks(_) | Type::ValueItems | Type::BlockItems(_) => {
            Positional::Exactly(0)
        }
        Type::Addresses(_) => Positional::AtLeast(1),
    };
    Key { name, ty, args: Args { positional, properties: &[] }, owner: Owner::Either }
}

pub(crate) const fn with(name: &'static str, ty: Type, args: Args) -> Key {
    Key { name, ty, args, owner: Owner::Either }
}

pub(crate) const fn owned(key: Key, owner: Owner) -> Key {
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
static DURATION: Section = Section { keys: &[key("secs", Type::Value), key("nanos", Type::Value)] };

/// A TLS certificate pair on a TCP binding.
static TLS_INLINE: Section = Section { keys: &[key("cert", Type::Value), key("key", Type::Value)] };

static MAIL_BEACON: Section = Section {
    keys: &[
        key("every", Type::ValueOrBlock(&DURATION)),
        with("port", Type::Values, some_values()),
        key("headers", Type::Value),
        key("mail_for", Type::Value),
    ],
};

static MAINT: Section = Section {
    keys: &[key("interval", Type::ValueOrBlock(&DURATION)), key("packet_log_days", Type::Value)],
};

static TCP_BLOCK: Section = Section { keys: &[key("tls", Type::Block(&TLS_INLINE))] };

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
static LISTENER: Section = Section { keys: &BINDING_KEYS };

static TELNET: Section = Section {
    keys: &[key("address", Type::Addresses(&LISTENER_ADDRESS)), key("transmit", Type::Value)],
};

static SSH: Section = Section {
    keys: &[
        key("address", Type::Addresses(&LISTENER_ADDRESS)),
        key("host_key", Type::Value),
        key("transmit", Type::Value),
    ],
};

static HTTP: Section = Section {
    keys: &[key("address", Type::Addresses(&LISTENER_ADDRESS)), key("rhp_enabled", Type::Value)],
};

static FTP: Section = Section {
    keys: &[
        key("address", Type::Addresses(&LISTENER_ADDRESS)),
        with("passive_ports", Type::Value, values(2)),
    ],
};

/// The station: its ID, texts, locator and storage.
static STATION_STANZA: Section = Section {
    keys: &[
        key("id", Type::Value),
        owned(key("ctext", Type::Value), Owner::Node),
        owned(key("info", Type::Value), Owner::Node),
        owned(key("locator", Type::Value), Owner::Node),
        with("position", Type::Value, values(2)),
        key("storage", Type::Value),
        owned(key("password_hash", Type::Block(&PASSWORD_HASH)), Owner::Node),
        owned(key("max_data_wait", Type::Value), Owner::Node),
    ],
};

static PASSWORD_HASH: Section = Section {
    keys: &[key("memory_kib", Type::Value), key("passes", Type::Value), key("lanes", Type::Value)],
};

static NETROM_STATION: Section = Section { keys: &[key("id", Type::Value)] };

static SESSIONS: Section = Section { keys: &[key("address", Type::Addresses(&SESSIONS_ADDRESS))] };

static DAEMON: Section = Section { keys: &[key("address", Type::Addresses(&TNC_ADDRESS))] };

static TNC: Section = Section { keys: &[key("address", Type::Addresses(&TNC_ADDRESS))] };

static OPERATOR_ADDRESS: [Kind; 1] = [kind("tcp", 2)];

static OPERATOR: Section = Section {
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
    keys: &[
        key("address", Type::Addresses(&TALK_ADDRESS)),
        key("operator", Type::Block(&OPERATOR)),
        key("at_once", Type::Value),
        key("busy", Type::Value),
        key("away", Type::Value),
        key("offer", Type::Value),
    ],
};

pub(crate) static TTYLINKD: Section =
    Section { keys: &[key("daemon", Type::Block(&DAEMON)), key("talk", Type::Block(&TALK))] };

static TELEMETRY: Section = Section {
    keys: &[
        key("otlp_endpoint", Type::Value),
        key("service_name", Type::Value),
        key("log_filter", Type::Value),
    ],
};

static TLS_FILES: Section = Section {
    keys: &[
        key("cert_path", Type::Value),
        key("key_path", Type::Value),
        key("auto_cert", Type::Value),
    ],
};

static ISP: Section = Section {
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
    keys: &[
        key("address", Type::Addresses(&LISTENER_ADDRESS)),
        key("fallback_to_relay", Type::Value),
        key("authenticate", Type::Value),
    ],
};

static UPNP: Section = Section { keys: &[] };

static APRS: Section = Section {
    keys: &[key("address", Type::Addresses(&TNC_ADDRESS)), key("icon_file", Type::Value)],
};

static LIFETIME: Section = Section { keys: &[key("call", Type::Value), key("days", Type::Value)] };

static FBB_FILTER: Section = Section {
    keys: &[
        key("action", Type::Value),
        key("msg_type", Type::Value),
        key("from", Type::Value),
        key("at", Type::Value),
        key("to", Type::Value),
        key("bid", Type::Value),
        key("min_len", Type::Value),
    ],
};

static MAIL_FILTERS: Section = Section {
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

static AUTOFWD: Section =
    Section { keys: &[key("enabled", Type::Value), key("reselect_interval", Type::Value)] };

static FORWARD_REMOTE: Section = Section {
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
static ABTP: Section = Section { keys: &[key("address", Type::Addresses(&RADIO_ADDRESS))] };

/// `services { bbs { … } }` — the BBS: its settings, its forwarding
/// partners, where it answers, and its listeners.
static SERVICES_MAIL: Section = Section {
    keys: &[
        key("data_dir", Type::Value),
        key("otp_keyphrase", Type::Value),
        key("operator", Type::Value),
        key("wp_enabled", Type::Value),
        key("wp_broadcast_to", Type::Values),
        key("srp", Type::Value),
        key("personal_lifetime_days", Type::Value),
        key("bulletin_lifetime_days", Type::Value),
        key("traffic_lifetime_days", Type::Value),
        key("bid_lifetime_days", Type::Value),
        key("max_age_days", Type::Value),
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
    Section { keys: &[key("remote", Type::Value), key("alias", Type::Value)] };

/// `services { node { … } }` — where the node's command interface answers.
static NODE: Section = Section { keys: &[key("address", Type::Addresses(&RADIO_ADDRESS))] };

static HEARD: Section = Section { keys: &[key("keep", Type::Value), key("every", Type::Value)] };

static BEACONS: Section = Section {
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
    keys: &[
        key("address", Type::Addresses(&RADIO_ADDRESS)),
        key("welcome", Type::Value),
        key("link", Type::Blocks(&CHAT_LINK)),
    ],
};

static CONVERS: Section = Section {
    keys: &[
        key("address", Type::Addresses(&RADIO_ADDRESS)),
        key("host", Type::Value),
        with("channel", Type::Values, values(2)),
        with("link", Type::Values, some_values()),
    ],
};

static GATEWAY: Section = Section {
    keys: &[
        key("call", Type::Addresses(&GATEWAY_CALL)),
        key("address", Type::Addresses(&RADIO_ADDRESS)),
    ],
};

static SPAWN: Section = Section {
    keys: &[
        with("command", Type::Value, Args { positional: Positional::AtLeast(1), properties: &[] }),
        key("address", Type::Addresses(&RADIO_ADDRESS)),
    ],
};

/// The services a station may offer, so that one written at the top
/// level can be reported as belonging under `services`.
const SERVICE_KEYS: [Key; 15] = [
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
    owned(key("bbs", Type::Block(&SERVICES_MAIL)), Owner::Node),
    owned(key("relay", Type::Block(&RELAY)), Owner::Node),
    owned(with("spawn", Type::Blocks(&SPAWN), values(1)), Owner::Node),
    owned(with("gateway", Type::Blocks(&GATEWAY), values(1)), Owner::Node),
];

static SERVICES: Section = Section { keys: &SERVICE_KEYS };

/// The whole configuration file.
pub(crate) static STATION: Section = Section {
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
    ],
};

fn block(ty: Type) -> Option<&'static Section> {
    match ty {
        Type::ValueOrBlock(s) | Type::Block(s) | Type::Blocks(s) | Type::BlockItems(s) => Some(s),
        Type::Addresses(kinds) => kinds.iter().find_map(|k| k.block),
        Type::Value | Type::Values | Type::ValueItems => None,
    }
}

/// The keys in `root` that the binary `here` does not read, each
/// with its line and the config it belongs in.
pub(crate) fn misplaced(source: &str, root: &KdlDocument, here: Owner) -> Vec<String> {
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
            let elsewhere = match (here, key.owner) {
                (Owner::Either, _) | (_, Owner::Either) => None,
                (Owner::Daemon, Owner::Daemon) | (Owner::Node, Owner::Node) => None,
                (_, Owner::Daemon) => Some("the sessiond daemon's config (sessiond.kdl)"),
                (_, Owner::Node) => Some("ubbnode's config (ubbnode.kdl)"),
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
#[cfg(test)]
pub(crate) fn inventory() -> Vec<String> {
    inventory_of(&STATION)
}

#[cfg(test)]
pub(crate) fn inventory_of(root: &'static Section) -> Vec<String> {
    fn walk(
        section: &'static Section,
        path: &str,
        seen: &mut Vec<&'static Section>,
        out: &mut Vec<String>,
    ) {
        for key in section.keys {
            let full =
                if path.is_empty() { key.name.to_string() } else { format!("{path}.{}", key.name) };
            out.push(full.clone());
            if let Some(inner) = block(key.ty)
                && !seen.iter().any(|known| std::ptr::eq(*known, inner))
            {
                seen.push(inner);
                walk(inner, &full, seen, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, "", &mut vec![root], &mut out);
    out
}

/// Whether `key` names a service, so one written at the top level
/// can be reported as misplaced rather than unknown.
pub(crate) fn is_service_key(key: &str) -> bool {
    SERVICE_KEYS.iter().any(|k| k.name == key)
}

// ── Audit ────────────────────────────────────────────────────────

/// Hold `root` to the schema, reporting everything that does not fit.
///
/// `source` is the file the document was parsed from, used to turn
/// node spans into line numbers.
pub(crate) fn validate(source: &str, root: &KdlDocument) -> Result<(), ConfigError> {
    validate_against(source, root, &STATION)
}

pub(crate) fn validate_against(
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

        let once = !matches!(ty, Type::Values | Type::Blocks(_) | Type::Addresses(_));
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
                audit_address(source, node, line, &place, path, kinds, errors);
            }
            Type::Value | Type::Values => {
                if node.children().is_some() {
                    errors.push(format!(
                        "line {line}: \"{name}\" {place} takes a value, not a block"
                    ));
                }
            }
            Type::ValueOrBlock(sub) => {
                if let Some(children) = node.children() {
                    descend(source, children, sub, declared, path, errors);
                }
            }
            Type::Block(sub) | Type::Blocks(sub) => match node.children() {
                Some(children) => descend(source, children, sub, declared, path, errors),
                None => errors.push(format!("line {line}: \"{name}\" {place} takes a block")),
            },
            Type::ValueItems => {
                if let Some(children) = node.children() {
                    value_items(source, children, &format!("{place} > {name}"), errors);
                }
            }
            Type::BlockItems(sub) => {
                if let Some(children) = node.children() {
                    path.push(declared);
                    block_items(source, children, sub, &format!("{place} > {name}"), path, errors);
                    path.pop();
                }
            }
        }
    }
}

fn value_items(source: &str, children: &KdlDocument, place: &str, errors: &mut Vec<String>) {
    for item in children.nodes() {
        let item_line = line_of(source, item);
        if item.name().value() != "-" {
            errors.push(format!(
                "line {item_line}: \"{}\" {place}: this list takes `- \"value\"` items",
                item.name().value()
            ));
        } else if item.children().is_some() {
            errors.push(format!("line {item_line}: item {place} takes a value, not a block"));
        } else {
            audit_entries(item_line, item, What::Item, place, &values(1), false, errors);
        }
    }
}

fn block_items(
    source: &str,
    children: &KdlDocument,
    sub: &'static Section,
    place: &str,
    path: &mut Vec<&'static str>,
    errors: &mut Vec<String>,
) {
    for item in children.nodes() {
        let item_line = line_of(source, item);
        if item.name().value() != "-" {
            errors.push(format!(
                "line {item_line}: \"{}\" {place}: this list takes `- {{ … }}` items",
                item.name().value()
            ));
        } else if let Some(item_children) = item.children() {
            audit_entries(item_line, item, What::Item, place, &values(0), false, errors);
            walk(source, item_children, sub, path, errors);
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
#[derive(Clone, Copy)]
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
    audit_properties(line, node, &what, place, args.properties, errors);
}

/// Refuse each named entry `properties` does not list, suggesting the
/// nearest one it does.
fn audit_properties(
    line: usize,
    node: &KdlNode,
    what: &dyn std::fmt::Display,
    place: &str,
    properties: &'static [&'static str],
    errors: &mut Vec<String>,
) {
    for entry in node.entries() {
        let Some(property) = entry.name() else { continue };
        let property = property.value();
        if properties.contains(&property) {
            continue;
        }
        if properties.is_empty() {
            errors.push(format!(
                "line {line}: {what} {place} takes no properties, got \"{property}\""
            ));
        } else {
            let hint = nearest(property, properties)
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
    audit_properties(line, node, &what, place, kind.properties, errors);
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
mod tests;
