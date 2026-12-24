// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::time::Duration;

use kdl::{KdlDocument, KdlNode, KdlValue};

pub mod schema;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{key} = {value:?}: {reason}")]
pub struct Invalid {
    pub key: String,
    pub value: String,
    pub reason: String,
}

impl Invalid {
    #[must_use]
    pub fn under(self, block: &str) -> Self {
        Self { key: format!("{block} {}", self.key), ..self }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Kdl(String),
    #[error("missing {0}")]
    Missing(String),
    #[error(transparent)]
    Invalid(Invalid),
    #[error(transparent)]
    Schema(#[from] schema::Mismatches),
}

impl Error {
    #[must_use]
    pub fn under(self, block: &str) -> Self {
        match self {
            Self::Missing(key) => Self::Missing(format!("{block} {key}")),
            Self::Invalid(invalid) => Self::Invalid(invalid.under(block)),
            other => other,
        }
    }
}

pub fn required<T>(found: Option<T>, key: &str) -> Result<T, Error> {
    found.ok_or_else(|| Error::Missing(key.to_owned()))
}

impl From<Invalid> for Error {
    fn from(invalid: Invalid) -> Self {
        Self::Invalid(invalid)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("reading {}", .path.display())]
    Read { path: PathBuf, source: std::io::Error },
    #[error("parsing {}", .path.display())]
    Parse { path: PathBuf, source: Error },
}

pub fn read<T>(path: &Path, parse: impl FnOnce(&str) -> Result<T, Error>) -> Result<T, FileError> {
    let text = std::fs::read_to_string(path)
        .map_err(|source| FileError::Read { path: path.to_owned(), source })?;
    parse(&text).map_err(|source| FileError::Parse { path: path.to_owned(), source })
}

pub fn audited(input: &str, root: &'static schema::Section) -> Result<KdlDocument, Error> {
    let doc = parsed(input)?;
    schema::audit(input, &doc, root)?;
    Ok(doc)
}

pub fn audited_noting(
    input: &str,
    root: &'static schema::Section,
    elsewhere: schema::Elsewhere,
) -> Result<KdlDocument, Error> {
    let doc = parsed(input)?;
    schema::audit_noting(input, &doc, root, elsewhere)?;
    Ok(doc)
}

pub(crate) fn parsed(input: &str) -> Result<KdlDocument, Error> {
    input.parse().map_err(|e: kdl::KdlError| Error::Kdl(e.to_string()))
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
    bounded(key, n, &format!("an integer from {lo} to {hi}"), |n| {
        T::try_from(n).ok().filter(|_| (lo..=hi).contains(&n))
    })
}

pub fn bounded<T>(
    key: &str,
    n: i128,
    range: &str,
    convert: impl FnOnce(i128) -> Option<T>,
) -> Result<T, Invalid> {
    convert(n).ok_or_else(|| invalid(key, n, format!("expected {range}")))
}

pub fn number_of(key: &str, value: &KdlValue) -> Result<f64, Invalid> {
    match value {
        KdlValue::Float(f) => Ok(*f),
        KdlValue::Integer(n) => Ok(*n as f64),
        other => Err(invalid(key, shown(other), "expected a number")),
    }
}

#[cfg(feature = "full")]
pub fn kdl_position(
    doc: &KdlDocument,
    key: &str,
) -> Result<Option<crate::types::geo::Position>, Invalid> {
    let Some(node) = kdl_node(doc, key) else { return Ok(None) };
    let mut numbers = arguments(node).map(|value| number_of(key, value));
    match (numbers.next().transpose()?, numbers.next().transpose()?) {
        (Some(lat), Some(lon)) => Ok(Some(crate::types::geo::Position::new(lat, lon))),
        _ => Err(invalid(key, "", "expected a latitude and a longitude")),
    }
}

pub fn arguments(node: &KdlNode) -> impl Iterator<Item = &KdlValue> {
    node.entries().iter().filter(|e| e.name().is_none()).map(kdl::KdlEntry::value)
}

pub fn kdl_strings(doc: &KdlDocument, key: &str) -> Result<Vec<String>, Invalid> {
    kdl_node(doc, key)
        .map_or_else(|| Ok(Vec::new()), |node| arguments(node).map(|v| string_of(key, v)).collect())
}

pub fn kdl_bounded<T>(
    doc: &KdlDocument,
    key: &str,
    range: &str,
    convert: impl FnOnce(i128) -> Option<T>,
) -> Result<Option<T>, Invalid> {
    kdl_integer(doc, key)?.map(|n| bounded(key, n, range, convert)).transpose()
}

pub fn tcp_address(node: &KdlNode, key: &str) -> Result<(String, u16), Invalid> {
    let (Some(host), Some(port)) = (node.get(1), node.get(2)) else {
        return Err(invalid(key, "", "expected a host and a port"));
    };
    Ok((string_of(key, host)?, ranged(key, integer_of(key, port)?, 0, u16::MAX.into())?))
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

pub fn argument(node: &KdlNode, key: &str) -> Result<String, Invalid> {
    node.get(0).map_or_else(|| Err(invalid(key, "", "expected a value")), |v| string_of(key, v))
}

pub fn block<'a>(node: &'a KdlNode, key: &str) -> Result<&'a KdlDocument, Invalid> {
    node.children().ok_or_else(|| invalid(key, "", "expected a block"))
}

/// Get the children document of a named node.
pub fn named_options(node: &KdlNode) -> impl Iterator<Item = &str> {
    let options = node.children().and_then(|doc| doc.get("options")).and_then(KdlNode::children);
    options.map_or(&[][..], KdlDocument::nodes).iter().map(|option| option.name().value())
}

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
    duration_value(key, value).map(Some)
}

pub fn duration_value(key: &str, value: &KdlValue) -> Result<Duration, Invalid> {
    match value {
        KdlValue::String(s) => duration_of(key, s),
        KdlValue::Integer(n) => ranged::<u64>(key, *n, 0, u64::MAX.into()).map(Duration::from_secs),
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

#[cfg(feature = "dial")]
pub fn socket_path(node: &KdlNode, key: &str) -> Result<crate::dial::SocketPath, Invalid> {
    let kind = node.get(0).and_then(KdlValue::as_string).unwrap_or_default();
    let path = node.get(1).and_then(KdlValue::as_string).unwrap_or_default();
    let refused = || invalid(key, kind, "expected unix \"/path\"");
    if kind != "unix" {
        return Err(refused());
    }
    crate::dial::SocketPath::new(path).map_err(|_| refused())
}

#[cfg(feature = "listen")]
pub fn listen_address(node: &KdlNode, key: &str) -> Result<crate::listen::Listen, Invalid> {
    match node.get(0).and_then(KdlValue::as_string).unwrap_or_default() {
        "tcp" => {
            let key = format!("{key} tcp");
            let (host, port) = tcp_address(node, &key)?;
            let ip: std::net::IpAddr =
                host.parse().map_err(|_| invalid(&key, &host, "expected an IP address"))?;
            Ok(crate::listen::Listen::Tcp(std::net::SocketAddr::new(ip, port)))
        }
        "unix" => {
            let key = format!("{key} unix");
            let path = node.get(1).ok_or_else(|| invalid(&key, "", "expected a path"))?;
            Ok(crate::listen::Listen::Unix(string_of(&key, path)?.into()))
        }
        other => Err(invalid(key, other, "expected tcp or unix")),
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
    fn a_missing_or_wrong_value_is_named_by_the_blocks_it_is_in() {
        assert_eq!(
            required(None::<u8>, "quality").map_err(|e| e.under("netrom").to_string()),
            Err("missing netrom quality".to_owned())
        );
        assert_eq!(required(Some(3), "quality"), Ok(3));
        assert_eq!(
            Error::from(invalid("mic", 5, "expected 4, 8, 12 or 16 octets"))
                .under("security")
                .under("arngll")
                .to_string(),
            "arngll security mic = \"5\": expected 4, 8, 12 or 16 octets"
        );
    }

    #[test]
    fn a_number_is_a_float_or_an_integer() {
        assert_eq!(number_of("rrc-alpha", &KdlValue::Float(0.25)), Ok(0.25));
        assert_eq!(number_of("symbol-rate", &KdlValue::Integer(16000)), Ok(16000.0));
        assert_eq!(
            number_of("rrc-alpha", &KdlValue::String("wide".into())),
            Err(invalid("rrc-alpha", "wide", "expected a number"))
        );
        assert_eq!(
            invalid("rrc-alpha", "wide", "expected a number").to_string(),
            "rrc-alpha = \"wide\": expected a number"
        );
    }

    #[cfg(feature = "full")]
    #[test]
    fn a_position_is_a_latitude_and_a_longitude() {
        let read = |text: &str| kdl_position(&text.parse::<KdlDocument>().unwrap(), "position");
        assert_eq!(
            read("position 42.5 -72"),
            Ok(Some(crate::types::geo::Position::new(42.5, -72.0)))
        );
        assert_eq!(read(""), Ok(None));
        assert_eq!(
            read("position 42.5"),
            Err(invalid("position", "", "expected a latitude and a longitude"))
        );
        assert_eq!(
            read("position \"north\" 3"),
            Err(invalid("position", "north", "expected a number"))
        );
    }

    #[test]
    fn a_tcp_address_is_a_host_and_a_port() {
        let doc: KdlDocument =
            "address tcp \"127.0.0.1\" 1883\naddress tcp \"h\"\naddress tcp \"h\" 65536"
                .parse()
                .unwrap();
        let nodes: Vec<&KdlNode> = nodes_named(&doc, "address").collect();
        assert_eq!(tcp_address(nodes[0], "address tcp"), Ok(("127.0.0.1".to_owned(), 1883)));
        assert_eq!(
            tcp_address(nodes[1], "address tcp"),
            Err(invalid("address tcp", "", "expected a host and a port"))
        );
        assert_eq!(
            tcp_address(nodes[2], "address tcp"),
            Err(invalid("address tcp", 65536, "expected an integer from 0 to 65535"))
        );
    }

    #[test]
    fn a_bounded_child_is_read_when_it_is_there() {
        let doc: KdlDocument = "window 4\nwide \"x\"".parse().unwrap();
        let window =
            |key| kdl_bounded(&doc, key, "an integer from 1 to 7", |n| u8::try_from(n).ok());
        assert_eq!(window("window"), Ok(Some(4)));
        assert_eq!(window("absent"), Ok(None));
        assert_eq!(window("wide"), Err(invalid("wide", "x", "expected an integer")));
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
    fn a_control_interface_is_reached_by_a_socket_and_by_nothing_else() {
        let control = |text: &str| {
            let doc: KdlDocument = text.parse().expect("KDL");
            socket_path(doc.get("control").expect("a control node"), "tnc.control")
        };
        assert_eq!(
            control(r#"control unix "/run/packetd-control/control.sock""#).map(|at| at.to_string()),
            Ok("unix:/run/packetd-control/control.sock".into())
        );
        for (text, value) in [
            (r#"control url "http://127.0.0.1:50053""#, "url"),
            (r#"control unix"#, "unix"),
            (r#"control unix """#, "unix"),
            ("control", ""),
        ] {
            let reason = "expected unix \"/path\"".into();
            let refused = Invalid { key: "tnc.control".into(), value: value.into(), reason };
            assert_eq!(control(text), Err(refused));
        }
    }

    #[test]
    fn a_service_listens_on_a_tcp_address_or_a_socket_path_and_on_nothing_else() {
        use crate::listen::Listen;

        let listen = |text: &str| {
            let doc: KdlDocument = text.parse().expect("KDL");
            listen_address(doc.get("listen").expect("a listen node"), "listen")
        };
        assert_eq!(
            listen(r#"listen tcp "127.0.0.1" 50051"#),
            Ok(Listen::Tcp((std::net::Ipv4Addr::LOCALHOST, 50051).into()))
        );
        assert_eq!(
            listen(r#"listen unix "/run/axinetd.sock""#),
            Ok(Listen::Unix("/run/axinetd.sock".into()))
        );
        assert_eq!(
            listen(r#"listen tcp "kz2x.net" 50051"#),
            Err(invalid("listen tcp", "kz2x.net", "expected an IP address"))
        );
        assert_eq!(listen("listen unix"), Err(invalid("listen unix", "", "expected a path")));
        assert_eq!(
            listen(r#"listen url "http://127.0.0.1:50051""#),
            Err(invalid("listen", "url", "expected tcp or unix"))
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

    #[test]
    fn a_configuration_file_is_read_and_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kissemud.kdl");
        std::fs::write(&path, "id \"KZ2X\"\n").unwrap();
        let id = read(&path, |text| Ok(kdl_str(&parsed(text)?, "id")?));
        assert_eq!(id.unwrap(), Some("KZ2X".to_owned()));
    }

    #[test]
    fn a_configuration_file_that_cannot_be_read_or_parsed_is_named_with_the_reason() {
        use std::error::Error as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kissemud.kdl");
        let shown = path.display();
        let absent = read(&path, |_| Ok(())).unwrap_err();
        assert_eq!(absent.to_string(), format!("reading {shown}"));
        assert_eq!(absent.source().unwrap().to_string(), "No such file or directory (os error 2)");
        std::fs::write(&path, "").unwrap();
        let refused = read(&path, |_| required(None::<()>, "daemon")).unwrap_err();
        assert_eq!(refused.to_string(), format!("parsing {shown}"));
        assert_eq!(refused.source().unwrap().to_string(), "missing daemon");
    }
}
