// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

#[test]
#[ignore]
fn nonempty_body_requires_a_compressed_stream() {
    for framing in [Framing::B0, Framing::B1] {
        let input = frame(3u32.to_le_bytes().to_vec(), framing);
        assert_eq!(decompress(&input, framing, 3), Err(Error::Truncated));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn arbitrary_input(
        input in prop::collection::vec(any::<u8>(), 0..4096),
        limit in 0usize..8192,
    ) {
        for framing in [Framing::B0, Framing::B1] {
            if let Ok(body) = decompress(&input, framing, limit) {
                prop_assert!(body.len() <= limit);
            }
        }
    }

    #[test]
    #[ignore]
    fn arbitrary_stream_with_valid_header(
        stream in prop::collection::vec(any::<u8>(), 0..4096),
        size in 0u32..8192,
    ) {
        let mut input = size.to_le_bytes().to_vec();
        input.extend_from_slice(&stream);
        for framing in [Framing::B0, Framing::B1] {
            if let Ok(body) = decompress(&frame(input.clone(), framing), framing, size as usize) {
                prop_assert_eq!(body.len(), size as usize);
            }
        }
    }

    #[test]
    #[ignore]
    fn size_limit_is_enforced(
        body in prop::collection::vec(any::<u8>(), 1..4096),
        position in any::<usize>(),
    ) {
        let limit = position % body.len();
        for framing in [Framing::B0, Framing::B1] {
            let compressed = compress(&body, framing).unwrap();
            prop_assert_eq!(decompress(&compressed, framing, limit), Err(Error::TooLarge(body.len() as u32)));
        }
    }
}
