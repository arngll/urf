// SPDX-License-Identifier: ISC

use std::time::Duration;

use kdl::{KdlDocument, KdlNode, KdlValue};

pub mod schema;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    pub key: String,
    pub value: String,
    pub reason: String,
}

pub fn duration_text(text: &str) -> Option<Duration> {
    let span = text.parse::<jiff::Span>().ok()?;
    span.to_duration(jiff::SpanRelativeTo::days_are_24_hours()).ok()?.try_into().ok()
}

pub fn invalid(key: &str, value: impl std::fmt::Display, reason: impl Into<String>) -> Invalid {
    Invalid { key: key.to_string(), value: value.to_string(), reason: reason.into() }
}

pub fn shown(value: &KdlValue) -> String {
    match value {
        KdlValue::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Find a node by name in a KDL document.
pub fn kdl_node<'a>(doc: &'a KdlDocument, key: &str) -> Option<&'a KdlNode> {
    nodes_named(doc, key).next()
}

pub fn nodes_named<'a, 'b>(
    doc: &'a KdlDocument,
    name: &'b str,
) -> impl Iterator<Item = &'a KdlNode> + use<'a, 'b> {
    doc.nodes().iter().filter(move |n| n.name().value() == name)
}

pub fn kdl_value<'a>(doc: &'a KdlDocument, key: &str) -> Result<Option<&'a KdlValue>, Invalid> {
    let Some(node) = kdl_node(doc, key) else { return Ok(None) };
    node.get(0).map(Some).ok_or_else(|| invalid(key, "", "expected a value"))
}

pub fn string_of(key: &str, value: &KdlValue) -> Result<String, Invalid> {
    match value {
        KdlValue::String(s) => Ok(s.clone()),
        other => Err(invalid(key, shown(other), "expected a string")),
    }
}

/// Extract the first positional argument from a named node as a string.
pub fn kdl_str(doc: &KdlDocument, key: &str) -> Result<Option<String>, Invalid> {
    kdl_value(doc, key)?.map(|v| string_of(key, v)).transpose()
}

/// Extract a boolean value from a named node.
pub fn kdl_bool(doc: &KdlDocument, key: &str) -> Result<Option<bool>, Invalid> {
    match kdl_value(doc, key)? {
        None => Ok(None),
        Some(KdlValue::Bool(b)) => Ok(Some(*b)),
        Some(other) => Err(invalid(key, shown(other), "expected #true or #false")),
    }
}

pub fn integer_of(key: &str, value: &KdlValue) -> Result<i128, Invalid> {
    match value {
        KdlValue::Integer(n) => Ok(*n),
        other => Err(invalid(key, shown(other), "expected an integer")),
    }
}

/// Extract the first positional argument as an i128 integer.
pub fn kdl_integer(doc: &KdlDocument, key: &str) -> Result<Option<i128>, Invalid> {
    kdl_value(doc, key)?.map(|v| integer_of(key, v)).transpose()
}

pub fn ranged<T: TryFrom<i128>>(key: &str, n: i128, lo: i128, hi: i128) -> Result<T, Invalid> {
    T::try_from(n)
        .ok()
        .filter(|_| (lo..=hi).contains(&n))
        .ok_or_else(|| invalid(key, n, format!("expected an integer from {lo} to {hi}")))
}

pub fn kdl_u16(doc: &KdlDocument, key: &str) -> Result<Option<u16>, Invalid> {
    kdl_integer(doc, key)?.map(|n| ranged(key, n, 0, u16::MAX.into())).transpose()
}

pub fn kdl_u32(doc: &KdlDocument, key: &str) -> Result<Option<u32>, Invalid> {
    kdl_integer(doc, key)?.map(|n| ranged(key, n, 0, u32::MAX.into())).transpose()
}

pub fn kdl_u64(doc: &KdlDocument, key: &str) -> Result<Option<u64>, Invalid> {
    kdl_integer(doc, key)?.map(|n| ranged(key, n, 0, u64::MAX.into())).transpose()
}

pub fn kdl_usize(doc: &KdlDocument, key: &str) -> Result<Option<usize>, Invalid> {
    kdl_integer(doc, key)?.map(|n| ranged(key, n, 0, usize::MAX as i128)).transpose()
}

/// Extract a `char` from a named node.
pub fn kdl_char(doc: &KdlDocument, key: &str) -> Result<Option<char>, Invalid> {
    let Some(s) = kdl_str(doc, key)? else { return Ok(None) };
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok(Some(c)),
        _ => Err(invalid(key, s, "expected a single character")),
    }
}

/// Get the children document of a named node.
pub fn kdl_children<'a>(doc: &'a KdlDocument, key: &str) -> Option<&'a KdlDocument> {
    kdl_node(doc, key)?.children()
}

/// Parse a `Duration` from a KDL node.
///
/// Accepts three formats:
/// - Human-readable string: `field "2h30m"` → `Duration::from_secs(9000)`
///   Supports days (`d`), hours (`h`), minutes (`m`), seconds (`s`), and ISO 8601 (`PT...`).
/// - Integer seconds: `field 10` → `Duration::from_secs(10)`
/// - Block: `field { secs 10 nanos 0 }` → `Duration::new(10, 0)`
pub fn kdl_duration(doc: &KdlDocument, key: &str) -> Result<Option<Duration>, Invalid> {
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

pub fn duration_of(key: &str, s: &str) -> Result<Duration, Invalid> {
    duration_text(s).ok_or_else(|| invalid(key, s, "not a duration such as \"24h\" or \"90m\""))
}

#[cfg(feature = "dial")]
pub fn service_address_in(
    doc: &KdlDocument,
    key: &str,
) -> Result<Option<crate::dial::Address>, Invalid> {
    kdl_node(doc, "address").map(|node| service_address(node, key)).transpose()
}

#[cfg(feature = "dial")]
pub fn service_address(node: &KdlNode, key: &str) -> Result<crate::dial::Address, Invalid> {
    let kind = node.get(0).and_then(KdlValue::as_string).unwrap_or_default();
    let value = node.get(1).and_then(KdlValue::as_string).unwrap_or_default();
    match kind {
        "unix" if !value.is_empty() => Ok(crate::dial::Address::Unix(value.into())),
        "url" if !value.is_empty() => {
            value.parse().map_err(|e: crate::dial::Malformed| invalid(key, value, e.to_string()))
        }
        _ => Err(invalid(key, kind, "expected unix \"/path\" or url \"http://host:port\"")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configuration_error_says_what_is_missing_or_wrong() {
        assert_eq!(Error::Missing("netrom quality".into()).to_string(), "missing netrom quality");
        assert_eq!(
            Error::from(invalid("port \"vhf\" n2", 0, "expected an integer from 1 to 255"))
                .to_string(),
            "port \"vhf\" n2 = \"0\": expected an integer from 1 to 255"
        );
        assert_eq!(Error::Kdl("unexpected end".into()).to_string(), "unexpected end");
    }

    #[test]
    fn a_value_read_under_a_block_is_named_by_it() {
        assert_eq!(
            invalid("t1", "x", "not a duration").under("port \"vhf\""),
            invalid("port \"vhf\" t1", "x", "not a duration")
        );
    }

    #[test]
    fn a_bounded_integer_is_what_its_conversion_makes_of_it_or_says_its_range() {
        let window = |n| {
            bounded("window-size", n, "an integer from 1 to 7", |n| {
                u8::try_from(n).ok().filter(|w| (1..=7).contains(w))
            })
        };
        assert_eq!(window(7), Ok(7));
        assert_eq!(window(8), Err(invalid("window-size", 8, "expected an integer from 1 to 7")));
        assert_eq!(
            ranged::<u8>("n2", 256, 0, 255),
            Err(invalid("n2", 256, "expected an integer from 0 to 255"))
        );
    }

    #[test]
    fn a_duration_is_whole_seconds_or_a_span_with_units() {
        assert_eq!(duration_value("t1", &KdlValue::Integer(3)), Ok(Duration::from_secs(3)));
        assert_eq!(
            duration_value("t1", &KdlValue::String("250ms".into())),
            Ok(Duration::from_millis(250))
        );
        assert_eq!(
            duration_value("t1", &KdlValue::Integer(-1)),
            Err(invalid("t1", -1, format!("expected an integer from 0 to {}", u64::MAX)))
        );
        assert_eq!(
            duration_value("t1", &KdlValue::Bool(true)),
            Err(invalid("t1", "#true", "expected a duration"))
        );
    }

    #[test]
    fn a_node_s_own_argument_and_block_are_read_or_refused() {
        let doc: KdlDocument = "port \"vhf\" { n2 3 }\nport 5\nport".parse().unwrap();
        let nodes: Vec<&KdlNode> = nodes_named(&doc, "port").collect();
        assert_eq!(argument(nodes[0], "port"), Ok("vhf".to_owned()));
        assert_eq!(argument(nodes[1], "port"), Err(invalid("port", "5", "expected a string")));
        assert_eq!(argument(nodes[2], "port"), Err(invalid("port", "", "expected a value")));
        assert_eq!(block(nodes[0], "port").map(|b| b.nodes().len()), Ok(1));
        assert_eq!(
            block(nodes[1], "port").map(|_| ()),
            Err(invalid("port", "", "expected a block"))
        );
    }

    #[test]
    fn audited_text_is_kdl_that_matches_its_schema() {
        static ROOT: schema::Section =
            schema::Section { keys: &[schema::key("n2", schema::Type::Value)] };
        assert_eq!(audited("n2 3", &ROOT).map(|doc| doc.nodes().len()), Ok(1));
        assert!(matches!(audited("n2 {", &ROOT), Err(Error::Kdl(_))));
        assert!(matches!(audited("t9 3", &ROOT), Err(Error::Schema(_))));
    }

    fn address(text: &str) -> Result<crate::dial::Address, Invalid> {
        let doc: KdlDocument = text.parse().expect("KDL");
        service_address(doc.get("address").expect("an address node"), "daemon.address")
    }

    fn refused(value: &str) -> Result<crate::dial::Address, Invalid> {
        Err(Invalid {
            key: "daemon.address".into(),
            value: value.into(),
            reason: "expected unix \"/path\" or url \"http://host:port\"".into(),
        })
    }

    #[test]
    fn a_service_is_reached_by_a_socket_or_a_url() {
        assert_eq!(
            address(r#"address unix "/run/packetd.sock""#),
            Ok(crate::dial::Address::Unix("/run/packetd.sock".into()))
        );
        assert_eq!(
            address(r#"address url "http://127.0.0.1:60052""#).map(|a| a.to_string()),
            Ok("http://127.0.0.1:60052".into())
        );
    }

    #[test]
    fn a_url_that_is_not_an_endpoint_is_refused_and_says_why() {
        assert_eq!(
            address(r#"address url "ftp://127.0.0.1:60052""#),
            Err(Invalid {
                key: "daemon.address".into(),
                value: "ftp://127.0.0.1:60052".into(),
                reason: "ftp: expected http://host:port or https://host:port".into(),
            })
        );
        assert_eq!(
            address(r#"address url "127.0.0.1:60052""#),
            Err(Invalid {
                key: "daemon.address".into(),
                value: "127.0.0.1:60052".into(),
                reason: "expected http://host:port or unix:/path".into(),
            })
        );
    }

    #[test]
    fn any_other_kind_or_no_value_is_refused() {
        assert_eq!(address(r#"address tcp "127.0.0.1" 60052"#), refused("tcp"));
        assert_eq!(address(r#"address unix """#), refused("unix"));
        assert_eq!(address(r#"address url"#), refused("url"));
        assert_eq!(address("address"), refused(""));
    }
}
