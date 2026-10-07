// SPDX-License-Identifier: ISC

//! APRS weather report formatting.
//!
//! Converts [`WeatherReport`] data into APRS weather packet strings
//! for beaconing and IS upload.

use crate::parse::position::encode_uncompressed;
use crate::types::{Position, Symbol, WeatherReport};

const MPH_PER_M_S: f64 = 2.236_936;

pub fn report_of(report: &weather_api::Report) -> WeatherReport {
    let mph = |m_s: f64| (m_s * MPH_PER_M_S).round() as u16;
    let hundredths_inch = |mm: f64| (mm / 0.254).round() as u16;
    WeatherReport {
        wind_dir: report.wind_direction_deg.map(|deg| deg.round().rem_euclid(360.0) as u16),
        wind_speed: report.wind_speed_m_s.map(mph),
        wind_gust: report.wind_gust_m_s.map(mph),
        temperature: report.temperature_c.map(|c| (c * 9.0 / 5.0 + 32.0).round() as i16),
        rain_1h: report.rain_last_hour_mm.map(hundredths_inch),
        rain_24h: report.rain_last_24h_mm.map(hundredths_inch),
        rain_midnight: report.rain_since_midnight_mm.map(hundredths_inch),
        humidity: report.humidity_percent.map(|h| h.round().clamp(0.0, 100.0) as u8),
        pressure: report.pressure_hpa.map(|hpa| (hpa * 10.0).round() as u32),
        luminosity: report.luminosity_w_m2.map(|w| w.round() as u16),
        snow: report.snow_last_24h_mm.map(|mm| (mm / 25.4).round() as u16),
        raw_rain: None,
    }
}

/// Format a weather report as APRS weather data fields.
///
/// Standard APRS format: `ccc/sssgggtttrrr...`
/// where `ccc` = wind direction, `sss` = wind speed, etc.
/// Missing fields use `...` (dots) as per APRS spec.
pub fn format_wx_fields(report: &WeatherReport) -> String {
    let mut out = String::with_capacity(80);

    // Wind direction: 3 digits (degrees)
    match report.wind_dir {
        Some(d) => out.push_str(&format!("{:03}", d.min(360))),
        None => out.push_str("..."),
    }
    out.push('/');
    // Wind speed: 3 digits (mph)
    match report.wind_speed {
        Some(s) => out.push_str(&format!("{s:03}")),
        None => out.push_str("..."),
    }

    // Gust: g + 3 digits
    if let Some(g) = report.wind_gust {
        out.push_str(&format!("g{g:03}"));
    }

    // Temperature: t + 3 chars (may be negative)
    match report.temperature {
        Some(t) => {
            if t < 0 {
                out.push_str(&format!("t{t:03}")); // -01, -10, etc.
            } else {
                out.push_str(&format!("t{t:03}"));
            }
        }
        None => out.push_str("t..."),
    }

    // Rain last hour: r + 3 digits (hundredths inch)
    if let Some(r) = report.rain_1h {
        out.push_str(&format!("r{r:03}"));
    }

    // Rain 24h: p + 3 digits
    if let Some(p) = report.rain_24h {
        out.push_str(&format!("p{p:03}"));
    }

    // Rain since midnight: P + 3 digits
    if let Some(p) = report.rain_midnight {
        out.push_str(&format!("P{p:03}"));
    }

    // Humidity: h + 2 digits (00 = 100%)
    if let Some(h) = report.humidity {
        let hval = if h == 100 { 0 } else { h };
        out.push_str(&format!("h{hval:02}"));
    }

    // Barometric pressure: b + 5 digits (tenths mbar)
    if let Some(b) = report.pressure {
        out.push_str(&format!("b{b:05}"));
    }

    // Luminosity
    if let Some(l) = report.luminosity {
        if l < 1000 {
            out.push_str(&format!("L{l:03}"));
        } else {
            out.push_str(&format!("l{:03}", l - 1000));
        }
    }

    // Snowfall: s + 3 digits (inches)
    if let Some(s) = report.snow {
        out.push_str(&format!("s{s:03}"));
    }

    // Raw rain counter: # + 3 digits
    if let Some(r) = report.raw_rain {
        out.push_str(&format!("#{r:03}"));
    }

    out
}

/// Format a positionless weather packet info field.
///
/// Format: `_MMDDhhmm` + weather fields
/// where `_` is the APRS data type identifier for positionless weather.
pub fn format_positionless_wx(
    report: &WeatherReport,
    month: u8,
    day: u8,
    hour: u8,
    min: u8,
) -> String {
    format!("_{:02}{:02}{:02}{:02}{}", month, day, hour, min, format_wx_fields(report))
}

/// Format a complete weather position packet info field.
///
/// Format: `!ddmm.mmN/dddmm.mmE_ccc/sss...` (weather symbol `_`)
/// Uses the weather symbol (`_`) as the symbol code.
pub fn format_wx_position(pos: &Position, symbol_table: u8, report: &WeatherReport) -> String {
    format!(
        "!{}{}",
        encode_uncompressed(pos, Symbol::new(symbol_table, b'_')),
        format_wx_fields(report)
    )
}

/// Format a complete weather beacon packet combining position and weather fields.
///
/// This is the preferred format for weather beaconing: a complete APRS position
/// report with weather data appended. The position uses `!` (no messaging, no
/// timestamp) and the weather symbol `_` as the symbol code.
///
/// Format: `!ddmm.mmN/dddmm.mmE_ccc/sss...`
///
/// If a timestamp is desired, use format `@DDHHMMz` prefix:
/// `@DDHHMMzddmm.mmN/dddmm.mmE_ccc/sss...`
pub fn format_weather_beacon(
    pos: &Position,
    symbol_table: u8,
    report: &WeatherReport,
    timestamp: Option<(u8, u8, u8)>,
) -> String {
    let pos_str = format!(
        "{}{}",
        encode_uncompressed(pos, Symbol::new(symbol_table, b'_')),
        format_wx_fields(report)
    );

    match timestamp {
        Some((day, hour, min)) => format!("@{day:02}{hour:02}{min:02}z{pos_str}"),
        None => format!("!{pos_str}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_weather_servers_report_is_in_aprs_units() {
        let report = weather_api::Report {
            wind_direction_deg: Some(180.4),
            wind_speed_m_s: Some(2.2352),
            wind_gust_m_s: Some(4.4704),
            temperature_c: Some(22.2222),
            rain_last_hour_mm: Some(0.0),
            rain_last_24h_mm: Some(3.81),
            rain_since_midnight_mm: Some(2.54),
            humidity_percent: Some(65.0),
            pressure_hpa: Some(1013.2),
            luminosity_w_m2: Some(500.0),
            snow_last_24h_mm: Some(25.4),
        };
        assert_eq!(
            report_of(&report),
            WeatherReport {
                wind_dir: Some(180),
                wind_speed: Some(5),
                wind_gust: Some(10),
                temperature: Some(72),
                rain_1h: Some(0),
                rain_24h: Some(15),
                rain_midnight: Some(10),
                humidity: Some(65),
                pressure: Some(10132),
                luminosity: Some(500),
                snow: Some(1),
                raw_rain: None,
            }
        );
        assert_eq!(
            report_of(&weather_api::Report {
                wind_direction_deg: Some(359.8),
                temperature_c: Some(-40.0),
                humidity_percent: Some(100.0),
                ..Default::default()
            }),
            WeatherReport {
                wind_dir: Some(0),
                temperature: Some(-40),
                humidity: Some(100),
                ..Default::default()
            }
        );
        assert_eq!(report_of(&weather_api::Report::default()), WeatherReport::default());
    }

    #[test]
    fn format_full_wx() {
        let report = WeatherReport {
            wind_dir: Some(180),
            wind_speed: Some(5),
            wind_gust: Some(10),
            temperature: Some(72),
            rain_1h: Some(0),
            rain_24h: Some(15),
            rain_midnight: Some(10),
            humidity: Some(65),
            pressure: Some(10132),
            ..Default::default()
        };
        let s = format_wx_fields(&report);
        assert_eq!(s, "180/005g010t072r000p015P010h65b10132");
    }

    #[test]
    fn format_minimal_wx() {
        let report = WeatherReport {
            wind_dir: Some(0),
            wind_speed: Some(0),
            temperature: Some(32),
            ..Default::default()
        };
        let s = format_wx_fields(&report);
        assert_eq!(s, "000/000t032");
    }

    #[test]
    fn format_missing_wind() {
        let report = WeatherReport { temperature: Some(70), ..Default::default() };
        let s = format_wx_fields(&report);
        assert_eq!(s, ".../...t070");
    }

    #[test]
    fn format_negative_temp() {
        let report = WeatherReport {
            wind_dir: Some(270),
            wind_speed: Some(15),
            temperature: Some(-10),
            ..Default::default()
        };
        let s = format_wx_fields(&report);
        assert_eq!(s, "270/015t-10");
    }

    #[test]
    fn format_humidity_100() {
        let report = WeatherReport {
            wind_dir: Some(0),
            wind_speed: Some(0),
            humidity: Some(100),
            ..Default::default()
        };
        let s = format_wx_fields(&report);
        // 100% humidity is encoded as h00
        assert!(s.contains("h00"));
    }

    #[test]
    fn format_luminosity_high() {
        let report = WeatherReport {
            wind_dir: Some(0),
            wind_speed: Some(0),
            luminosity: Some(1234),
            ..Default::default()
        };
        let s = format_wx_fields(&report);
        // Luminosity >= 1000 uses lowercase l
        assert!(s.contains("l234"));
    }

    #[test]
    fn format_positionless() {
        let report = WeatherReport {
            wind_dir: Some(180),
            wind_speed: Some(5),
            temperature: Some(72),
            ..Default::default()
        };
        let s = format_positionless_wx(&report, 6, 15, 12, 30);
        assert!(s.starts_with("_06151230"));
        assert!(s.contains("180/005t072"));
    }

    #[test]
    fn format_wx_with_position() {
        let report = WeatherReport {
            wind_dir: Some(180),
            wind_speed: Some(5),
            temperature: Some(72),
            ..Default::default()
        };
        let s = format_wx_position(&Position::new(42.0, -72.0), b'/', &report);
        assert_eq!(s, "!4200.00N/07200.00W_180/005t072");
    }

    #[test]
    fn format_weather_beacon_no_timestamp() {
        let report = WeatherReport {
            wind_dir: Some(270),
            wind_speed: Some(10),
            temperature: Some(55),
            ..Default::default()
        };
        let s = format_weather_beacon(&Position::new(42.0, -72.0), b'/', &report, None);
        assert_eq!(s, "!4200.00N/07200.00W_270/010t055");
    }

    #[test]
    fn format_weather_beacon_with_timestamp() {
        let report = WeatherReport {
            wind_dir: Some(180),
            wind_speed: Some(5),
            temperature: Some(72),
            ..Default::default()
        };
        let s =
            format_weather_beacon(&Position::new(42.0, -72.0), b'/', &report, Some((15, 12, 30)));
        assert_eq!(s, "@151230z4200.00N/07200.00W_180/005t072");
    }
}
