// SPDX-License-Identifier: ISC

//! GPS source integration for APRS position beaconing.
//!
//! Supports NMEA sentence parsing from gpsd or BlueNMEA to provide
//! live position data for APRS beacons.

#[derive(Debug, Clone, PartialEq)]
pub struct Fix {
    pub position: urf::types::geo::Position,
    pub motion: Option<urf::types::aprs::CourseSpeed>,
}

pub fn fix(sentence: &str) -> Option<Fix> {
    use nmea::sentences::rmc::RmcStatusOfFix;
    match nmea::parse_str(sentence).ok()? {
        nmea::ParseResult::RMC(rmc) if rmc.status_of_fix != RmcStatusOfFix::Invalid => {
            let motion = rmc.true_course.zip(rmc.speed_over_ground).map(|(course, speed)| {
                urf::types::aprs::CourseSpeed {
                    course: urf::types::aprs::Course::bearing(f64::from(course).round() as u16),
                    speed: f64::from(speed),
                }
            });
            Some(Fix { position: urf::types::geo::Position::new(rmc.lat?, rmc.lon?), motion })
        }
        nmea::ParseResult::GGA(gga) if gga.fix_type.is_some_and(|t| t.is_valid()) => Some(Fix {
            position: urf::types::geo::Position::new(gga.latitude?, gga.longitude?),
            motion: None,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(sentence: &str) -> Option<(String, Option<(u16, f64)>)> {
        fix(sentence).map(|fix| {
            (
                format!("{:.4} {:.4}", fix.position.lat, fix.position.lon),
                fix.motion.map(|m| (m.course.degrees(), (m.speed * 10.0).round() / 10.0)),
            )
        })
    }

    #[test]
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
    fn a_course_due_north_is_360() {
        assert_eq!(
            seen("$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,000.0,230394,003.1,W*62"),
            Some(("48.1173 11.5167".into(), Some((360, 22.4))))
        );
        assert_eq!(
            seen("$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,359.6,230394,003.1,W*6B"),
            Some(("48.1173 11.5167".into(), Some((360, 22.4))))
        );
    }

    #[test]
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
}
