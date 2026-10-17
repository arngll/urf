// SPDX-License-Identifier: ISC

//! APRS weather report parsing.
//!
//! Positionless weather format: `_MMDDhhmm` followed by weather fields.
//! Weather fields can also appear in position report comments.
//! Field format: `cSSSsGGGtTTTrRRRpPPPhHHbBBBBB...`

use crate::error::Error;
use crate::types::WeatherReport;

/// Parse weather fields from a byte slice.
///
/// Weather data starts with wind direction (ccc) and speed (sss), followed by
/// optional fields identified by single-letter prefixes.
pub fn parse_weather_fields(data: &[u8]) -> Result<WeatherReport, Error> {
    let s = String::from_utf8_lossy(data);
    let mut report = WeatherReport::default();
    let mut pos = 0;
    let bytes = s.as_bytes();

    // First field: wind direction ccc (3 digits) or "..." for no data
    if bytes.len() >= pos + 3 {
        let wind_dir_str = &s[pos..pos + 3];
        if wind_dir_str != "..."
            && let Ok(v) = wind_dir_str.parse::<u16>()
        {
            report.wind_dir = Some(v);
        }
        pos += 3;
    }

    // Slash separator
    if pos < bytes.len() && bytes[pos] == b'/' {
        pos += 1;
    }

    // Wind speed sss (3 digits)
    if bytes.len() >= pos + 3 {
        let wind_spd_str = &s[pos..pos + 3];
        if wind_spd_str != "..."
            && let Ok(v) = wind_spd_str.parse::<u16>()
        {
            report.wind_speed = Some(v);
        }
        pos += 3;
    }

    // Remaining fields: single-letter prefix + value
    while pos < bytes.len() {
        let prefix = bytes[pos];
        pos += 1;

        match prefix {
            b'g' => {
                // Gust: 3 digits
                if let Some(v) = extract_digits(bytes, &mut pos, 3) {
                    report.wind_gust = Some(v as u16);
                }
            }
            b't' => {
                // Temperature: 3 chars (may be negative e.g. "-05")
                if bytes.len() >= pos + 3 {
                    let t_str = &s[pos..pos + 3];
                    if t_str != "..."
                        && let Ok(v) = t_str.parse::<i16>()
                    {
                        report.temperature = Some(v);
                    }
                    pos += 3;
                }
            }
            b'r' => {
                // Rain last hour: 3 digits (hundredths of inch)
                if let Some(v) = extract_digits(bytes, &mut pos, 3) {
                    report.rain_1h = Some(v as u16);
                }
            }
            b'p' => {
                // Rain last 24h: 3 digits
                if let Some(v) = extract_digits(bytes, &mut pos, 3) {
                    report.rain_24h = Some(v as u16);
                }
            }
            b'P' => {
                // Rain since midnight: 3 digits
                if let Some(v) = extract_digits(bytes, &mut pos, 3) {
                    report.rain_midnight = Some(v as u16);
                }
            }
            b'h' => {
                // Humidity: 2 digits (00 = 100%)
                if let Some(v) = extract_digits(bytes, &mut pos, 2) {
                    let hum = if v == 0 { 100 } else { v as u8 };
                    report.humidity = Some(hum);
                }
            }
            b'b' => {
                // Barometric pressure: 5 digits (tenths of mbar)
                if let Some(v) = extract_digits(bytes, &mut pos, 5) {
                    report.pressure = Some(v);
                }
            }
            b'L' => {
                // Luminosity 0-999
                if let Some(v) = extract_digits(bytes, &mut pos, 3) {
                    report.luminosity = Some(v as u16);
                }
            }
            b'l' => {
                // Luminosity 1000-1999 (l = L + 1000)
                if let Some(v) = extract_digits(bytes, &mut pos, 3) {
                    report.luminosity = Some(v as u16 + 1000);
                }
            }
            b's' => {
                // Snow: 3 digits (inches)
                if let Some(v) = extract_digits(bytes, &mut pos, 3) {
                    report.snow = Some(v as u16);
                }
            }
            b'#' => {
                // Raw rain counter: 3 digits
                if let Some(v) = extract_digits(bytes, &mut pos, 3) {
                    report.raw_rain = Some(v as u16);
                }
            }
            _ => {
                // Unknown field — skip to next known prefix
                // Try to skip digits
                while pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b'.') {
                    pos += 1;
                }
            }
        }
    }

    Ok(report)
}

fn extract_digits(bytes: &[u8], pos: &mut usize, count: usize) -> Option<u32> {
    if bytes.len() < *pos + count {
        *pos = bytes.len();
        return None;
    }
    let s = std::str::from_utf8(&bytes[*pos..*pos + count]).ok()?;
    *pos += count;
    // "..." or spaces means no data
    if s.contains('.') || s.contains(' ') {
        return None;
    }
    s.parse::<u32>().ok()
}

/// Parse positionless weather timestamp: `_MMDDhhmm` (9 bytes including `_`).
/// Returns the remaining data after the timestamp.
pub fn parse_weather_timestamp(data: &[u8]) -> Result<&[u8], Error> {
    if data.len() < 8 {
        return Err(Error::TooShort("weather timestamp"));
    }
    // MMDDhhmm — we skip the timestamp for now (8 bytes)
    Ok(&data[8..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_that_is_no_digits_is_skipped_whatever_its_bytes() {
        assert_eq!(
            parse_weather_fields(b"\xc3\xa9\xff/005g010t-05h+5b1+243").unwrap(),
            WeatherReport {
                wind_speed: Some(5),
                wind_gust: Some(10),
                temperature: Some(-5),
                ..WeatherReport::default()
            }
        );
    }

    #[test]
    fn test_parse_weather_complete() {
        let data = b"220/004g005t077r000p000P000h50b10243";
        let report = parse_weather_fields(data).unwrap();
        assert_eq!(report.wind_dir, Some(220));
        assert_eq!(report.wind_speed, Some(4));
        assert_eq!(report.wind_gust, Some(5));
        assert_eq!(report.temperature, Some(77));
        assert_eq!(report.rain_1h, Some(0));
        assert_eq!(report.rain_24h, Some(0));
        assert_eq!(report.rain_midnight, Some(0));
        assert_eq!(report.humidity, Some(50));
        assert_eq!(report.pressure, Some(10243));
    }

    #[test]
    fn test_parse_weather_partial() {
        let data = b"000/000t065h90";
        let report = parse_weather_fields(data).unwrap();
        assert_eq!(report.wind_dir, Some(0));
        assert_eq!(report.wind_speed, Some(0));
        assert_eq!(report.temperature, Some(65));
        assert_eq!(report.humidity, Some(90));
        assert!(report.rain_1h.is_none());
    }

    #[test]
    fn test_parse_weather_negative_temp() {
        let data = b"000/000t-05";
        let report = parse_weather_fields(data).unwrap();
        assert_eq!(report.temperature, Some(-5));
    }

    #[test]
    fn test_parse_weather_no_data() {
        let data = b".../...t...";
        let report = parse_weather_fields(data).unwrap();
        assert!(report.wind_dir.is_none());
        assert!(report.wind_speed.is_none());
        assert!(report.temperature.is_none());
    }

    #[test]
    fn test_parse_weather_humidity_100() {
        let data = b"000/000h00";
        let report = parse_weather_fields(data).unwrap();
        assert_eq!(report.humidity, Some(100));
    }

    #[test]
    fn test_parse_weather_luminosity() {
        let data = b"000/000L500";
        let report = parse_weather_fields(data).unwrap();
        assert_eq!(report.luminosity, Some(500));
    }

    #[test]
    fn test_parse_weather_timestamp() {
        let data = b"01151530220/004g005";
        let rest = parse_weather_timestamp(data).unwrap();
        assert_eq!(rest, b"220/004g005");
    }
}
