// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;
use urf::kdl::testing::text_or_document;

const NODES: &str = "daemon|serve|aprs|id|ports|path|position|beacon|igate|gps|weather|object|max_stations|dest|rx_only|killed_objects";
const CHILDREN: &str = "address|id|ports|path|symbol|position|interval|comment|phg|status|passcode|filter|fast_rate|slow_rate|turn_time|fast_speed|slow_speed|turn_min|turn_slope";

fn configuration(block: &str) -> String {
    format!(
        "daemon {{ address unix \"/run/packetd.sock\" }}\nserve {{ address unix \"/run/aprsd.sock\" }}\naprs {{\nid \"N7LEM-9\"\n{block}\n}}\n"
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn any_text_is_a_configuration_or_is_refused(text in text_or_document(NODES, CHILDREN)) {
        let _ = Daemon::parse(&text);
        if let Ok(block) = text.parse() {
            let _ = AprsConfig::parse(&block);
        }
        let _ = Daemon::parse(&configuration(&text));
    }

    #[test]
    fn the_station_limit_and_receive_mode_are_kept(limit in any::<usize>(), receive in any::<bool>()) {
        let block = format!("max_stations {limit}\nrx_only #{receive}");
        let aprs = Daemon::parse(&configuration(&block)).unwrap().aprs;
        prop_assert_eq!((aprs.max_stations, aprs.rx_only), (limit, receive));
    }
}
