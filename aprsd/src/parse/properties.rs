// SPDX-License-Identifier: ISC

use super::*;
use crate::{beacon::format_position_beacon, config::AprsBeacon, strategy};
use aprsd_client::{Course, CourseSpeed};
use bstr::BString;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn a_position_beacon_keeps_its_location_and_motion(
        pos in strategy::position(), symbol in strategy::symbol(),
        motion in prop::option::of((0u32..=360, 0u16..=999)),
    ) {
        let motion = motion.map(|(degrees, speed)| CourseSpeed {
            course: Course::try_from(degrees).unwrap(), speed: f64::from(speed),
        });
        let beacon = AprsBeacon { symbol, ..AprsBeacon::default() };
        let wire = format_position_beacon(&beacon, &pos, motion.as_ref());
        let Payload::Position(read) = parse_aprs_payload(b"APRS", wire.as_bytes()).unwrap() else {
            panic!("expected a position beacon")
        };
        prop_assert_eq!(read.symbol, symbol);
        prop_assert_eq!(read.course_speed, motion);
        prop_assert_eq!(read.extension, None);
        prop_assert_eq!(read.comment, "");
        prop_assert!(!read.messaging);
        prop_assert_eq!(read.pos.ambiguity, pos.ambiguity);
        prop_assert!((read.pos.lat - pos.lat).abs() <= 0.5 / 6000.0 + 1e-12);
        prop_assert!((read.pos.lon - pos.lon).abs() <= 0.5 / 6000.0 + 1e-12);
    }

    #[test]
    fn any_report_is_read_or_refused(dst in any::<Vec<u8>>(), data in any::<Vec<u8>>(), messaging in any::<bool>()) {
        let _ = parse_own(&dst, &data);
        let _ = parse_position_report(&data, messaging);
        let _ = parse_third_party(&data);
        let _ = parse_telemetry(&data);
    }

    #[test]
    fn a_position_report_keeps_the_messaging_flag_and_comment(messaging in any::<bool>(), text in strategy::text()) {
        let prefix = if messaging { b"=" } else { b"!" };
        let comment = BString::from([b" ", &text[..]].concat());
        let wire = [prefix, &b"4900.00N/07200.00W-"[..], &comment].concat();
        let expected = Payload::Position(Located {
            pos: urf::geo::Position::new(49.0, -72.0), symbol: aprsd_client::Symbol::try_from(*b"/-").unwrap(),
            course_speed: None, extension: None, comment, messaging,
        });
        prop_assert_eq!(parse_aprs_payload(b"APRS", &wire).ok(), Some(expected));
    }

    #[test]
    fn telemetry_keeps_the_sequence_and_each_field(
        sequence in strategy::text_without(b','), values in prop::collection::vec(strategy::text_without(b','), 0..10),
    ) {
        let mut wire = [b"#", &sequence[..]].concat();
        for value in &values {
            wire.push(b',');
            wire.extend_from_slice(value);
        }
        prop_assert_eq!(parse_telemetry(&wire), Payload::Telemetry { sequence, values });
    }

    #[test]
    fn a_third_party_status_keeps_the_packet_and_the_text(text in strategy::text()) {
        let text = BString::from([&text[..], b"."].concat());
        let packet = Tnc2 { src: "W1AW".into(), dst: "APRS".into(), path: Default::default(), info: [b">", &text[..]].concat().into() };
        let line = packet.to_bytes();
        let expected = Payload::ThirdParty { packet, inner: Box::new(Payload::Status { text }) };
        prop_assert_eq!(parse_third_party(&line).ok(), Some(expected));
    }
}
