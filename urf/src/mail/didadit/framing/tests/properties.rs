// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_payload_decodes_from_between_its_fends_to_itself(
        payload in prop::collection::vec(any::<u8>(), 0..4096),
    ) {
        let framed = encode(&payload);
        let inner = &framed[1..framed.len() - 1];
        prop_assert_eq!(framed.first(), Some(&FEND));
        prop_assert_eq!(framed.last(), Some(&FEND));
        prop_assert!(!inner.contains(&FEND));
        prop_assert_eq!(decode(inner).unwrap(), payload);
    }

    #[test]
    fn any_bytes_decode_or_are_refused(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode(&input);
    }
}
