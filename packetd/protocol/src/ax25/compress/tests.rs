// SPDX-License-Identifier: MIT

use super::*;

#[test]
fn roundtrip_compressible_data() {
    let data = b"hello world hello world hello world hello world hello world";
    let compressed = compress(data).expect("should compress");
    assert!(compressed.len() < data.len());
    let decompressed = decompress(&compressed, MAX_DECOMPRESS_OUTPUT).unwrap();
    assert_eq!(&decompressed, data);
}

#[test]
fn incompressible_returns_none() {
    // Random-ish bytes that won't compress well.
    let data: Vec<u8> = (0..64).collect();
    assert!(compress(&data).is_none());
}

#[test]
fn empty_input_roundtrip() {
    let compressed = compress(b"").unwrap_or_else(|| {
        // Empty might not compress smaller, but should still decompress.
        let mut e = ZlibEncoder::new(Vec::new(), Compression::best());
        e.write_all(b"").unwrap();
        e.finish().unwrap()
    });
    let decompressed = decompress(&compressed, MAX_DECOMPRESS_OUTPUT).unwrap();
    assert!(decompressed.is_empty());
}

#[test]
fn a_final_piece_past_the_accumulate_limit_is_refused() {
    // The pieces before the last are bounded as they accumulate;
    // the last was appended unchecked, so a peer could make the
    // buffer one piece bigger than the limit says (ukza-1nl.4).
    let mut session = CompressSession::new(true, 256);
    let up_to_the_limit = Bytes::from(std::vec![0u8; MAX_ACCUMULATE]);
    assert!(matches!(
        session.decompress_inbound(Pid::CompressedMore, up_to_the_limit),
        DecompressResult::Accumulating
    ));
    assert!(matches!(
        session.decompress_inbound(Pid::CompressedFinal, Bytes::from_static(&[0])),
        DecompressResult::Error(Error::OutputTooLarge)
    ));
}

#[test]
fn decompress_output_bound() {
    // Compress a large payload, then try to decompress with a tiny bound.
    let data = vec![b'A'; 1024];
    let compressed = compress(&data).expect("repetitive data compresses");
    assert_eq!(decompress(&compressed, 10), Err(Error::OutputTooLarge));
}

#[test]
fn a_stream_that_inflates_to_exactly_the_bound_is_taken() {
    let data = std::vec![b'A'; 1024];
    let compressed = compress(&data).expect("repetitive data compresses");
    assert_eq!(decompress(&compressed, 1024), Ok(data));
    assert_eq!(decompress(&compressed, 1023), Err(Error::OutputTooLarge));
}

#[test]
fn a_stream_cut_short_is_an_error_not_a_shorter_answer() {
    let data = std::vec![b'A'; 1024];
    let compressed = compress(&data).expect("repetitive data compresses");
    let cut = &compressed[..compressed.len() / 2];
    assert_eq!(
        decompress(cut, MAX_DECOMPRESS_OUTPUT),
        Err(Error::DecompressFailed),
        "reading to the bound must still notice the stream never ended"
    );
}

#[test]
fn decompress_corrupt_data() {
    assert_eq!(
        decompress(&[0xFF, 0xFE, 0xFD], MAX_DECOMPRESS_OUTPUT),
        Err(Error::DecompressFailed),
    );
}
