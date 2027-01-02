// SPDX-License-Identifier: ISC

use std::ops::RangeInclusive;

use super::*;
use crate::weather::format_wx_fields;
use proptest::prelude::*;

fn field<T: Copy + std::fmt::Debug>(range: RangeInclusive<T>) -> impl Strategy<Value = Option<T>>
where
    RangeInclusive<T>: Strategy<Value = T>,
{
    prop::option::of(prop_oneof![Just(*range.start()), Just(*range.end()), range])
}

fn report() -> impl Strategy<Value = WeatherReport> {
    (
        (field(0..=360), field(0..=999), field(0..=999), field(-99..=999)),
        (field(0..=999), field(0..=999), field(0..=999), field(1..=100)),
        (field(0..=99_999), field(0..=1999), field(0..=999), field(0..=999)),
    )
        .prop_map(
            |(
                (wind_dir, wind_speed, wind_gust, temperature),
                (rain_1h, rain_24h, rain_midnight, humidity),
                (pressure, luminosity, snow, raw_rain),
            )| WeatherReport {
                wind_dir,
                wind_speed,
                wind_gust,
                temperature,
                rain_1h,
                rain_24h,
                rain_midnight,
                humidity,
                pressure,
                luminosity,
                snow,
                raw_rain,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn every_weather_field_comes_back(report in report()) {
        let wire = format_wx_fields(&report);
        prop_assert_eq!(parse_weather_fields(wire.as_bytes()).ok(), Some(report));
    }

    #[test]
    fn any_weather_report_is_read_or_refused(data in any::<Vec<u8>>()) {
        let _ = parse_weather_fields(&data);
        let _ = parse_wind(&data, &mut WeatherReport::default());
        prop_assert_eq!(parse_weather_timestamp(&data).ok(), data.get(8..));
    }

    #[test]
    fn either_wind_format_leaves_the_remaining_fields(
        direction in 0u16..=999, speed in 0u16..=999, tail in any::<Vec<u8>>(),
    ) {
        for wind in [format!("{direction:03}/{speed:03}"), format!("c{direction:03}s{speed:03}")] {
            let mut report = WeatherReport::default();
            let wire = [wind.as_bytes(), &tail].concat();
            prop_assert_eq!(parse_wind(&wire, &mut report), tail.as_slice());
            prop_assert_eq!((report.wind_dir, report.wind_speed), (Some(direction), Some(speed)));
        }
    }
}
