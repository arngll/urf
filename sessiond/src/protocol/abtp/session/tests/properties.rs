// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn transfer_round_trip(
        transfer_type in prop::sample::select(vec![TransferType::File, TransferType::Text, TransferType::Stream, TransferType::Mail]),
        direction in prop::sample::select(vec![Direction::Push, Direction::Pull, Direction::Bidirectional]),
        filename in any::<String>(), total_size in any::<u64>(), crc32 in any::<u32>(), compressed in any::<bool>(),
    ) {
        let transfer = Transfer { transfer_type, direction, filename, total_size, crc32, compressed };
        prop_assert_eq!(Transfer::decode_init(&transfer.encode()), Some(transfer));
    }

    #[test]
    #[ignore]
    fn transfer_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = Transfer::decode_init(&input);
    }
}
