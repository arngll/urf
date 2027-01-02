// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;
use urf::kdl::testing::text_or_document;

const NODES: &str = "id|publisher|alias|chat|convers";
const CHILDREN: &str = "address|link|welcome|host|channel";

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_stanza_is_a_configuration_or_is_refused(text in text_or_document(NODES, CHILDREN)) {
        if let Ok(stanza) = text.parse() {
            let _ = Config::parse(&stanza);
        }
        let populated = format!("id \"N7LEM-7\"\npublisher \"/run/chatd.sock\"\n{text}");
        if let Ok(stanza) = populated.parse() {
            let _ = Config::parse(&stanza);
        }
        let stanza = format!("id {text:?}\npublisher {text:?}");
        if let Ok(stanza) = stanza.parse() {
            let _ = Config::parse(&stanza);
        }
    }

    #[test]
    fn the_station_and_publisher_are_read_from_the_stanza(
        id in any::<station::Id>(), path in "[a-zA-Z0-9/._-]*",
    ) {
        let stanza = format!("id \"{id}\"\npublisher \"{path}\"\n").parse().unwrap();
        let config = Config::parse(&stanza).unwrap();
        prop_assert_eq!((config.id, config.publisher), (id, PathBuf::from(path)));
    }
}
