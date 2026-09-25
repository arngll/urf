// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn capabilities_round_trip(bits in any::<[bool; 6]>(), version in (any::<u16>(), any::<u16>(), any::<u16>())) {
        let [blocked, hierarchical, compressed, b1, b2, didadit] = bits;
        let flags = SidFlags { blocked, hierarchical, compressed, b1, b2, didadit };
        let version = format!("{}.{}.{}", version.0, version.1, version.2);
        prop_assert_eq!(parse_sid(&generate_sid(&version, flags)), Some(flags));
    }

    #[test]
    #[ignore]
    fn arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = parse_sid(&String::from_utf8_lossy(&input));
    }

    #[test]
    #[ignore]
    fn arbitrary_capability_text(input in any::<String>()) {
        let _ = parse_sid(&format!("[noded-1.0-{input}$]"));
    }
}
