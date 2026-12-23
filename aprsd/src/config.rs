// SPDX-License-Identifier: ISC

//! APRS configuration types.

use urf::kdl::{
    Error, invalid, kdl_bool, kdl_duration, kdl_integer, kdl_node, kdl_position, kdl_str,
    kdl_strings, required, string_of, tcp_address,
};
use urf::listen::Listen;
use urf::types::aprs::Symbol;
use urf::types::geo::Position;
use urf::types::station;
use urf::wire::ax25::Path;

/// Compute APRS-IS passcode from a callsign.
///
/// Algorithm: XOR of pairs of bytes from the uppercase base callsign (no SSID).
pub fn compute_passcode(call: &str) -> Passcode {
    let base = call.split('-').next().unwrap_or(call).to_uppercase();
    let bytes = base.as_bytes();
    let mut hash: u16 = 0x73E2;

    let mut i = 0;
    while i < bytes.len() {
        hash ^= u16::from(bytes[i]) << 8;
        if i + 1 < bytes.len() {
            hash ^= u16::from(bytes[i + 1]);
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
    /// Interval between beacons when speed >= fast_speed (seconds).
    pub fast_rate: u32,
    /// Speed threshold for fast_rate (knots).
    pub fast_speed: f64,
    /// Interval between beacons when speed <= slow_speed (seconds).
    pub slow_rate: u32,
    /// Speed threshold for slow_rate (knots).
    pub slow_speed: f64,
    /// Heading change needed to trigger a beacon, before the part that
    /// depends on speed is added (degrees).
    pub turn_min: f64,
    /// Turn slope factor: turn_threshold = turn_min + turn_slope / speed.
    pub turn_slope: f64,
    /// Minimum time from the previous beacon to one triggered by a turn
    /// (seconds).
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

mod schema;
mod summary;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kz2x_is_a_configuration() {
        let daemon =
            Daemon::parse(include_str!("../../docs/stationd/stations/kz2x/aprsd.kdl")).unwrap();
        assert_eq!(daemon.packetd, urf::dial::Address::Unix("/run/packetd/sessions.sock".into()));
        assert_eq!(daemon.serve, Listen::Unix("/run/aprsd/aprs.sock".into()));
        let aprs = daemon.aprs;
        assert_eq!(
            (aprs.id.as_str(), aprs.ports),
            ("KZ2X-5", vec![urf::types::port::Name::parse("vhf1").unwrap()])
        );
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

    fn refused(mismatch: &str) -> Error {
        Error::Schema(urf::kdl::schema::Mismatches(vec![mismatch.to_owned()]))
    }

    fn aprs(block: &str) -> Result<AprsConfig, Error> {
        Daemon::parse(&format!(
            "daemon {{ address unix \"/run/packetd/sessions.sock\" }}\n\
             serve {{ address unix \"/run/aprsd/aprs.sock\" }}\n\
             aprs {{\n    id \"N7LEM-9\"\n{block}\n}}\n"
        ))
        .map(|daemon| daemon.aprs)
    }

    #[test]
    fn a_digipeat_block_is_refused_as_packetds() {
        assert_eq!(
            aprs(r#"digipeat { trace "WIDE" hops=7 }"#).unwrap_err().to_string(),
            "configuration does not match the schema:\n  line 5: unknown key \"digipeat\" in aprs \
             (digipeating is packetd's; name the aliases on its port with digipeat-trace and \
             digipeat-flood)"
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
    fn a_port_that_is_no_port_name_is_refused() {
        assert_eq!(
            aprs(r#"ports "vhf" "2 m""#),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "ports".into(),
                value: "2 m".into(),
                reason: "a port name has a character outside A-Z, a-z, 0-9, - and _: ' '".into(),
            }))
        );
    }

    #[test]
    fn a_path_that_is_not_station_ids_or_is_over_eight_hops_is_refused() {
        assert_eq!(
            aprs(r#"position 47.6 -122.3; beacon { path "WIDE1-1" "WIDE2-99" }"#),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "beacon path".into(),
                value: "WIDE2-99".into(),
                reason: "SSID out of range (0-15): 99".into(),
            }))
        );
        assert_eq!(
            aprs(
                r#"igate {
                    address tcp "noam.aprs2.net" 14580
                    path "A1" "A2" "A3" "A4" "A5" "A6" "A7" "A8" "A9"
                }"#
            ),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "igate path".into(),
                value: "A1 A2 A3 A4 A5 A6 A7 A8 A9".into(),
                reason: "expected at most 8 digipeaters".into(),
            }))
        );
    }

    #[test]
    fn a_symbol_that_is_not_one_is_refused() {
        assert_eq!(
            aprs(r#"object "LEMFEST" { position 47.6 -122.3; symbol "a" "E" }"#),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "symbol".into(),
                value: "aE".into(),
                reason: "symbol table 97 is not /, \\, 0-9 or A-Z".into(),
            }))
        );
        assert_eq!(
            aprs(r#"position 47.6 -122.3; beacon { symbol "/" " " }"#),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "symbol".into(),
                value: "/ ".into(),
                reason: "symbol code 32 is not printable ASCII".into(),
            }))
        );
    }

    #[test]
    fn a_bad_object_is_refused() {
        let body = r#"position 47.6 -122.3; symbol "/" "E""#;
        assert_eq!(
            aprs(&format!(r#"object "TOOLONGNAME" {{ {body} }}"#)),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "object".into(),
                value: "TOOLONGNAME".into(),
                reason: "expected a name of 1 to 9 printable characters".into(),
            }))
        );
        assert_eq!(
            aprs(r#"object "LEMFEST" { symbol "/" "E" }"#),
            Err(Error::Missing("aprs.object \"LEMFEST\" position".into()))
        );
        assert_eq!(
            aprs(r#"object "LEMFEST" { position 47.6 -122.3 }"#),
            Err(Error::Missing("aprs.object \"LEMFEST\" symbol".into()))
        );
        assert_eq!(
            aprs(&format!(r#"object "LEMFEST" {{ {body}; interval 0 }}"#)),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "object interval".into(),
                value: "0".into(),
                reason: "an interval of zero never comes round: leave the object out to send none"
                    .into(),
            }))
        );
        assert_eq!(
            aprs(&format!(r#"object "LEMFEST" {{ {body} }}; object "LEMFEST" {{ {body} }}"#)),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "object".into(),
                value: "LEMFEST".into(),
                reason: "an object is named once".into(),
            }))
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
            aprs(r#"weather { address url "http://wx.example.net:50071"; interval "10m" }"#)
                .map(|a| a.weather),
            Ok(Some(AprsWeather {
                address: "http://wx.example.net:50071".parse().unwrap(),
                interval: std::time::Duration::from_secs(600),
            }))
        );
        assert_eq!(
            aprs(r#"weather { address unix "/run/weather.sock" }"#).map(|a| a.weather),
            Ok(Some(AprsWeather {
                address: urf::dial::Address::Unix("/run/weather.sock".into()),
                interval: std::time::Duration::from_secs(1800),
            }))
        );
        assert_eq!(aprs("").map(|a| a.weather), Ok(None));
    }

    #[test]
    fn a_weather_block_with_no_server_is_refused() {
        assert_eq!(
            aprs(r#"weather { interval "10m" }"#),
            Err(Error::Missing("aprs.weather.address".into()))
        );
        assert_eq!(aprs("weather"), Err(refused("line 5: \"weather\" in aprs takes a block")));
        assert_eq!(
            aprs(r#"weather { address tcp "127.0.0.1" 50071 }"#),
            Err(refused(
                "line 5: unknown address kind \"tcp\" in aprs > weather; a weather address is unix \
                 or url"
            ))
        );
        assert_eq!(
            aprs(r#"weather { address unix "/run/weather.sock"; interval 0 }"#),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "weather interval".into(),
                value: "0".into(),
                reason: "an interval of zero never comes round: leave the weather block out to send no weather"
                    .into(),
            }))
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
        assert_eq!(aprs("gps"), Err(refused("line 5: \"gps\" in aprs takes a block")));
        assert_eq!(
            aprs(r#"gps { address tcp "127.0.0.1" 2947; fast_rate 0 }"#),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "gps fast_rate".into(),
                value: "0".into(),
                reason: "expected a rate above zero".into(),
            }))
        );
        assert_eq!(
            aprs(r#"gps { address tcp "127.0.0.1" 2947; slow_speed 60; fast_speed 60 }"#),
            Err(Error::Invalid(urf::kdl::Invalid {
                key: "gps slow_speed".into(),
                value: "60".into(),
                reason: "expected less than fast_speed".into(),
            }))
        );
    }

    #[test]
    fn a_beacon_needs_a_position_or_a_gps_feed() {
        assert_eq!(aprs("beacon {}"), Err(Error::Missing("aprs.position".into())));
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
        let c = AprsConfig::default();
        assert_eq!(c.max_stations, 5000);
        assert!(c.beacon.is_none());
        assert_eq!(c.dest, "APBPQR");
    }
}

/// The `aprs` block of the configuration file.
#[derive(Debug, Clone, PartialEq)]
pub struct AprsConfig {
    /// The station ID to transmit as, with its SSID.
    pub id: String,
    /// The destination address (tocall) of transmitted packets.
    pub dest: String,
    /// The ports to receive and transmit on.  If empty, every port
    /// packetd offers is used.
    pub ports: Vec<urf::types::port::Name>,
    pub rx_only: bool,
    pub max_stations: usize,
    /// The station's configured position.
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
    pub address: urf::dial::Address,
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
    pub path: Path,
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
        let wide = ["WIDE1-1", "WIDE2-1"]
            .map(|hop| station::Id::parse(hop).expect("WIDE1-1 and WIDE2-1 are station IDs"));
        Self {
            interval: std::time::Duration::from_secs(1800),
            path: Path::new(wide.to_vec()).expect("a path holds two hops"),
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
    /// If `None`, the APRS-IS connection is receive-only.
    pub passcode: Option<Passcode>,
    pub filter: String,
    /// The path for packets gated to RF.
    pub path: Path,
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

/// The configuration file: the address of packetd, the address on which
/// aprsd serves ubbnode, and the `aprs` block.
///
/// ```kdl
/// daemon {
///     address unix "/run/packetd/sessions.sock"
/// }
/// serve {
///     address unix "/run/aprsd/aprs.sock"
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
    /// The address of packetd's session interface, a Unix socket or a URL.
    pub packetd: urf::dial::Address,
    /// The address on which ubbnode reaches this daemon.
    pub serve: Listen,
    pub aprs: AprsConfig,
}

fn peer(block: &kdl::KdlDocument, label: &str) -> Result<(String, u16), Error> {
    let address = urf::kdl::nodes_named(block, "address")
        .find(|n| n.get(0).and_then(|v| v.as_string()) == Some("tcp"))
        .ok_or_else(|| Error::Missing(format!("{label}.address")))?;
    Ok(tcp_address(address, "address tcp")?)
}

fn service_address(block: &kdl::KdlDocument, label: &str) -> Result<urf::dial::Address, Error> {
    let key = format!("{label}.address");
    required(urf::kdl::service_address_in(block, &key)?, &key)
}

fn listen_address(block: &kdl::KdlDocument, label: &str) -> Result<Listen, Error> {
    let key = format!("{label}.address");
    let address = required(kdl_node(block, "address"), &key)?;
    if let (Some("unix"), Some(path)) =
        (address.get(0).and_then(|kind| kind.as_string()), address.get(1))
    {
        return Ok(Listen::Unix(string_of(&key, path)?.into()));
    }
    let (host, port) = tcp_address(address, "address tcp")?;
    let ip: std::net::IpAddr =
        host.parse().map_err(|_| invalid(&key, &host, "expected an IP address"))?;
    Ok(Listen::Tcp(std::net::SocketAddr::new(ip, port)))
}

fn gps(block: &kdl::KdlDocument) -> Result<Option<AprsGps>, Error> {
    let Some(n) = kdl_node(block, "gps") else {
        return Ok(None);
    };
    let empty = kdl::KdlDocument::new();
    let d = n.children().unwrap_or(&empty);
    let (host, port) = peer(d, "aprs.gps")?;
    let mut smart = SmartBeaconConfig::default();
    let rate = |key: &str, rate: &mut u32| -> Result<(), Error> {
        if let Some(every) = kdl_duration(d, key)? {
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
    let number = |key: &str, value: &mut f64| -> Result<(), Error> {
        if let Some(n) = kdl_node(d, key) {
            let key = format!("gps {key}");
            let given = n.get(0).ok_or_else(|| invalid(&key, "", "expected a number"))?;
            *value = Some(urf::kdl::number_of(&key, given)?)
                .filter(|v| *v >= 0.0)
                .ok_or_else(|| invalid(&key, given, "expected a number"))?;
        }
        Ok(())
    };
    number("fast_speed", &mut smart.fast_speed)?;
    number("slow_speed", &mut smart.slow_speed)?;
    number("turn_min", &mut smart.turn_min)?;
    number("turn_slope", &mut smart.turn_slope)?;
    if smart.slow_speed >= smart.fast_speed {
        return Err(
            invalid("gps slow_speed", smart.slow_speed, "expected less than fast_speed").into()
        );
    }
    Ok(Some(AprsGps { host, port, smart }))
}

fn weather(block: &kdl::KdlDocument) -> Result<Option<AprsWeather>, Error> {
    let Some(n) = kdl_node(block, "weather") else {
        return Ok(None);
    };
    let empty = kdl::KdlDocument::new();
    let d = n.children().unwrap_or(&empty);
    let address = service_address(d, "aprs.weather")?;
    let interval = match kdl_duration(d, "interval")? {
        None => std::time::Duration::from_secs(1800),
        Some(interval) if interval.is_zero() => {
            return Err(invalid(
                "weather interval",
                "0",
                "an interval of zero never comes round: leave the weather block out to send no weather",
            ).into());
        }
        Some(interval) => interval,
    };
    Ok(Some(AprsWeather { address, interval }))
}

fn port_names(block: &kdl::KdlDocument) -> Result<Vec<urf::types::port::Name>, Error> {
    let names = kdl_strings(block, "ports")?;
    let parsed = names.iter().map(|name| {
        urf::types::port::Name::parse(name).map_err(|e| invalid("ports", name, e.to_string()))
    });
    Ok(parsed.collect::<Result<_, _>>()?)
}

fn path(block: &kdl::KdlDocument, key: &str) -> Result<Path, Error> {
    let given = kdl_strings(block, "path")?;
    let hops = given
        .iter()
        .map(|hop| station::Id::parse(hop).map_err(|e| invalid(key, hop, e.to_string())))
        .collect::<Result<Vec<_>, _>>()?;
    let too_long = |_| invalid(key, given.join(" "), "expected at most 8 digipeaters");
    Ok(Path::new(hops).map_err(too_long)?)
}

fn symbol_char(key: &str, value: &kdl::KdlValue) -> Result<u8, Error> {
    let text = value.as_string().ok_or_else(|| invalid(key, value, "expected a string"))?;
    match text.as_bytes() {
        [one] => Ok(*one),
        _ => Err(invalid(key, text, "expected one character").into()),
    }
}

fn symbol_of(table: u8, code: u8) -> Result<Symbol, urf::kdl::Invalid> {
    Symbol::try_from([table, code]).map_err(|fault| {
        invalid("symbol", format!("{}{}", table as char, code as char), fault.to_string())
    })
}

fn symbol(block: &kdl::KdlDocument) -> Result<Option<Symbol>, Error> {
    let Some(n) = kdl_node(block, "symbol") else {
        return Ok(None);
    };
    match (n.get(0), n.get(1)) {
        (Some(table), Some(code)) => {
            Ok(Some(symbol_of(symbol_char("symbol", table)?, symbol_char("symbol", code)?)?))
        }
        _ => Err(invalid("symbol", "", "expected a table and a code").into()),
    }
}

fn objects(block: &kdl::KdlDocument) -> Result<Vec<AprsObject>, Error> {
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
            return Err(invalid("object", given, "an object is named once").into());
        }
        let d = n.children().unwrap_or(&empty);
        let missing = |key: &str| Error::Missing(format!("aprs.object \"{given}\" {key}"));
        let interval = match kdl_duration(d, "interval")? {
            None => std::time::Duration::from_secs(1800),
            Some(interval) if interval.is_zero() => {
                return Err(invalid(
                    "object interval",
                    "0",
                    "an interval of zero never comes round: leave the object out to send none",
                )
                .into());
            }
            Some(interval) => interval,
        };
        objects.push(AprsObject {
            name,
            position: kdl_position(d, "position")?.ok_or_else(|| missing("position"))?,
            symbol: symbol(d)?.ok_or_else(|| missing("symbol"))?,
            comment: kdl_str(d, "comment")?.unwrap_or_default(),
            interval,
        });
    }
    Ok(objects)
}

impl AprsConfig {
    fn parse(block: &kdl::KdlDocument) -> Result<Self, Error> {
        let id = kdl_str(block, "id")?.ok_or_else(|| Error::Missing("aprs.id".into()))?;
        let position = kdl_position(block, "position")?;
        let beacon = match kdl_node(block, "beacon").and_then(|n| n.children()) {
            None => None,
            Some(d) => {
                if position.is_none() && kdl_node(block, "gps").is_none() {
                    return Err(Error::Missing("aprs.position".into()));
                }
                let mut beacon = AprsBeacon::default();
                if let Some(interval) = kdl_duration(d, "interval")? {
                    if interval.is_zero() {
                        return Err(invalid(
                            "beacon interval",
                            "0",
                            "an interval of zero never comes round: leave the beacon block out to send no beacon",
                        ).into());
                    }
                    beacon.interval = interval;
                }
                if kdl_node(d, "path").is_some() {
                    beacon.path = path(d, "beacon path")?;
                }
                if let Some(symbol) = symbol(d)? {
                    beacon.symbol = symbol;
                }
                if let Some(phg) = kdl_str(d, "phg")? {
                    beacon.phg = phg;
                }
                if let Some(status) = kdl_str(d, "status")? {
                    beacon.status = status;
                }
                Some(beacon)
            }
        };
        let igate = match kdl_node(block, "igate").and_then(|n| n.children()) {
            None => None,
            Some(d) => {
                let (host, port) = peer(d, "aprs.igate")?;
                let passcode = match kdl_integer(d, "passcode")? {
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
                            )
                            .into());
                        }
                        Some(passcode)
                    }
                };
                Some(AprsIgate {
                    host,
                    port,
                    passcode,
                    filter: kdl_str(d, "filter")?.unwrap_or_default(),
                    path: path(d, "igate path")?,
                })
            }
        };
        let max_stations = match kdl_integer(block, "max_stations")? {
            None => 5000,
            Some(n) => {
                usize::try_from(n).map_err(|_| invalid("max_stations", n, "expected a count"))?
            }
        };
        Ok(Self {
            id,
            dest: kdl_str(block, "dest")?.unwrap_or_else(|| "APBPQR".into()),
            ports: port_names(block)?,
            rx_only: kdl_bool(block, "rx_only")?.unwrap_or(false),
            max_stations,
            position,
            beacon,
            igate,
            objects: objects(block)?,
            weather: weather(block)?,
            gps: gps(block)?,
            killed_objects: kdl_str(block, "killed_objects")?.map(std::path::PathBuf::from),
        })
    }
}

impl Daemon {
    pub fn parse(input: &str) -> Result<Self, Error> {
        let doc = schema::audited(input)?;
        let daemon = kdl_node(&doc, "daemon")
            .and_then(|n| n.children())
            .ok_or_else(|| Error::Missing("daemon".into()))?;
        let packetd = service_address(daemon, "daemon")?;
        let serve = kdl_node(&doc, "serve")
            .and_then(|n| n.children())
            .ok_or_else(|| Error::Missing("serve".into()))?;
        let aprs = kdl_node(&doc, "aprs")
            .and_then(|n| n.children())
            .ok_or_else(|| Error::Missing("aprs".into()))?;
        Ok(Self { packetd, serve: listen_address(serve, "serve")?, aprs: AprsConfig::parse(aprs)? })
    }
}
