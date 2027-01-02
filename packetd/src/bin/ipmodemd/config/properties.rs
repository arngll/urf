// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;
use urf::kdl::testing::text_or_document;

const NODES: &str = "listen|mtu|socket|channel|route|broadcast";
const CHILDREN: &str = "route|broadcast";

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_text_is_a_configuration_or_is_refused(text in text_or_document(NODES, CHILDREN)) {
        let _ = Config::parse(&text);
        let _ = Config::parse(&format!("listen unix \"/run/ipmodemd.sock\"\nchannel \"inet\" {{\n{text}\n}}"));
    }

    #[test]
    fn the_configured_mtu_is_kept(mtu in any::<usize>()) {
        let text = format!("listen unix \"/run/ipmodemd.sock\"\nmtu {mtu}\nsocket \"udp0\" bind udp \"*\" 10093\nchannel \"inet\" {{ route \"*\" udp \"udp0\" \"*\" }}\n");
        prop_assert_eq!(Config::parse(&text).unwrap().mtu, mtu);
    }
}
