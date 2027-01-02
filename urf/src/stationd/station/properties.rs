// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

use prost::Message;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_station_start_time_comes_back(
        nanos in Timestamp::MIN.as_nanosecond()..=Timestamp::MAX.as_nanosecond(),
    ) {
        let stats = Stats { started: Timestamp::from_nanosecond(nanos).unwrap() };
        let bytes = v1::StatsReply::from(stats).encode_to_vec();
        let reply = v1::StatsReply::decode(bytes.as_slice()).unwrap();
        prop_assert_eq!(Stats::try_from(reply).ok(), Some(stats));
    }

    #[test]
    fn any_reply_is_a_start_time_or_is_refused(
        bytes in any::<Vec<u8>>(), time in any::<Option<(i64, i32)>>(),
    ) {
        if let Ok(reply) = v1::StatsReply::decode(bytes.as_slice()) {
            let _ = Stats::try_from(reply);
        }
        let started = time.map(|(seconds, nanos)| prost_types::Timestamp { seconds, nanos });
        let _ = Stats::try_from(v1::StatsReply { started });
    }
}
