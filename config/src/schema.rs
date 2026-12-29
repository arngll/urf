// SPDX-License-Identifier: ISC

//! The configuration schema, and the audit that checks a file against it.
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
//! The schema is data and is separate from the parser, so what a file may
//! contain does not depend on which branches the parser takes while
//! reading it.
//!
//! A key the parser reads must also appear here, or the audit rejects it.
//! The parser's own tests, which set real keys and assert the values that
//! come back, catch an omission.

use kdl::KdlDocument;

use crate::ConfigError;
use urf::kdl::schema::{
    Args, Elsewhere, Key, Kind, Positional, SERVICE_ADDRESS, SOCKET_ADDRESS, Section, Type,
    audit_noting, key, kind, some_values, values, with,
};
use urf::packet::identity::parse as identity;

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

static MAINT: Section = Section { keys: &[key("interval", Type::ValueOrBlock(&DURATION))] };

static TCP_BLOCK: Section = Section { keys: &[key("tls", Type::Block(&TLS_INLINE))] };

const TCP: Kind = Kind { block: Some(&TCP_BLOCK), ..kind("tcp", 2) };

const AX25: Kind = Kind { properties: &["ports"], ..kind("ax25", 1) };

static LISTENER_ADDRESS: [Kind; 1] = [TCP];

static GATEWAY_CALL: [Kind; 2] =
    [Kind { properties: &["port", "via"], ..kind("ax25", 1) }, kind("netrom", 1)];

const NETROM: Kind = Kind { properties: &["quality"], ..kind("netrom", 1) };

const HIERARCHICAL: Kind = kind("hierarchical", 1);

static RADIO_ADDRESS: [Kind; 3] = [AX25, NETROM, TCP];

static BBS_ADDRESS: [Kind; 4] = [AX25, NETROM, TCP, HIERARCHICAL];

static PARTNER_ADDRESS: [Kind; 1] = [HIERARCHICAL];

static ABTP_ADDRESS: [Kind; 2] = [AX25, NETROM];

/// The keys every listening service accepts.
const BINDING_KEYS: [Key; 1] = [key("address", Type::Addresses(&LISTENER_ADDRESS))];

/// A service that only listens (SMTP, POP3, NNTP, IMAP, finger, telnet, relay).
static LISTENER: Section = Section { keys: &BINDING_KEYS };

static TELNET: Section = Section {
    keys: &[key("address", Type::Addresses(&LISTENER_ADDRESS)), key("transmit", Type::Value)],
};

static SSH: Section = Section {
    keys: &[key("address", Type::Addresses(&LISTENER_ADDRESS)), key("host_key", Type::Value)],
};

static HTTP: Section = Section { keys: &BINDING_KEYS };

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
        key("ctext", Type::Value),
        key("info", Type::Value),
        key("locator", Type::Value),
        with("position", Type::Value, values(2)),
        key("storage", Type::Value),
        key("sockets", Type::Value),
        key("libexec", Type::Value),
        key("password_hash", Type::Block(&PASSWORD_HASH)),
        key("max_data_wait", Type::Value),
        key("shutdown_grace", Type::Value),
        key("idle_limit", Type::Value),
    ],
};

static PASSWORD_HASH: Section = Section {
    keys: &[key("memory_kib", Type::Value), key("passes", Type::Value), key("lanes", Type::Value)],
};

static TNC: Section = Section {
    keys: &[
        key("control", Type::Addresses(&SOCKET_ADDRESS)),
        key("address", Type::Addresses(&SERVICE_ADDRESS)),
        key("descriptors", Type::Addresses(&SOCKET_ADDRESS)),
    ],
};

static USERD: Section = Section { keys: &[key("storage", Type::Value)] };

static MESSAGESD: Section = Section { keys: &[key("storage", Type::Value)] };

static PROGRAMS: Section = Section {
    keys: &[
        with("modem", Type::Values, some_values()),
        with("ipmodemd", Type::Values, some_values()),
        with("packetd", Type::Value, some_values()),
        with("aprsd", Type::Value, some_values()),
        with("ipgated", Type::Value, some_values()),
        with("kissemud", Type::Value, some_values()),
    ],
};

static OPERATOR_ADDRESS: [Kind; 1] = [kind("tcp", 2)];

static OPERATOR: Section = Section {
    keys: &[
        key("address", Type::Addresses(&OPERATOR_ADDRESS)),
        key("callsign", Type::Value),
        key("slots", Type::Value),
        key("busy", Type::Value),
        key("away", Type::Value),
    ],
};

static TTYLINK: Section = Section {
    keys: &[
        key("address", Type::Addresses(&RADIO_ADDRESS)),
        key("operator", Type::Block(&OPERATOR)),
    ],
};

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

static APRS: Section = Section {
    keys: &[key("address", Type::Addresses(&SERVICE_ADDRESS)), key("icon_file", Type::Value)],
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
        key("allow_didadit", Type::Value),
        key("personal_only", Type::Value),
        key("send_new", Type::Value),
        key("con_timeout", Type::Value),
        key("address", Type::Addresses(&PARTNER_ADDRESS)),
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

static WHITEPAGES: Section = Section { keys: &[key("broadcast_to", Type::Values)] };

static ABTP: Section = Section { keys: &[key("address", Type::Addresses(&ABTP_ADDRESS))] };

/// `services { bbs { … } }` — the BBS: its settings, its forwarding
/// partners, where it answers, and its listeners.
static SERVICES_MAIL: Section = Section {
    keys: &[
        key("operator", Type::Value),
        key("whitepages", Type::Block(&WHITEPAGES)),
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
        key("four_char_continents", Type::Value),
        key("forward_personal_to_many", Type::Value),
        key("sys_messages_to_sysop", Type::Value),
        key("forward_remote", Type::Blocks(&FORWARD_REMOTE)),
        key("filters", Type::Block(&MAIL_FILTERS)),
        key("autofwd", Type::Block(&AUTOFWD)),
        key("address", Type::Addresses(&BBS_ADDRESS)),
        key("smtp", Type::Block(&LISTENER)),
        key("pop3", Type::Block(&LISTENER)),
        key("nntp", Type::Block(&LISTENER)),
        key("imap", Type::Block(&LISTENER)),
        key("ftp", Type::Block(&FTP)),
        key("charset", Type::Value),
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
const SERVICE_KEYS: [Key; 14] = [
    key("telnet", Type::Block(&TELNET)),
    key("ssh", Type::Block(&SSH)),
    key("http", Type::Block(&HTTP)),
    key("finger", Type::Block(&LISTENER)),
    key("node", Type::Block(&NODE)),
    key("beacons", Type::Block(&BEACONS)),
    key("heard", Type::Block(&HEARD)),
    key("chat", Type::Block(&CHAT)),
    key("convers", Type::Block(&CONVERS)),
    key("aprs", Type::Block(&APRS)),
    key("bbs", Type::Block(&SERVICES_MAIL)),
    key("relay", Type::Block(&LISTENER)),
    with("spawn", Type::Blocks(&SPAWN), values(1)),
    with("gateway", Type::Blocks(&GATEWAY), values(1)),
];

static SERVICES: Section = Section { keys: &SERVICE_KEYS };

static LSOCKEMUD_AX25: Section =
    Section { keys: &[key("port", Type::Value), key("id", Type::Value)] };

static LSOCKEMUD_NETROM: Section =
    Section { keys: &[key("id", Type::Value), key("alias", Type::Value)] };

static LSOCKEMUD_ROSE: Section = Section { keys: &[key("address", Type::Value)] };

static LSOCKEMUD_INTERFACE: Section = Section {
    keys: &[
        key("ax25", Type::Block(&LSOCKEMUD_AX25)),
        key("netrom", Type::Block(&LSOCKEMUD_NETROM)),
        key("rose", Type::Block(&LSOCKEMUD_ROSE)),
    ],
};

static LSOCKEMUD_NEIGHBOR: Section = Section { keys: &[key("options", Type::Table(values(0)))] };

pub(crate) static LSOCKEMUD: Section = Section {
    keys: &[
        key("socket", Type::Value),
        key("allow_routing_updates", Type::Value),
        with("interface", Type::Blocks(&LSOCKEMUD_INTERFACE), values(1)),
        with("user", Type::Values, values(2)),
        with("neighbor", Type::Entries(&LSOCKEMUD_NEIGHBOR), values(1)),
    ],
};

/// The whole configuration file.
pub(crate) static STATION: Section = Section {
    keys: &[
        key("station", Type::Block(&STATION_STANZA)),
        key("tnc", Type::Block(&TNC)),
        key("services", Type::Block(&SERVICES)),
        key("netrom", Type::Block(&identity::NETROM)),
        key("rose", Type::Block(&identity::ROSE)),
        key("flexnet", Type::Block(&identity::FLEXNET)),
        key("arngll", Type::Block(&identity::ARNGLL)),
        key("reserve", Type::Block(&identity::RESERVE)),
        key("lsockemud", Type::Block(&LSOCKEMUD)),
        with("port", Type::Blocks(&identity::PORT), values(1)),
        key("tls", Type::Block(&TLS_FILES)),
        key("telemetry", Type::Block(&TELEMETRY)),
        key("isp", Type::Block(&ISP)),
        key("ttylink", Type::Block(&TTYLINK)),
        key("userd", Type::Block(&USERD)),
        key("messagesd", Type::Block(&MESSAGESD)),
        key("programs", Type::Block(&PROGRAMS)),
    ],
};

/// Every key the schema accepts, as `section.path.key`.  Each section is
/// named by the first path it is reached on.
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

#[cfg(test)]
fn block(ty: Type) -> Option<&'static Section> {
    match ty {
        Type::ValueOrBlock(s)
        | Type::Block(s)
        | Type::Blocks(s)
        | Type::Entries(s)
        | Type::BlockItems(s) => Some(s),
        Type::Addresses(kinds) => kinds.iter().find_map(|k| k.block),
        Type::Value | Type::Values | Type::ValueItems | Type::Table(_) => None,
    }
}

/// Whether `key` names a service, so one written at the top level
/// can be reported as misplaced rather than unknown.
pub(crate) fn is_service_key(key: &str) -> bool {
    SERVICE_KEYS.iter().any(|k| k.name == key)
}

// ── Audit ────────────────────────────────────────────────────────

const ELSEWHERE: [Elsewhere; 2] = [
    Elsewhere { is: is_service_key, note: "services belong under `services`" },
    Elsewhere {
        is: |key| key == "alias",
        note: "the node's alias is written in the node's block: \
               services { node { address netrom \"ALIAS\" } }",
    },
];

/// Check `root` against the schema and report everything that does not fit.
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
    Ok(audit_noting(source, root, schema, &ELSEWHERE)?)
}

#[cfg(test)]
mod tests;
