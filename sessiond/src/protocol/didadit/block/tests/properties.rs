// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

fn kind() -> impl Strategy<Value = BlockType> {
    prop::sample::select(vec![
        BlockType::Info,
        BlockType::Start,
        BlockType::Err,
        BlockType::Data,
        BlockType::Fin,
        BlockType::Req,
        BlockType::FinAck,
        BlockType::EchoReq,
        BlockType::EchoRep,
        BlockType::Abort,
        BlockType::Chat,
    ])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn block_round_trip(block_type in kind(), payload in prop::collection::vec(any::<u8>(), 0..=65535)) {
        let block = Block { block_type, payload };
        prop_assert_eq!(Block::decode(&block.encode()).unwrap(), block);
    }

    #[test]
    #[ignore]
    fn block_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = Block::decode(&input);
    }

    #[test]
    #[ignore]
    fn info_round_trip(
        filename in "[A-Za-z0-9_.-][A-Za-z0-9_. -]{0,78}[A-Za-z0-9_.-]",
        file_size in any::<u32>(),
        digest in any::<[u8; 16]>(),
        file_date in prop::option::of(any::<u64>()),
        protocol_version in any::<u8>(),
    ) {
        let fields = InfoFields { filename, file_size, file_md5: Digest(digest), file_date, protocol_version };
        let block = encode_info(&fields);
        prop_assert_eq!(block.block_type, BlockType::Info);
        prop_assert_eq!(decode_info(&block.payload).unwrap(), fields);
    }

    #[test]
    #[ignore]
    fn info_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode_info(&input);
    }

    #[test]
    #[ignore]
    fn start_round_trip(offset in any::<u32>(), digest in prop::option::of(any::<[u8; 16]>())) {
        let fields = StartFields { offset, part_md5: digest.map(Digest) };
        let block = encode_start(&fields);
        prop_assert_eq!(block.block_type, BlockType::Start);
        prop_assert_eq!(decode_start(&block.payload).unwrap(), fields);
    }

    #[test]
    #[ignore]
    fn start_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode_start(&input);
    }

    #[test]
    #[ignore]
    fn data_round_trip(offset in any::<u32>(), data in prop::collection::vec(any::<u8>(), 0..4096)) {
        let block = encode_data(offset, &data);
        prop_assert_eq!(block.block_type, BlockType::Data);
        prop_assert_eq!(decode_data(&block.payload).unwrap(), (offset, data));
    }

    #[test]
    #[ignore]
    fn data_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode_data(&input);
    }

    #[test]
    #[ignore]
    fn req_round_trip(entries in prop::collection::vec((any::<u32>(), any::<u32>()), 0..512)) {
        let block = encode_req(&entries);
        prop_assert_eq!(block.block_type, BlockType::Req);
        prop_assert_eq!(decode_req(&block.payload).unwrap(), entries);
    }

    #[test]
    #[ignore]
    fn req_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode_req(&input);
    }

    #[test]
    #[ignore]
    fn err_round_trip(message in any::<String>()) {
        let block = encode_err(&message);
        prop_assert_eq!(block.block_type, BlockType::Err);
        prop_assert_eq!(decode_err(&block.payload), message);
    }

    #[test]
    #[ignore]
    fn err_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode_err(&input);
    }

    #[test]
    #[ignore]
    fn digest_round_trip(bytes in any::<[u8; 16]>()) {
        let digest = Digest(bytes);
        prop_assert_eq!(digest.to_string().parse::<Digest>().unwrap(), digest);
    }

    #[test]
    #[ignore]
    fn digest_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = String::from_utf8_lossy(&input).parse::<Digest>();
    }
}
