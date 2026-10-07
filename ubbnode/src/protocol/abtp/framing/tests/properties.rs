// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_payload_decodes_from_before_its_delimiter_to_itself(
        payload in prop::collection::vec(any::<u8>(), 0..4096),
    ) {
        let framed = encode(&payload);
        let (delimiter, frame) = framed.split_last().unwrap();
        prop_assert_eq!(*delimiter, COBS_DELIM);
        prop_assert!(!frame.contains(&COBS_DELIM));
        prop_assert_eq!(decode(frame).unwrap(), payload);
    }

    #[test]
    fn any_bytes_decode_or_are_refused(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode(&input);
    }
}
