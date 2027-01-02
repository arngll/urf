// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn transfer_round_trip(
        filename in prop::collection::vec(any::<u8>(), 0..300), total_size in any::<u64>(), crc32 in any::<u32>(),
    ) {
        let transfer = Transfer { filename: filename.into(), total_size, crc32 };
        prop_assert_eq!(Transfer::decode_init(&transfer.encode()), Some(transfer));
    }

    #[test]
    fn transfer_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = Transfer::decode_init(&input);
    }
}
