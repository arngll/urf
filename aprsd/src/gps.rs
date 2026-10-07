// SPDX-License-Identifier: ISC

//! GPS source integration for APRS position beaconing.
//!
//! Supports NMEA sentence parsing from gpsd, BlueNMEA, or serial GPS
//! receivers to provide live position data for APRS beacons.

#[derive(Debug, Clone, PartialEq)]
pub struct Fix {
    pub position: crate::types::Position,
    pub motion: Option<crate::types::CourseSpeed>,
}

pub fn fix(sentence: &str) -> Option<Fix> {
    let _ = sentence;
    None
}

/// GPS data source configuration.
#[derive(Debug, Clone, PartialEq)]
pub enum GpsSource {
    /// gpsd TCP connection.
    Gpsd { host: String, port: u16 },
    /// BlueNMEA (Android Bluetooth GPS) TCP connection.
    BlueNmea { host: String, port: u16 },
    /// Direct serial GPS receiver.
    Serial { device: String, baud: u32 },
}

/// A GPS fix with position and optional motion data.
#[derive(Debug, Clone, Default)]
pub struct GpsFix {
    /// Latitude in decimal degrees (negative = south).
    pub lat: f64,
    /// Longitude in decimal degrees (negative = west).
    pub lon: f64,
    /// Altitude in meters above sea level.
    pub altitude: Option<f64>,
    /// Speed in knots.
    pub speed: Option<f64>,
    /// Course/heading in degrees (0–360).
    pub course: Option<f64>,
    /// Whether the fix is valid.
    pub valid: bool,
}

/// GPS client state machine.
///
/// Processes NMEA sentences from any source and produces [`GpsFix`] updates.
/// This is a pure-logic component (no I/O) — the caller feeds raw bytes
/// from the GPS source and polls for fixes.
pub struct GpsClient {
    source: GpsSource,
    line_buf: Vec<u8>,
    last_fix: GpsFix,
}

impl GpsClient {
    pub fn new(source: GpsSource) -> Self {
        Self { source, line_buf: Vec::with_capacity(256), last_fix: GpsFix::default() }
    }

    /// Get the configured source.
    pub fn source(&self) -> &GpsSource {
        &self.source
    }

    /// Get the last known fix.
    pub fn last_fix(&self) -> &GpsFix {
        &self.last_fix
    }

    /// Feed raw bytes from the GPS source. Returns updated fix if a
    /// complete NMEA sentence was parsed successfully.
    pub fn feed(&mut self, data: &[u8]) -> Option<GpsFix> {
        self.line_buf.extend_from_slice(data);
        let mut result = None;
        for line in lines(&mut self.line_buf, b"\r\n") {
            let line = String::from_utf8_lossy(&line);
            if let Some(fix) = parse_nmea_sentence(&line, &mut self.last_fix) {
                result = Some(fix);
            }
        }
        result
    }
}

/// Parse a single NMEA sentence and update the fix.
///
/// Supports:
/// - `$GPRMC` / `$GNRMC` — Recommended Minimum (position, speed, course, validity)
/// - `$GPGGA` / `$GNGGA` — Fix data (position, altitude)
fn parse_nmea_sentence(line: &str, fix: &mut GpsFix) -> Option<GpsFix> {
    let line = line.trim();
    if !line.starts_with('$') {
        return None;
    }

    // Strip checksum if present
    let data = if let Some(star) = line.find('*') { &line[..star] } else { line };
    let fields: Vec<&str> = data.split(',').collect();
    if fields.is_empty() {
        return None;
    }

    let sentence_type = fields[0];
    match sentence_type {
        "$GPRMC" | "$GNRMC" => parse_rmc(&fields, fix),
        "$GPGGA" | "$GNGGA" => parse_gga(&fields, fix),
        _ => None,
    }
}

/// Parse $GPRMC sentence.
///
/// Fields: `$GPRMC,hhmmss.ss,A,ddmm.mmmm,N,dddmm.mmmm,W,knots,course,ddmmyy,...`
fn parse_rmc(fields: &[&str], fix: &mut GpsFix) -> Option<GpsFix> {
    if fields.len() < 10 {
        return None;
    }

    // Status: A=active/valid, V=void
    let status = fields[2];
    fix.valid = status == "A";
    if !fix.valid {
        return None;
    }

    // Latitude
    if let Some(lat) = parse_nmea_coord(fields[3], fields[4]) {
        fix.lat = lat;
    }

    // Longitude
    if let Some(lon) = parse_nmea_coord(fields[5], fields[6]) {
        fix.lon = lon;
    }

    // Speed (knots)
    if let Ok(spd) = fields[7].parse::<f64>() {
        fix.speed = Some(spd);
    }

    // Course
    if let Ok(crs) = fields[8].parse::<f64>() {
        fix.course = Some(crs);
    }

    Some(fix.clone())
}

/// Parse $GPGGA sentence.
///
/// Fields: `$GPGGA,hhmmss.ss,ddmm.mmmm,N,dddmm.mmmm,W,quality,sats,hdop,alt,M,...`
fn parse_gga(fields: &[&str], fix: &mut GpsFix) -> Option<GpsFix> {
    if fields.len() < 10 {
        return None;
    }

    // Fix quality: 0=invalid, 1=GPS, 2=DGPS, etc.
    let quality: u8 = fields[6].parse().unwrap_or(0);
    if quality == 0 {
        return None;
    }
    fix.valid = true;

    // Latitude
    if let Some(lat) = parse_nmea_coord(fields[2], fields[3]) {
        fix.lat = lat;
    }

    // Longitude
    if let Some(lon) = parse_nmea_coord(fields[4], fields[5]) {
        fix.lon = lon;
    }

    // Altitude (meters)
    if let Ok(alt) = fields[9].parse::<f64>() {
        fix.altitude = Some(alt);
    }

    Some(fix.clone())
}

/// Parse an NMEA coordinate field (ddmm.mmmm + N/S/E/W hemisphere).
fn parse_nmea_coord(coord: &str, hemisphere: &str) -> Option<f64> {
    if coord.is_empty() || hemisphere.is_empty() {
        return None;
    }

    let dot_pos = coord.find('.')?;
    if dot_pos < 3 {
        return None;
    }

    // The degrees portion is everything before the last 2 digits before the dot
    let deg_end = dot_pos - 2;
    let degrees: f64 = coord[..deg_end].parse().ok()?;
    let minutes: f64 = coord[deg_end..].parse().ok()?;

    let mut decimal = degrees + minutes / 60.0;

    match hemisphere {
        "S" | "W" => decimal = -decimal,
        "N" | "E" => {}
        _ => return None,
    }

    Some(decimal)
}

/// The complete lines in `held`, taken out of it, without their line
/// ends; what follows the last line end stays for the rest of its line.
fn lines(held: &mut Vec<u8>, ends: &[u8]) -> Vec<Vec<u8>> {
    let mut whole = Vec::new();
    while let Some(end) = held.iter().position(|b| ends.contains(b)) {
        let line: Vec<u8> = held.drain(..=end).collect();
        let line = line[..end].to_vec();
        if !line.is_empty() {
            whole.push(line);
        }
    }
    whole
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(sentence: &str) -> Option<(String, Option<(u16, f64)>)> {
        fix(sentence).map(|fix| {
            (
                format!("{:.4} {:.4}", fix.position.lat, fix.position.lon),
                fix.motion.map(|m| (m.course, (m.speed * 10.0).round() / 10.0)),
            )
        })
    }

    #[test]
    #[ignore = "uaprsd-abe: a fix is read from NMEA RMC and GGA sentences"]
    fn a_fix_is_read_from_rmc_and_gga() {
        assert_eq!(
            seen("$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A"),
            Some(("48.1173 11.5167".into(), Some((84, 22.4))))
        );
        assert_eq!(
            seen("$GNRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,,,A*62"),
            Some(("48.1173 11.5167".into(), Some((84, 22.4))))
        );
        assert_eq!(
            seen("$GPRMC,123520,A,4736.000,N,12218.000,W,000.0,,150127,,,A*45"),
            Some(("47.6000 -122.3000".into(), None)),
            "no course is no motion"
        );
        assert_eq!(
            seen("$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,47.0,M,,*4F"),
            Some(("48.1173 11.5167".into(), None))
        );
    }

    #[test]
    #[ignore = "uaprsd-abe: a sentence with no fix, or that is not a sentence, is no fix"]
    fn no_fix_is_read_from_a_void_or_broken_sentence() {
        for sentence in [
            "$GPRMC,123519,V,,,,,,,230394,,,N*51",
            "$GPGGA,123519,,,,,0,00,,,M,,M,,*6B",
            "$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6B",
            "$GPGSV,3,1,11,03,03,111,00,04,15,270,00,06,01,010,00,13,06,292,00*74",
            "garbage",
            "",
        ] {
            assert_eq!(seen(sentence), None, "{sentence}");
        }
    }

    #[test]
    fn parse_rmc_valid() {
        let line = "$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A";
        let mut fix = GpsFix::default();
        let result = parse_nmea_sentence(line, &mut fix).unwrap();
        assert!(result.valid);
        assert!((result.lat - 48.1173).abs() < 0.001);
        assert!((result.lon - 11.5166).abs() < 0.001);
        assert!((result.speed.unwrap() - 22.4).abs() < 0.01);
        assert!((result.course.unwrap() - 84.4).abs() < 0.01);
    }

    #[test]
    fn parse_rmc_void() {
        let line = "$GPRMC,123519,V,,,,,,,230394,,,N*63";
        let mut fix = GpsFix::default();
        let result = parse_nmea_sentence(line, &mut fix);
        assert!(result.is_none());
    }

    #[test]
    fn parse_gga_valid() {
        let line = "$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,47.0,M,,*47";
        let mut fix = GpsFix::default();
        let result = parse_nmea_sentence(line, &mut fix).unwrap();
        assert!(result.valid);
        assert!((result.lat - 48.1173).abs() < 0.001);
        assert!((result.lon - 11.5166).abs() < 0.001);
        assert!((result.altitude.unwrap() - 545.4).abs() < 0.01);
    }

    #[test]
    fn parse_gga_no_fix() {
        let line = "$GPGGA,123519,,,,,0,00,,,M,,M,,*5C";
        let mut fix = GpsFix::default();
        let result = parse_nmea_sentence(line, &mut fix);
        assert!(result.is_none());
    }

    #[test]
    fn parse_gnrmc() {
        // GLONASS/GPS combined receiver
        let line = "$GNRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,,,A*4F";
        let mut fix = GpsFix::default();
        let result = parse_nmea_sentence(line, &mut fix).unwrap();
        assert!(result.valid);
    }

    #[test]
    fn parse_coord_south_west() {
        let lat = parse_nmea_coord("3351.600", "S").unwrap();
        assert!((lat - (-33.86)).abs() < 0.001);

        let lon = parse_nmea_coord("15112.600", "W").unwrap();
        assert!((lon - (-151.21)).abs() < 0.001);
    }

    #[test]
    fn gps_client_feed() {
        let source = GpsSource::Gpsd { host: "localhost".into(), port: 2947 };
        let mut client = GpsClient::new(source);

        // Feed a complete RMC sentence
        let data = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let fix = client.feed(data).unwrap();
        assert!(fix.valid);
        assert!((fix.lat - 48.1173).abs() < 0.001);

        // Last fix should be updated
        assert!(client.last_fix().valid);
    }

    #[test]
    fn gps_client_partial_lines() {
        let source = GpsSource::Serial { device: "/dev/ttyUSB0".into(), baud: 9600 };
        let mut client = GpsClient::new(source);

        // Feed partial data
        assert!(client.feed(b"$GPRMC,12351").is_none());
        // Complete the sentence
        let fix = client.feed(b"9,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n");
        assert!(fix.is_some());
    }

    #[test]
    fn gps_client_invalid_sentence() {
        let source = GpsSource::Gpsd { host: "localhost".into(), port: 2947 };
        let mut client = GpsClient::new(source);
        // Not an NMEA sentence
        assert!(client.feed(b"garbage data\r\n").is_none());
    }
}
