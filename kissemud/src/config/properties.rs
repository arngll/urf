// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;
use urf::kdl::testing::text_or_document;

const NODES: &str = "daemon|tnc_emu_port|enabled|pty_path|streams|id|port|mode";
const CHILDREN: &str = "address|enabled|pty_path|streams|id|port|mode";

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_text_is_a_configuration_or_is_refused(text in text_or_document(NODES, CHILDREN)) {
        let _ = Config::parse(&text);
        if let Ok(block) = text.parse() {
            let _ = Port::parse(&block);
        }
    }

    #[test]
    fn each_tnc_has_its_configured_mode_and_streams(
        ports in prop::collection::vec((any::<bool>(), any::<bool>(), 1u8..=26), 0..5),
    ) {
        let mut text = String::from("daemon { address unix \"/run/packetd.sock\" }\n");
        for (enabled, wa8ded, streams) in &ports {
            let mode = if *wa8ded { "wa8ded" } else { "tnc2" };
            text.push_str(&format!("tnc_emu_port {{ id \"N7LEM-7\"; pty_path \"/dev/tnc\"; port \"vhf\"; enabled #{enabled}; mode \"{mode}\"; streams {streams} }}\n"));
        }
        let config = Config::parse(&text).unwrap();
        prop_assert_eq!(config.ports.len(), ports.len());
        for (port, (enabled, wa8ded, streams)) in config.ports.iter().zip(ports) {
            prop_assert_eq!(port.mode, if wa8ded { Mode::Wa8ded } else { Mode::Tnc2 });
            prop_assert_eq!((port.enabled, port.streams.get()), (enabled, streams));
        }
    }
}
