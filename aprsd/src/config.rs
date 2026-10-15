// SPDX-License-Identifier: ISC

//! APRS configuration types.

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
    /// Maximum stations in the database.
    pub max_stations: usize,
    pub objects: Vec<AprsObject>,
    pub position: Option<Position>,
    pub weather: Option<std::time::Duration>,
    pub smart: Option<SmartBeaconConfig>,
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
            max_stations: 5000,
            objects: Vec::new(),
            position: None,
            weather: None,
            smart: None,
        }
    }
}

pub use urf::types::aprs::Symbol;
pub use urf::types::geo::Position;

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

/// Smart beaconing configuration.
///
/// Adjusts beacon rate based on speed and heading changes, as described
/// in the HamHUD smart beaconing spec.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartBeaconConfig {
    /// Beacon rate when speed >= fast_speed (seconds).
    pub fast_rate: u32,
    /// Speed threshold for fast_rate (knots).
    pub fast_speed: f64,
    /// Beacon rate when speed <= slow_speed (seconds).
    pub slow_rate: u32,
    /// Speed threshold for slow_rate (knots).
    pub slow_speed: f64,
    /// Minimum heading change to trigger an immediate beacon (degrees).
    pub turn_min: f64,
    /// Turn slope factor: turn_threshold = turn_min + turn_slope / speed.
    pub turn_slope: f64,
    /// Minimum time between turn-triggered beacons (seconds).
    pub turn_time: u32,
}

impl Default for SmartBeaconConfig {
    fn default() -> Self {
        Self {
            fast_rate: 60,
            fast_speed: 60.0,
            slow_rate: 1800,
            slow_speed: 2.0,
            turn_min: 20.0,
            turn_slope: 240.0,
            turn_time: 15,
        }
    }
}

mod summary;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kz2x_is_a_configuration() {
        let daemon =
            Daemon::parse(include_str!("../../docs/sessiond/stations/kz2x/aprsd.kdl")).unwrap();
        assert_eq!(daemon.engine, "unix:/run/packetd/sessions.sock");
        assert_eq!(daemon.serve, std::net::SocketAddr::from(([127, 0, 0, 1], 60053)));
        let aprs = daemon.aprs;
        assert_eq!((aprs.id.as_str(), aprs.ports), ("KZ2X-5", vec!["vhf1".to_owned()]));
        let beacon = aprs.beacon.unwrap();
        assert_eq!(
            (beacon.interval, beacon.status.as_str()),
            (std::time::Duration::from_secs(600), "Cambridge MA USA")
        );
        let igate = aprs.igate.unwrap();
        assert_eq!((igate.host.as_str(), igate.port), ("noam.aprs2.net", 14580));
    }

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
            "daemon {{ address unix \"/run/packetd/sessions.sock\" }}\n\
             serve {{ address tcp \"127.0.0.1\" 60053 }}\n\
             aprs {{\n    id \"N7LEM-9\"\n{block}\n}}\n"
        ))
        .map(|daemon| daemon.aprs)
    }

    #[test]
    fn a_digipeat_block_is_refused_as_packetds() {
        let refused = aprs(r#"digipeat { trace "WIDE" hops=7 }"#);
        assert_eq!(refused, Err(ConfigError::Digipeat));
        assert_eq!(
            refused.unwrap_err().to_string(),
            "aprs.digipeat: digipeating is packetd's; name the aliases on its port with \
             digipeat-trace and digipeat-flood"
        );
    }

    #[test]
    fn killed_objects_are_kept_in_the_file_named() {
        assert_eq!(
            aprs(r#"killed_objects "/var/lib/aprsd/killed""#).unwrap().killed_objects,
            Some(std::path::PathBuf::from("/var/lib/aprsd/killed"))
        );
        assert_eq!(aprs("").unwrap().killed_objects, None);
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
                    symbol: Symbol::try_from(*b"/E").unwrap(),
                    comment: "Hamfest".into(),
                    interval: std::time::Duration::from_secs(600),
                },
                AprsObject {
                    name: crate::types::ObjectName::parse("W1AW net").unwrap(),
                    position: Position::new(41.7, -72.7),
                    symbol: Symbol::try_from(*b"\\n").unwrap(),
                    comment: String::new(),
                    interval: std::time::Duration::from_secs(1800),
                },
            ]
        );
    }

    #[test]
    fn a_symbol_that_is_not_one_is_refused() {
        assert_eq!(
            aprs(r#"object "LEMFEST" { position 47.6 -122.3; symbol "a" "E" }"#),
            Err(ConfigError::Invalid {
                key: "symbol".into(),
                value: "aE".into(),
                reason: "symbol table 97 is not /, \\, 0-9 or A-Z".into(),
            })
        );
        assert_eq!(
            aprs(r#"position 47.6 -122.3; beacon { symbol "/" " " }"#),
            Err(ConfigError::Invalid {
                key: "symbol".into(),
                value: "/ ".into(),
                reason: "symbol code 32 is not printable ASCII".into(),
            })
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
                smart: SmartBeaconConfig::default(),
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
                smart: SmartBeaconConfig {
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
            (aprs.id.as_str(), aprs.objects.len(), aprs.weather.is_some(), aprs.gps.is_some()),
            ("N7LEM-9", 1, true, true)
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
    pub objects: Vec<AprsObject>,
    pub weather: Option<AprsWeather>,
    pub gps: Option<AprsGps>,
    pub killed_objects: Option<std::path::PathBuf>,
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
            objects: Vec::new(),
            weather: None,
            gps: None,
            killed_objects: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AprsGps {
    pub host: String,
    pub port: u16,
    pub smart: SmartBeaconConfig,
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

const DIGI: Symbol = match Symbol::try_new(b'/', b'#') {
    Ok(symbol) => symbol,
    Err(_) => panic!("/# is the digipeater symbol"),
};

impl Default for AprsBeacon {
    fn default() -> Self {
        Self {
            interval: std::time::Duration::from_secs(1800),
            path: vec!["WIDE1-1".to_string(), "WIDE2-1".to_string()],
            symbol: DIGI,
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
/// serves ubbnode, and the `aprs` stanza.
///
/// ```kdl
/// daemon {
///     address unix "/run/packetd/sessions.sock"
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
    /// Where ubbnode reaches this daemon.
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
    #[error(
        "aprs.digipeat: digipeating is packetd's; name the aliases on its port with \
         digipeat-trace and digipeat-flood"
    )]
    Digipeat,
}

impl From<urf::kdl::Invalid> for ConfigError {
    fn from(invalid: urf::kdl::Invalid) -> Self {
        Self::Invalid { key: invalid.key, value: invalid.value, reason: invalid.reason }
    }
}

fn invalid(key: &str, value: impl std::fmt::Display, reason: impl Into<String>) -> ConfigError {
    urf::kdl::invalid(key, value, reason).into()
}

fn node<'a>(block: &'a kdl::KdlDocument, key: &str) -> Option<&'a kdl::KdlNode> {
    urf::kdl::kdl_node(block, key)
}

fn text(block: &kdl::KdlDocument, key: &str) -> Result<Option<String>, ConfigError> {
    Ok(urf::kdl::kdl_str(block, key)?)
}

fn positional_strings(block: &kdl::KdlDocument, key: &str) -> Result<Vec<String>, ConfigError> {
    node(block, key).map(|n| strings_of(n, key)).unwrap_or_else(|| Ok(Vec::new()))
}

fn strings_of(n: &kdl::KdlNode, key: &str) -> Result<Vec<String>, ConfigError> {
    n.entries()
        .iter()
        .filter(|e| e.name().is_none())
        .map(|e| Ok(urf::kdl::string_of(key, e.value())?))
        .collect()
}

fn integer(block: &kdl::KdlDocument, key: &str) -> Result<Option<i128>, ConfigError> {
    Ok(urf::kdl::kdl_integer(block, key)?)
}

fn boolean(block: &kdl::KdlDocument, key: &str) -> Result<Option<bool>, ConfigError> {
    Ok(urf::kdl::kdl_bool(block, key)?)
}

/// A duration as `"30m"`, `"24h"`, or a count of seconds.
fn duration(
    block: &kdl::KdlDocument,
    key: &str,
) -> Result<Option<std::time::Duration>, ConfigError> {
    Ok(urf::kdl::kdl_duration(block, key)?)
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
    Ok(urf::kdl::service_address(address, &key)?)
}

fn gps(block: &kdl::KdlDocument) -> Result<Option<AprsGps>, ConfigError> {
    let Some(n) = node(block, "gps") else {
        return Ok(None);
    };
    let empty = kdl::KdlDocument::new();
    let d = n.children().unwrap_or(&empty);
    let (host, port) = peer(d, "aprs.gps")?;
    let mut smart = SmartBeaconConfig::default();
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

fn symbol_of(table: u8, code: u8) -> Result<Symbol, ConfigError> {
    Symbol::try_from([table, code]).map_err(|fault| {
        invalid("symbol", format!("{}{}", table as char, code as char), fault.to_string())
    })
}

fn symbol(block: &kdl::KdlDocument) -> Result<Option<Symbol>, ConfigError> {
    let Some(n) = node(block, "symbol") else {
        return Ok(None);
    };
    match (n.get(0), n.get(1)) {
        (Some(table), Some(code)) => {
            symbol_of(symbol_char("symbol", table)?, symbol_char("symbol", code)?).map(Some)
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
                if let Some(symbol) = symbol(d)? {
                    beacon.symbol = symbol;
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
        if node(block, "digipeat").is_some() {
            return Err(ConfigError::Digipeat);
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
            objects: objects(block)?,
            weather: weather(block)?,
            gps: gps(block)?,
            killed_objects: text(block, "killed_objects")?.map(std::path::PathBuf::from),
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
