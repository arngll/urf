// SPDX-License-Identifier: ISC

//! APRS weather report formatting.
//!
//! Converts [`WeatherReport`] data into APRS weather packet strings.

use crate::parse::position::encode_uncompressed;
use crate::types::WeatherReport;
use aprsd_client::Symbol;
use urf::geo::Position;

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
/// Format: `ccc/sssgGGGtTTTrRRR...`, where `ccc` is the wind direction and
/// `sss` is the wind speed.  A missing direction, speed, gust or temperature
/// is written as `...`, as the APRS spec requires, and any other missing
/// field is left out.
pub fn format_wx_fields(report: &WeatherReport) -> String {
    let direction = three_digits(report.wind_dir.map(|degrees| degrees.min(360)));
    let speed = three_digits(report.wind_speed);
    format!("{direction}/{speed}{}", format_after_wind(report))
}

fn digits(value: impl Into<i64>, width: usize) -> Option<String> {
    let digits = format!("{:0width$}", value.into());
    (digits.len() == width).then_some(digits)
}

fn three_digits(value: Option<impl Into<i64>>) -> String {
    value.and_then(|value| digits(value, 3)).unwrap_or_else(|| "...".to_owned())
}

fn field(prefix: char, value: Option<impl Into<i64>>, width: usize) -> String {
    match value.and_then(|value| digits(value, width)) {
        Some(digits) => format!("{prefix}{digits}"),
        None => String::new(),
    }
}

fn format_after_wind(report: &WeatherReport) -> String {
    // Humidity: h + 2 digits (00 = 100%)
    let humidity = report.humidity.map(|h| match h {
        0 => 1,
        100 => 0,
        h => h,
    });
    let luminosity = match report.luminosity {
        Some(l) if l >= 1000 => field('l', Some(l - 1000), 3),
        l => field('L', l, 3),
    };
    [
        // Gust: g + 3 digits
        format!("g{}", three_digits(report.wind_gust)),
        // Temperature: t + 3 chars (may be negative)
        format!("t{}", three_digits(report.temperature)),
        // Rain last hour: r + 3 digits (hundredths inch)
        field('r', report.rain_1h, 3),
        // Rain 24h: p + 3 digits
        field('p', report.rain_24h, 3),
        // Rain since midnight: P + 3 digits
        field('P', report.rain_midnight, 3),
        field('h', humidity, 2),
        // Barometric pressure: b + 5 digits (tenths mbar)
        field('b', report.pressure, 5),
        luminosity,
        // Snowfall: s + 3 digits (inches)
        field('s', report.snow, 3),
        // Raw rain counter: # + 3 digits
        field('#', report.raw_rain, 3),
    ]
    .concat()
}

/// Format a positionless weather packet info field.
///
/// Format: `_MMDDhhmmcCCCsSSS` + the fields after the wind
/// where `_` is the APRS data type identifier for positionless weather.
pub fn format_positionless_wx(report: &WeatherReport, at: jiff::Timestamp) -> String {
    let time = urf::time::utc(at, "_%m%d%H%M");
    let direction = three_digits(report.wind_dir.map(|degrees| degrees.min(360)));
    let speed = three_digits(report.wind_speed);
    format!("{time}c{direction}s{speed}{}", format_after_wind(report))
}

const WEATHER: Symbol = match Symbol::try_new(b'/', b'_') {
    Ok(symbol) => symbol,
    Err(_) => panic!("/_ is the weather station symbol"),
};

/// Format a complete weather position packet info field.
///
/// Format: `!ddmm.mmN/dddmm.mmE_ccc/sss...`, where `_` is the weather
/// symbol code.
pub fn format_wx_position(pos: &Position, report: &WeatherReport) -> String {
    format!("!{}{}", encode_uncompressed(pos, WEATHER), format_wx_fields(report))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::parse::parse_aprs_payload;
    use crate::parse::weather::parse_weather_fields;
    use crate::types::Payload;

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
        assert_eq!(s, "000/000g...t032");
    }

    #[test]
    fn format_missing_wind() {
        let report = WeatherReport { temperature: Some(70), ..Default::default() };
        let s = format_wx_fields(&report);
        assert_eq!(s, ".../...g...t070");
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
        assert_eq!(s, "270/015g...t-10");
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
    fn a_humidity_of_0_is_sent_as_1_since_h00_is_100() {
        let report = WeatherReport { humidity: Some(0), ..Default::default() };
        assert_eq!(format_wx_fields(&report), ".../...g...t...h01");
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
        let at: jiff::Timestamp = "2026-06-15T12:30:59Z".parse().unwrap();
        assert_eq!(format_positionless_wx(&report, at), "_06151230c180s005g...t072");
    }

    #[test]
    fn format_wx_with_position() {
        let report = WeatherReport {
            wind_dir: Some(180),
            wind_speed: Some(5),
            temperature: Some(72),
            ..Default::default()
        };
        let s = format_wx_position(&Position::new(42.0, -72.0), &report);
        assert_eq!(s, "!4200.00N/07200.00W_180/005g...t072");
    }

    #[test]
    fn ten_inches_of_rain_do_not_fit_their_field_and_are_left_out() {
        let report = WeatherReport {
            temperature: Some(72),
            rain_1h: Some(999),
            rain_24h: Some(1000),
            humidity: Some(65),
            ..Default::default()
        };
        assert_eq!(format_wx_fields(&report), ".../...g...t072r999h65");
    }

    #[test]
    fn a_wind_or_temperature_that_does_not_fit_its_field_is_sent_as_missing() {
        let report = WeatherReport {
            wind_dir: Some(270),
            wind_speed: Some(1000),
            wind_gust: Some(1000),
            temperature: Some(-100),
            ..Default::default()
        };
        assert_eq!(format_wx_fields(&report), "270/...g...t...");
    }

    prop_compose! {
        fn wind_and_rain()(
            wind_dir in any::<Option<u16>>(),
            wind_speed in any::<Option<u16>>(),
            wind_gust in any::<Option<u16>>(),
            rain_1h in any::<Option<u16>>(),
            rain_24h in any::<Option<u16>>(),
            rain_midnight in any::<Option<u16>>(),
        ) -> WeatherReport {
            WeatherReport {
                wind_dir, wind_speed, wind_gust, rain_1h, rain_24h, rain_midnight,
                ..Default::default()
            }
        }
    }

    prop_compose! {
        fn report()(
            wind_and_rain in wind_and_rain(),
            temperature in any::<Option<i16>>(),
            humidity in prop::option::of(1u8..=100),
            pressure in prop::option::of(0u32..200_000),
            luminosity in any::<Option<u16>>(),
            snow in any::<Option<u16>>(),
            raw_rain in any::<Option<u16>>(),
        ) -> WeatherReport {
            WeatherReport {
                temperature, humidity, pressure, luminosity, snow, raw_rain,
                ..wind_and_rain
            }
        }
    }

    fn small_report() -> impl Strategy<Value = WeatherReport> {
        report().prop_map(|report| WeatherReport {
            wind_speed: report.wind_speed.map(|v| v % 1100),
            wind_gust: report.wind_gust.map(|v| v % 1100),
            temperature: report.temperature.map(|v| v % 150),
            rain_1h: report.rain_1h.map(|v| v % 1100),
            rain_24h: report.rain_24h.map(|v| v % 1100),
            rain_midnight: report.rain_midnight.map(|v| v % 1100),
            luminosity: report.luminosity.map(|v| v % 2200),
            snow: report.snow.map(|v| v % 1100),
            raw_rain: report.raw_rain.map(|v| v % 1100),
            ..report
        })
    }

    fn what_fits(report: &WeatherReport) -> WeatherReport {
        let three_digits = |value: Option<u16>| value.filter(|v| *v <= 999);
        WeatherReport {
            wind_dir: report.wind_dir.map(|degrees| degrees.min(360)),
            wind_speed: three_digits(report.wind_speed),
            wind_gust: three_digits(report.wind_gust),
            temperature: report.temperature.filter(|v| (-99..=999).contains(v)),
            rain_1h: three_digits(report.rain_1h),
            rain_24h: three_digits(report.rain_24h),
            rain_midnight: three_digits(report.rain_midnight),
            humidity: report.humidity,
            pressure: report.pressure.filter(|v| *v <= 99_999),
            luminosity: report.luminosity.filter(|v| *v <= 1999),
            snow: three_digits(report.snow),
            raw_rain: three_digits(report.raw_rain),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4096))]

        #[test]
        fn a_report_is_read_back_as_what_of_it_fits(
            report in prop_oneof![report(), small_report()],
        ) {
            let fits = what_fits(&report);
            let fields = format_wx_fields(&report);
            prop_assert_eq!(parse_weather_fields(fields.as_bytes()).ok(), Some(fits.clone()));

            let at: jiff::Timestamp = "2026-06-15T12:30:59Z".parse().unwrap();
            let positionless = format_positionless_wx(&report, at);
            prop_assert_eq!(
                parse_aprs_payload(b"APRS", positionless.as_bytes()).ok(),
                Some(Payload::Weather { pos: None, symbol: None, report: fits })
            );
        }
    }
}
