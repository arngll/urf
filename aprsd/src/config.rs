// SPDX-License-Identifier: ISC

//! APRS configuration types.

use crate::digi::DigiConfig;

/// Complete APRS system configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// APRS station ID (with SSID).
    pub id: String,
    /// Destination address for our beacons (e.g., "APBPQx").
    pub dst: String,
    pub ports: Vec<String>,
    /// Receive-only mode (no beacon/TX).
    pub rx_only: bool,
    pub beacon: Option<AprsBeacon>,
    /// Gated path for IS→RF (e.g., ["WIDE2-1"]).
    pub gated_path: Vec<String>,
    /// Digipeater configuration.
    pub digi: DigiConfig,
    /// Maximum stations in the database.
    pub max_stations: usize,
    pub objects: Vec<AprsObject>,
    pub position: Option<Position>,
    pub weather: Option<std::time::Duration>,
    pub smart: Option<crate::beacon::SmartBeaconConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            id: String::new(),
            dst: "APBPQR".to_string(),
            ports: Vec::new(),
            rx_only: false,
            beacon: None,
            gated_path: Vec::new(),
            digi: DigiConfig::default(),
            max_stations: 5000,
            objects: Vec::new(),
            position: None,
            weather: None,
            smart: None,
        }
    }
}

pub use crate::types::{Position, Symbol};

/// Compute APRS-IS passcode from a callsign.
///
/// Algorithm: XOR of pairs of bytes from the uppercase base callsign (no SSID).
pub fn compute_passcode(call: &str) -> Passcode {
    let base = call.split('-').next().unwrap_or(call).to_uppercase();
    let bytes = base.as_bytes();
    let mut hash: u16 = 0x73E2;

    let mut i = 0;
    while i < bytes.len() {
        hash ^= (bytes[i] as u16) << 8;
        if i + 1 < bytes.len() {
            hash ^= bytes[i + 1] as u16;
        }
        i += 2;
    }

    Passcode::new(hash & 0x7FFF)
}

/// Validate that the given passcode matches the expected value for a callsign.
pub fn validate_passcode(call: &str, code: Passcode) -> bool {
    compute_passcode(call) == code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passcode_known() {
        assert_eq!(u16::from(compute_passcode("N0CALL")), 13023);
        assert_eq!(u16::from(compute_passcode("n0call-7")), 13023, "SSID and case do not count");
    }

    #[test]
    fn passcode_deterministic() {
        let pc1 = compute_passcode("VK2DOT");
        let pc2 = compute_passcode("VK2DOT");
        assert_eq!(pc1, pc2);
    }

    #[test]
    fn passcode_validates_call() {
        let pc = compute_passcode("W1AW");
        assert!(validate_passcode("W1AW", pc));
    }

    fn aprs(block: &str) -> Result<AprsConfig, ConfigError> {
        Daemon::parse(&format!(
            "daemon {{ address unix \"/run/ukza/sessions.sock\" }}\n\
             serve {{ address tcp \"127.0.0.1\" 60053 }}\n\
             aprs {{\n    id \"N7LEM-9\"\n{block}\n}}\n"
        ))
        .map(|daemon| daemon.aprs)
    }

    fn id(text: &str) -> urf::types::station::Id {
        urf::types::station::Id::parse(text).unwrap()
    }

    #[test]
    fn digipeat_aliases_and_cross_ports_are_configured() {
        let a = aprs(
            r#"digipeat {
                alias "relay" "N7LEM-1"
                alias "WIDE"
                cross "vhf" "vhf" "uhf"
                cross "uhf" "vhf"
                trace "wide" hops=7
            }"#,
        )
        .unwrap();
        assert_eq!(
            a.digipeat,
            AprsDigipeat {
                alias: vec![id("RELAY"), id("N7LEM-1"), id("WIDE")],
                cross: vec![
                    AprsCross { from: "vhf".into(), to: vec!["vhf".into(), "uhf".into()] },
                    AprsCross { from: "uhf".into(), to: vec!["vhf".into()] },
                ],
                trace: vec![AprsPathAlias { call: "WIDE".into(), hops: 7 }],
                flood: vec![],
            }
        );
    }

    #[test]
    fn a_bad_digipeat_alias_or_cross_entry_is_refused() {
        assert_eq!(
            aprs(r#"digipeat { alias "TOOLONG1" }"#),
            Err(ConfigError::Invalid {
                key: "digipeat alias".into(),
                value: "TOOLONG1".into(),
                reason: "expected a callsign such as RELAY or N7LEM-1".into(),
            })
        );
        assert_eq!(
            aprs(r#"digipeat { alias "RELAY-16" }"#),
            Err(ConfigError::Invalid {
                key: "digipeat alias".into(),
                value: "RELAY-16".into(),
                reason: "expected a callsign such as RELAY or N7LEM-1".into(),
            })
        );
        assert_eq!(
            aprs(r#"digipeat { alias }"#),
            Err(ConfigError::Invalid {
                key: "digipeat alias".into(),
                value: "".into(),
                reason: "expected one or more callsigns".into(),
            })
        );
        assert_eq!(
            aprs(r#"digipeat { cross "vhf" }"#),
            Err(ConfigError::Invalid {
                key: "digipeat cross".into(),
                value: "vhf".into(),
                reason: "expected the port heard on and the ports to digipeat onto".into(),
            })
        );
        assert_eq!(
            aprs(r#"digipeat { cross "vhf" "uhf"; cross "vhf" "hf" }"#),
            Err(ConfigError::Invalid {
                key: "digipeat cross".into(),
                value: "vhf".into(),
                reason: "a port has one cross entry".into(),
            })
        );
    }

    #[test]
    fn objects_are_configured() {
        let a = aprs(
            r#"object "LEMFEST" {
                position 47.6 -122.3
                symbol "/" "E"
                comment "Hamfest"
                interval "10m"
            }
            object "W1AW net" {
                position 41.7 -72.7
                symbol "\\" "n"
            }"#,
        )
        .unwrap();
        assert_eq!(
            a.objects,
            [
                AprsObject {
                    name: crate::types::ObjectName::parse("LEMFEST").unwrap(),
                    position: Position::new(47.6, -122.3),
                    symbol: Symbol::new(b'/', b'E'),
                    comment: "Hamfest".into(),
                    interval: std::time::Duration::from_secs(600),
                },
                AprsObject {
                    name: crate::types::ObjectName::parse("W1AW net").unwrap(),
                    position: Position::new(41.7, -72.7),
                    symbol: Symbol::new(b'\\', b'n'),
                    comment: String::new(),
                    interval: std::time::Duration::from_secs(1800),
                },
            ]
        );
    }

    #[test]
    fn a_bad_object_is_refused() {
        let body = r#"position 47.6 -122.3; symbol "/" "E""#;
        assert_eq!(
            aprs(&format!(r#"object "TOOLONGNAME" {{ {body} }}"#)),
            Err(ConfigError::Invalid {
                key: "object".into(),
                value: "TOOLONGNAME".into(),
                reason: "expected a name of 1 to 9 printable characters".into(),
            })
        );
        assert_eq!(
            aprs(r#"object "LEMFEST" { symbol "/" "E" }"#),
            Err(ConfigError::Missing("aprs.object \"LEMFEST\" position".into()))
        );
        assert_eq!(
            aprs(r#"object "LEMFEST" { position 47.6 -122.3 }"#),
            Err(ConfigError::Missing("aprs.object \"LEMFEST\" symbol".into()))
        );
        assert_eq!(
            aprs(&format!(r#"object "LEMFEST" {{ {body}; interval 0 }}"#)),
            Err(ConfigError::Invalid {
                key: "object interval".into(),
                value: "0".into(),
                reason: "an interval of zero never comes round: leave the object out to send none"
                    .into(),
            })
        );
        assert_eq!(
            aprs(&format!(r#"object "LEMFEST" {{ {body} }}; object "LEMFEST" {{ {body} }}"#)),
            Err(ConfigError::Invalid {
                key: "object".into(),
                value: "LEMFEST".into(),
                reason: "an object is named once".into(),
            })
        );
    }

    #[test]
    fn an_object_name_is_one_to_nine_printable_characters() {
        use crate::types::{BadObjectName, ObjectName};
        assert_eq!(
            ObjectName::parse("LEMFEST").map(|n| n.as_str().to_owned()),
            Ok("LEMFEST".into())
        );
        assert_eq!(
            ObjectName::parse("W1AW net!").map(|n| n.as_str().to_owned()),
            Ok("W1AW net!".into())
        );
        for bad in ["", "TENLETTERS", "TRAILING ", "TAB\tNAME", "NAMÉ"] {
            assert_eq!(ObjectName::parse(bad), Err(BadObjectName), "{bad:?}");
        }
    }

    #[test]
    fn the_weather_server_is_configured() {
        assert_eq!(
            aprs(r#"weather { address url "http://127.0.0.1:50071"; interval "10m" }"#)
                .map(|a| a.weather),
            Ok(Some(AprsWeather {
                address: "http://127.0.0.1:50071".into(),
                interval: std::time::Duration::from_secs(600),
            }))
        );
        assert_eq!(
            aprs(r#"weather { address unix "/run/weather.sock" }"#).map(|a| a.weather),
            Ok(Some(AprsWeather {
                address: "unix:/run/weather.sock".into(),
                interval: std::time::Duration::from_secs(1800),
            }))
        );
        assert_eq!(aprs("").map(|a| a.weather), Ok(None));
    }

    #[test]
    fn a_weather_block_with_no_server_is_refused() {
        assert_eq!(
            aprs(r#"weather { interval "10m" }"#),
            Err(ConfigError::Missing("aprs.weather.address".into()))
        );
        assert_eq!(aprs("weather"), Err(ConfigError::Missing("aprs.weather.address".into())));
        assert_eq!(
            aprs(r#"weather { address tcp "127.0.0.1" 50071 }"#),
            Err(ConfigError::Invalid {
                key: "aprs.weather.address".into(),
                value: "tcp".into(),
                reason: "expected unix \"/path\" or url \"http://host:port\"".into(),
            })
        );
        assert_eq!(
            aprs(r#"weather { address url "http://127.0.0.1:50071"; interval 0 }"#),
            Err(ConfigError::Invalid {
                key: "weather interval".into(),
                value: "0".into(),
                reason: "an interval of zero never comes round: leave the weather block out to send no weather"
                    .into(),
            })
        );
    }

    #[test]
    fn the_gps_feed_is_configured() {
        assert_eq!(
            aprs(r#"gps { address tcp "127.0.0.1" 2947 }"#).map(|a| a.gps),
            Ok(Some(AprsGps {
                host: "127.0.0.1".into(),
                port: 2947,
                smart: crate::beacon::SmartBeaconConfig::default(),
            }))
        );
        assert_eq!(
            aprs(
                r#"gps {
                    address tcp "gps.local" 10110
                    fast_rate "90s"
                    fast_speed 50
                    slow_rate "20m"
                    slow_speed 3.5
                    turn_min 25
                    turn_slope 200
                    turn_time "20s"
                }"#
            )
            .map(|a| a.gps),
            Ok(Some(AprsGps {
                host: "gps.local".into(),
                port: 10110,
                smart: crate::beacon::SmartBeaconConfig {
                    fast_rate: 90,
                    fast_speed: 50.0,
                    slow_rate: 1200,
                    slow_speed: 3.5,
                    turn_min: 25.0,
                    turn_slope: 200.0,
                    turn_time: 20,
                },
            }))
        );
    }

    #[test]
    fn a_bad_gps_block_is_refused() {
        assert_eq!(aprs("gps"), Err(ConfigError::Missing("aprs.gps.address".into())));
        assert_eq!(
            aprs(r#"gps { address tcp "127.0.0.1" 2947; fast_rate 0 }"#),
            Err(ConfigError::Invalid {
                key: "gps fast_rate".into(),
                value: "0".into(),
                reason: "expected a rate above zero".into(),
            })
        );
        assert_eq!(
            aprs(r#"gps { address tcp "127.0.0.1" 2947; slow_speed 60; fast_speed 60 }"#),
            Err(ConfigError::Invalid {
                key: "gps slow_speed".into(),
                value: "60".into(),
                reason: "expected less than fast_speed".into(),
            })
        );
    }

    #[test]
    fn a_beacon_needs_a_position_or_a_gps_feed() {
        assert_eq!(aprs("beacon {}"), Err(ConfigError::Missing("aprs.position".into())));
        assert!(aprs(r#"beacon {}; gps { address tcp "127.0.0.1" 2947 }"#).is_ok());
    }

    #[test]
    fn the_readme_example_is_a_configuration() {
        let readme = include_str!("../README.md");
        let example = readme.split("```kdl\n").nth(1).and_then(|r| r.split("```").next()).unwrap();
        let aprs = Daemon::parse(example).unwrap().aprs;
        assert_eq!(
            (
                aprs.id.as_str(),
                aprs.digipeat.alias.len(),
                aprs.digipeat.cross.len(),
                aprs.objects.len(),
                aprs.weather.is_some(),
                aprs.gps.is_some(),
            ),
            ("N7LEM-9", 2, 1, 1, true, true)
        );
    }

    #[test]
    fn test_default_config() {
        let c = Config::default();
        assert_eq!(c.max_stations, 5000);
        assert!(c.beacon.is_none());
        assert_eq!(c.dst, "APBPQR");
    }
}

/// The `aprs` stanza: what the station does on APRS.
#[derive(Debug, Clone, PartialEq)]
pub struct AprsConfig {
    /// The station APRS transmits as, with its SSID.
    pub id: String,
    /// The destination (tocall) of what it sends.
    pub dest: String,
    /// The ports it hears and sends on; none means every port the
    /// engine offers.
    pub ports: Vec<String>,
    pub rx_only: bool,
    pub max_stations: usize,
    /// Where the station is, for its beacon and for ranges.
    pub position: Option<Position>,
    pub beacon: Option<AprsBeacon>,
    pub igate: Option<AprsIgate>,
    pub digipeat: AprsDigipeat,
    pub objects: Vec<AprsObject>,
    pub weather: Option<AprsWeather>,
    pub gps: Option<AprsGps>,
}

impl Default for AprsConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            dest: "APBPQR".into(),
            ports: Vec::new(),
            rx_only: false,
            max_stations: 5000,
            position: None,
            beacon: None,
            igate: None,
            digipeat: AprsDigipeat::default(),
            objects: Vec::new(),
            weather: None,
            gps: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AprsGps {
    pub host: String,
    pub port: u16,
    pub smart: crate::beacon::SmartBeaconConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AprsWeather {
    pub address: String,
    pub interval: std::time::Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AprsObject {
    pub name: crate::types::ObjectName,
    pub position: Position,
    pub symbol: Symbol,
    pub comment: String,
    pub interval: std::time::Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AprsBeacon {
    pub interval: std::time::Duration,
    pub path: Vec<String>,
    pub symbol: Symbol,
    pub phg: String,
    pub status: String,
}

impl Default for AprsBeacon {
    fn default() -> Self {
        Self {
            interval: std::time::Duration::from_secs(1800),
            path: vec!["WIDE1-1".to_string(), "WIDE2-1".to_string()],
            symbol: Symbol::new(b'/', b'#'),
            phg: String::new(),
            status: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AprsIgate {
    pub host: String,
    pub port: u16,
    /// None is receive-only.
    pub passcode: Option<Passcode>,
    pub filter: String,
    /// The path for packets gated to RF.
    pub path: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AprsDigipeat {
    pub alias: Vec<urf::types::station::Id>,
    pub cross: Vec<AprsCross>,
    pub trace: Vec<AprsPathAlias>,
    pub flood: Vec<AprsPathAlias>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AprsCross {
    pub from: String,
    pub to: Vec<String>,
}

/// A digipeater alias and how many hops it allows, such as WIDE 7.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AprsPathAlias {
    pub call: String,
    pub hops: u8,
}

/// APRS-IS authentication passcode (a 15-bit hash, 0-32767).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Passcode(u16);

impl Passcode {
    pub fn new(value: u16) -> Self {
        Self(value & 0x7FFF)
    }
}

impl From<Passcode> for u16 {
    fn from(p: Passcode) -> u16 {
        p.0
    }
}

impl std::fmt::Display for Passcode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What a aprsd is told: the engine it hears through, where it
/// serves noded, and the `aprs` stanza.
///
/// ```kdl
/// daemon {
///     address unix "/run/ukza/sessions.sock"
/// }
/// serve {
///     address tcp "127.0.0.1" 60053
/// }
/// aprs {
///     id "N7LEM-9"
///     position 47.6 -122.3
///     beacon {
///         interval "30m"
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Daemon {
    /// The engine's session interface, as `unix:/path` or a URL.
    pub engine: String,
    /// Where noded reaches this daemon.
    pub serve: std::net::SocketAddr,
    pub aprs: AprsConfig,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{0}")]
    Kdl(String),
    #[error("missing {0}")]
    Missing(String),
    #[error("{key} = {value:?}: {reason}")]
    Invalid { key: String, value: String, reason: String },
}

fn invalid(key: &str, value: impl std::fmt::Display, reason: impl Into<String>) -> ConfigError {
    ConfigError::Invalid { key: key.to_owned(), value: value.to_string(), reason: reason.into() }
}

fn node<'a>(block: &'a kdl::KdlDocument, key: &str) -> Option<&'a kdl::KdlNode> {
    block.nodes().iter().find(|n| n.name().value() == key)
}

fn text(block: &kdl::KdlDocument, key: &str) -> Result<Option<String>, ConfigError> {
    let Some(n) = node(block, key) else {
        return Ok(None);
    };
    let value = n.get(0).ok_or_else(|| invalid(key, "", "expected a string"))?;
    value
        .as_string()
        .map(str::to_owned)
        .map(Some)
        .ok_or_else(|| invalid(key, value, "expected a string"))
}

fn positional_strings(block: &kdl::KdlDocument, key: &str) -> Result<Vec<String>, ConfigError> {
    node(block, key).map(|n| strings_of(n, key)).unwrap_or_else(|| Ok(Vec::new()))
}

fn strings_of(n: &kdl::KdlNode, key: &str) -> Result<Vec<String>, ConfigError> {
    n.entries()
        .iter()
        .filter(|e| e.name().is_none())
        .map(|e| {
            e.value()
                .as_string()
                .map(str::to_owned)
                .ok_or_else(|| invalid(key, e.value(), "expected a string"))
        })
        .collect()
}

fn integer(block: &kdl::KdlDocument, key: &str) -> Result<Option<i128>, ConfigError> {
    let Some(n) = node(block, key) else {
        return Ok(None);
    };
    let value = n.get(0).ok_or_else(|| invalid(key, "", "expected an integer"))?;
    value.as_integer().map(Some).ok_or_else(|| invalid(key, value, "expected an integer"))
}

fn boolean(block: &kdl::KdlDocument, key: &str) -> Result<Option<bool>, ConfigError> {
    let Some(n) = node(block, key) else {
        return Ok(None);
    };
    let value = n.get(0).ok_or_else(|| invalid(key, "", "expected #true or #false"))?;
    value.as_bool().map(Some).ok_or_else(|| invalid(key, value, "expected #true or #false"))
}

/// A duration as `"30m"`, `"24h"`, or a count of seconds.
fn duration(
    block: &kdl::KdlDocument,
    key: &str,
) -> Result<Option<std::time::Duration>, ConfigError> {
    let Some(n) = node(block, key) else {
        return Ok(None);
    };
    let value = n.get(0).ok_or_else(|| invalid(key, "", "expected a duration"))?;
    let not_a_duration = || invalid(key, value, "not a duration such as \"24h\" or \"90m\"");
    if let Some(secs) = value.as_integer() {
        return u64::try_from(secs)
            .map(|s| Some(std::time::Duration::from_secs(s)))
            .map_err(|_| not_a_duration());
    }
    let text = value.as_string().ok_or_else(not_a_duration)?;
    let span = text.parse::<jiff::Span>().map_err(|_| not_a_duration())?;
    span.to_duration(jiff::SpanRelativeTo::days_are_24_hours())
        .map_err(|_| not_a_duration())?
        .try_into()
        .map(Some)
        .map_err(|_| not_a_duration())
}

fn peer(block: &kdl::KdlDocument, label: &str) -> Result<(String, u16), ConfigError> {
    let address = block
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "address")
        .find(|n| n.get(0).and_then(|v| v.as_string()) == Some("tcp"))
        .ok_or_else(|| ConfigError::Missing(format!("{label}.address")))?;
    let host = address
        .get(1)
        .and_then(|v| v.as_string())
        .ok_or_else(|| invalid("address tcp", "", "expected a host and a port"))?;
    let port = address
        .get(2)
        .and_then(|v| v.as_integer())
        .ok_or_else(|| invalid("address tcp", host, "expected a host and a port"))?;
    let port = u16::try_from(port)
        .map_err(|_| invalid("address tcp", port, "expected an integer from 0 to 65535"))?;
    Ok((host.to_owned(), port))
}

fn service_address(block: &kdl::KdlDocument, label: &str) -> Result<String, ConfigError> {
    let key = format!("{label}.address");
    let address = node(block, "address").ok_or_else(|| ConfigError::Missing(key.clone()))?;
    let kind = address.get(0).and_then(|v| v.as_string()).unwrap_or_default();
    let value = address.get(1).and_then(|v| v.as_string()).unwrap_or_default();
    match kind {
        "unix" if !value.is_empty() => Ok(format!("unix:{value}")),
        "url" if !value.is_empty() => Ok(value.to_owned()),
        _ => Err(invalid(&key, kind, "expected unix \"/path\" or url \"http://host:port\"")),
    }
}

fn gps(block: &kdl::KdlDocument) -> Result<Option<AprsGps>, ConfigError> {
    let Some(n) = node(block, "gps") else {
        return Ok(None);
    };
    let empty = kdl::KdlDocument::new();
    let d = n.children().unwrap_or(&empty);
    let (host, port) = peer(d, "aprs.gps")?;
    let mut smart = crate::beacon::SmartBeaconConfig::default();
    let rate = |key: &str, rate: &mut u32| -> Result<(), ConfigError> {
        if let Some(every) = duration(d, key)? {
            *rate =
                u32::try_from(every.as_secs()).ok().filter(|secs| *secs > 0).ok_or_else(|| {
                    invalid(&format!("gps {key}"), every.as_secs(), "expected a rate above zero")
                })?;
        }
        Ok(())
    };
    rate("fast_rate", &mut smart.fast_rate)?;
    rate("slow_rate", &mut smart.slow_rate)?;
    rate("turn_time", &mut smart.turn_time)?;
    let number = |key: &str, value: &mut f64| -> Result<(), ConfigError> {
        if let Some(n) = node(d, key) {
            let given =
                n.get(0).ok_or_else(|| invalid(&format!("gps {key}"), "", "expected a number"))?;
            *value = given
                .as_float()
                .or_else(|| given.as_integer().map(|i| i as f64))
                .filter(|v| *v >= 0.0)
                .ok_or_else(|| invalid(&format!("gps {key}"), given, "expected a number"))?;
        }
        Ok(())
    };
    number("fast_speed", &mut smart.fast_speed)?;
    number("slow_speed", &mut smart.slow_speed)?;
    number("turn_min", &mut smart.turn_min)?;
    number("turn_slope", &mut smart.turn_slope)?;
    if smart.slow_speed >= smart.fast_speed {
        return Err(invalid("gps slow_speed", smart.slow_speed, "expected less than fast_speed"));
    }
    Ok(Some(AprsGps { host, port, smart }))
}

fn weather(block: &kdl::KdlDocument) -> Result<Option<AprsWeather>, ConfigError> {
    let Some(n) = node(block, "weather") else {
        return Ok(None);
    };
    let empty = kdl::KdlDocument::new();
    let d = n.children().unwrap_or(&empty);
    let address = service_address(d, "aprs.weather")?;
    let interval = match duration(d, "interval")? {
        None => std::time::Duration::from_secs(1800),
        Some(interval) if interval.is_zero() => {
            return Err(invalid(
                "weather interval",
                "0",
                "an interval of zero never comes round: leave the weather block out to send no weather",
            ));
        }
        Some(interval) => interval,
    };
    Ok(Some(AprsWeather { address, interval }))
}

fn symbol_char(key: &str, value: &kdl::KdlValue) -> Result<u8, ConfigError> {
    let text = value.as_string().ok_or_else(|| invalid(key, value, "expected a string"))?;
    match text.as_bytes() {
        [one] => Ok(*one),
        _ => Err(invalid(key, text, "expected one character")),
    }
}

fn position(block: &kdl::KdlDocument) -> Result<Option<Position>, ConfigError> {
    let Some(n) = node(block, "position") else {
        return Ok(None);
    };
    let mut numbers = n.entries().iter().filter(|e| e.name().is_none()).map(|e| {
        e.value()
            .as_float()
            .or_else(|| e.value().as_integer().map(|i| i as f64))
            .ok_or_else(|| invalid("position", e.value(), "expected a number"))
    });
    match (numbers.next().transpose()?, numbers.next().transpose()?) {
        (Some(lat), Some(lon)) => Ok(Some(Position::new(lat, lon))),
        _ => Err(invalid("position", "", "expected a latitude and a longitude")),
    }
}

fn symbol(block: &kdl::KdlDocument) -> Result<Option<Symbol>, ConfigError> {
    let Some(n) = node(block, "symbol") else {
        return Ok(None);
    };
    match (n.get(0), n.get(1)) {
        (Some(table), Some(code)) => {
            Ok(Some(Symbol::new(symbol_char("symbol", table)?, symbol_char("symbol", code)?)))
        }
        _ => Err(invalid("symbol", "", "expected a table and a code")),
    }
}

fn objects(block: &kdl::KdlDocument) -> Result<Vec<AprsObject>, ConfigError> {
    let mut objects: Vec<AprsObject> = Vec::new();
    let empty = kdl::KdlDocument::new();
    for n in block.nodes().iter().filter(|n| n.name().value() == "object") {
        let given = n
            .get(0)
            .and_then(|v| v.as_string())
            .ok_or_else(|| invalid("object", "", "expected a name"))?;
        let name = crate::types::ObjectName::parse(given)
            .map_err(|e| invalid("object", given, e.to_string()))?;
        if objects.iter().any(|o| o.name == name) {
            return Err(invalid("object", given, "an object is named once"));
        }
        let d = n.children().unwrap_or(&empty);
        let missing = |key: &str| ConfigError::Missing(format!("aprs.object \"{given}\" {key}"));
        let interval = match duration(d, "interval")? {
            None => std::time::Duration::from_secs(1800),
            Some(interval) if interval.is_zero() => {
                return Err(invalid(
                    "object interval",
                    "0",
                    "an interval of zero never comes round: leave the object out to send none",
                ));
            }
            Some(interval) => interval,
        };
        objects.push(AprsObject {
            name,
            position: position(d)?.ok_or_else(|| missing("position"))?,
            symbol: symbol(d)?.ok_or_else(|| missing("symbol"))?,
            comment: text(d, "comment")?.unwrap_or_default(),
            interval,
        });
    }
    Ok(objects)
}

impl AprsConfig {
    fn parse(block: &kdl::KdlDocument) -> Result<Self, ConfigError> {
        let id = text(block, "id")?.ok_or_else(|| ConfigError::Missing("aprs.id".into()))?;
        let position = position(block)?;
        let beacon = match node(block, "beacon").and_then(|n| n.children()) {
            None => None,
            Some(d) => {
                if position.is_none() && node(block, "gps").is_none() {
                    return Err(ConfigError::Missing("aprs.position".into()));
                }
                let mut beacon = AprsBeacon::default();
                if let Some(interval) = duration(d, "interval")? {
                    if interval.is_zero() {
                        return Err(invalid(
                            "beacon interval",
                            "0",
                            "an interval of zero never comes round: leave the beacon block out to send no beacon",
                        ));
                    }
                    beacon.interval = interval;
                }
                if node(d, "path").is_some() {
                    beacon.path = positional_strings(d, "path")?;
                }
                if let Some(n) = node(d, "symbol") {
                    let table = n.get(0).map(|v| symbol_char("symbol", v)).transpose()?;
                    let code = n.get(1).map(|v| symbol_char("symbol", v)).transpose()?;
                    if let (Some(table), Some(code)) = (table, code) {
                        beacon.symbol = Symbol::new(table, code);
                    }
                }
                if let Some(phg) = text(d, "phg")? {
                    beacon.phg = phg;
                }
                if let Some(status) = text(d, "status")? {
                    beacon.status = status;
                }
                Some(beacon)
            }
        };
        let igate = match node(block, "igate").and_then(|n| n.children()) {
            None => None,
            Some(d) => {
                let (host, port) = peer(d, "aprs.igate")?;
                let passcode = match integer(d, "passcode")? {
                    None => None,
                    Some(code) => {
                        let code = u16::try_from(code).map_err(|_| {
                            invalid("passcode", code, "expected an integer from 0 to 32767")
                        })?;
                        let passcode = Passcode::new(code);
                        if !validate_passcode(&id, passcode) {
                            return Err(invalid(
                                "igate passcode",
                                code,
                                format!("not the passcode for {id}"),
                            ));
                        }
                        Some(passcode)
                    }
                };
                Some(AprsIgate {
                    host,
                    port,
                    passcode,
                    filter: text(d, "filter")?.unwrap_or_default(),
                    path: positional_strings(d, "path")?,
                })
            }
        };
        let mut digipeat = AprsDigipeat::default();
        if let Some(d) = node(block, "digipeat").and_then(|n| n.children()) {
            for n in d.nodes() {
                let name = n.name().value();
                let aliases = match name {
                    "trace" => &mut digipeat.trace,
                    "flood" => &mut digipeat.flood,
                    "alias" => {
                        let calls = strings_of(n, "digipeat alias")?;
                        if calls.is_empty() {
                            return Err(invalid(
                                "digipeat alias",
                                "",
                                "expected one or more callsigns",
                            ));
                        }
                        for call in calls {
                            let id = urf::types::station::Id::parse(&call).map_err(|_| {
                                invalid(
                                    "digipeat alias",
                                    &call,
                                    "expected a callsign such as RELAY or N7LEM-1",
                                )
                            })?;
                            digipeat.alias.push(id);
                        }
                        continue;
                    }
                    "cross" => {
                        let mut ports = strings_of(n, "digipeat cross")?.into_iter();
                        let from = ports.next().unwrap_or_default();
                        let to: Vec<String> = ports.collect();
                        if to.is_empty() {
                            return Err(invalid(
                                "digipeat cross",
                                &from,
                                "expected the port heard on and the ports to digipeat onto",
                            ));
                        }
                        if digipeat.cross.iter().any(|c| c.from == from) {
                            return Err(invalid(
                                "digipeat cross",
                                &from,
                                "a port has one cross entry",
                            ));
                        }
                        digipeat.cross.push(AprsCross { from, to });
                        continue;
                    }
                    _ => continue,
                };
                let call = n
                    .get(0)
                    .and_then(|v| v.as_string())
                    .ok_or_else(|| invalid(name, "", "expected an alias"))?
                    .to_ascii_uppercase();
                let hops = n
                    .get("hops")
                    .ok_or_else(|| ConfigError::Missing(format!("hops= on {name} \"{call}\"")))?;
                let hops =
                    hops.as_integer().and_then(|h| u8::try_from(h).ok()).ok_or_else(|| {
                        invalid(&format!("{name} hops"), hops, "expected an integer from 0 to 255")
                    })?;
                aliases.push(AprsPathAlias { call, hops });
            }
        }
        let max_stations = match integer(block, "max_stations")? {
            None => 5000,
            Some(n) => {
                usize::try_from(n).map_err(|_| invalid("max_stations", n, "expected a count"))?
            }
        };
        Ok(Self {
            id,
            dest: text(block, "dest")?.unwrap_or_else(|| "APBPQR".into()),
            ports: positional_strings(block, "ports")?,
            rx_only: boolean(block, "rx_only")?.unwrap_or(false),
            max_stations,
            position,
            beacon,
            igate,
            digipeat,
            objects: objects(block)?,
            weather: weather(block)?,
            gps: gps(block)?,
        })
    }
}

impl Daemon {
    pub fn parse(input: &str) -> Result<Self, ConfigError> {
        let doc: kdl::KdlDocument =
            input.parse().map_err(|e: kdl::KdlError| ConfigError::Kdl(e.to_string()))?;
        let daemon = node(&doc, "daemon")
            .and_then(|n| n.children())
            .ok_or_else(|| ConfigError::Missing("daemon".into()))?;
        let engine = service_address(daemon, "daemon")?;
        let serve = node(&doc, "serve")
            .and_then(|n| n.children())
            .ok_or_else(|| ConfigError::Missing("serve".into()))?;
        let (host, port) = peer(serve, "serve")?;
        let ip: std::net::IpAddr =
            host.parse().map_err(|_| invalid("serve.address", &host, "expected an IP address"))?;
        let aprs = node(&doc, "aprs")
            .and_then(|n| n.children())
            .ok_or_else(|| ConfigError::Missing("aprs".into()))?;
        Ok(Self {
            engine,
            serve: std::net::SocketAddr::new(ip, port),
            aprs: AprsConfig::parse(aprs)?,
        })
    }
}
