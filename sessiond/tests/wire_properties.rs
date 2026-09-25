// SPDX-License-Identifier: MIT

use proptest::prelude::*;
use usrv::protocol::{abtp, didadit};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn cobs_round_trip(payload in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let encoded = abtp::framing::encode(&payload);
        prop_assert_eq!(encoded.last(), Some(&0));
        let decoded = abtp::framing::decode(&encoded[..encoded.len() - 1]).unwrap();
        prop_assert_eq!(decoded, payload);
    }

    #[test]
    #[ignore]
    fn cobs_arbitrary_input(input in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let _ = abtp::framing::decode(&input);
    }

    #[test]
    #[ignore]
    fn slip_round_trip(payload in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let encoded = didadit::framing::encode(&payload);
        prop_assert_eq!(encoded.first(), Some(&0xc0));
        prop_assert_eq!(encoded.last(), Some(&0xc0));
        let decoded = didadit::framing::decode(&encoded[1..encoded.len() - 1]).unwrap();
        prop_assert_eq!(decoded, payload);
    }

    #[test]
    #[ignore]
    fn slip_arbitrary_input(input in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let _ = didadit::framing::decode(&input);
    }
}
