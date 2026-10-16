// SPDX-License-Identifier: ISC

//! The configuration schema, and the audit that holds a file to it.
//!
//! Design: [config-schema](/docs/stationd/design/config-schema.md)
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

use kdl::KdlDocument;

use crate::config::ConfigError;
pub use crate::kdl::schema::Owner;
use crate::kdl::schema::{
    Args, Elsewhere, Key, Kind, Positional, Section, Type, audit_noting, block, key, kind, line_of,
    owned, some_values, values, with,
};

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

static NETROM_STATION: Section = Section {
    keys: &[
        key("id", Type::Value),
        with(
            "route",
            Type::Values,
            Args { positional: Positional::Exactly(1), properties: &["port", "quality", "inp3"] },
        ),
    ],
};

static ROSE_STATION: Section = Section {
    keys: &[
        key("callsign", Type::Value),
        key("address", Type::Values),
        with(
            "route",
            Type::Values,
            Args { positional: Positional::Exactly(1), properties: &["via", "port", "mask"] },
        ),
    ],
};

static ARNGLL_STATION: Section = Section { keys: &[key("address", Type::Value)] };

static PORT_IDENTITY: Section =
    Section { keys: &[key("callsign", Type::Value), with("digipeat", Type::Value, some_values())] };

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
        with(
            "attach",
            Type::Value,
            Args { positional: Positional::Exactly(1), properties: &["signals"] },
        ),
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
        key("rose", Type::Block(&ROSE_STATION)),
        key("arngll", Type::Block(&ARNGLL_STATION)),
        with("port", Type::Blocks(&PORT_IDENTITY), values(1)),
        owned(key("tls", Type::Block(&TLS_FILES)), Owner::Node),
        key("telemetry", Type::Block(&TELEMETRY)),
        owned(key("isp", Type::Block(&ISP)), Owner::Node),
    ],
};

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
                (_, Owner::Daemon) => Some("the stationd daemon's config (stationd.kdl)"),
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
    let elsewhere = Elsewhere { is: is_service_key, note: "services belong under `services`" };
    Ok(audit_noting(source, root, schema, elsewhere)?)
}

#[cfg(test)]
mod tests;
