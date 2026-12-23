// SPDX-License-Identifier: ISC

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
    let mut session = CompressSession::new();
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

/// An input whose zlib form is no shorter than itself is sent as is.
#[test]
fn an_input_that_compresses_to_its_own_length_is_not_compressed() {
    let data = [b'A'; 11];
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(&data).unwrap();
    assert_eq!(encoder.finish().unwrap().len(), 11);
    assert_eq!(compress(&data), None);
}

#[test]
fn a_batch_longer_than_an_i_field_goes_out_in_pieces_under_f2_and_the_last_under_f1() {
    let data = Bytes::from_static(&[b'A'; 100]);
    let mut plaintext = std::vec![u8::from(Pid::NoLayer3)];
    plaintext.extend_from_slice(&data);
    let compressed = Bytes::from(compress(&plaintext).expect("100 of one byte compress"));
    assert_eq!(compressed.len(), 23);
    let session = CompressSession::new();
    let sent = |longest| session.compress_outbound(Pid::NoLayer3, &[&data], longest, 4);
    let batch = |frames| Some(Batch { writes: 1, frames });
    assert_eq!(sent(23), batch(std::vec![(Pid::CompressedFinal, compressed.clone())]));
    assert_eq!(
        sent(22),
        batch(std::vec![
            (Pid::CompressedMore, compressed.slice(..22)),
            (Pid::CompressedFinal, compressed.slice(22..)),
        ])
    );
    assert_eq!(
        sent(10),
        batch(std::vec![
            (Pid::CompressedMore, compressed.slice(..10)),
            (Pid::CompressedMore, compressed.slice(10..20)),
            (Pid::CompressedFinal, compressed.slice(20..)),
        ])
    );
}

#[test]
fn a_batch_of_more_frames_than_the_window_is_not_compressed() {
    let data = Bytes::from_static(&[b'A'; 100]);
    let session = CompressSession::new();
    let frames = |window| {
        let batch = session.compress_outbound(Pid::NoLayer3, &[&data], 10, window)?;
        Some(batch.frames.len())
    };
    assert_eq!((frames(3), frames(2)), (Some(3), None));
}

fn counted_lines(len: usize) -> Bytes {
    (0..).flat_map(|n: u32| std::format!("{n}\r").into_bytes()).take(len).collect()
}

#[test]
fn two_writes_that_fit_one_batch_are_sent_as_one() {
    let mut plaintext = std::vec![u8::from(Pid::NoLayer3)];
    plaintext.extend_from_slice(&[b'A'; 100]);
    let compressed = Bytes::from(compress(&plaintext).expect("100 of one byte compress"));
    let writes = [&[b'A'; 40][..], &[b'A'; 60]];
    assert_eq!(
        CompressSession::new().compress_outbound(Pid::NoLayer3, &writes, 256, 4),
        Some(Batch { writes: 2, frames: std::vec![(Pid::CompressedFinal, compressed)] })
    );
}

#[test]
fn a_write_that_would_take_the_batch_past_the_window_is_left() {
    let lines = counted_lines(300);
    let mut plaintext = std::vec![u8::from(Pid::NoLayer3)];
    plaintext.extend_from_slice(&lines[..200]);
    let compressed = Bytes::from(compress(&plaintext).expect("counted lines compress"));
    let writes = [&lines[..100], &lines[100..200], &lines[200..]];
    assert_eq!(
        CompressSession::new().compress_outbound(Pid::NoLayer3, &writes, 40, 3),
        Some(Batch {
            writes: 2,
            frames: std::vec![
                (Pid::CompressedMore, compressed.slice(..40)),
                (Pid::CompressedMore, compressed.slice(40..80)),
                (Pid::CompressedFinal, compressed.slice(80..)),
            ],
        })
    );
}

#[test]
fn a_batch_is_at_most_8192_octets_with_its_pid() {
    let taken = |lengths: &[usize]| {
        let writes: Vec<_> = lengths.iter().map(|&length| std::vec![b'A'; length]).collect();
        let batch = CompressSession::new().compress_outbound(Pid::NoLayer3, &writes, 256, 4)?;
        Some(batch.writes)
    };
    assert_eq!(taken(&[4000, 4191]), Some(2));
    assert_eq!(taken(&[4000, 4192]), Some(1));
    assert_eq!(taken(&[8191]), Some(1));
    assert_eq!(taken(&[8192]), None);
}

#[test]
fn writes_too_short_to_compress_alone_are_compressed_together() {
    let mut plaintext = std::vec![u8::from(Pid::NoLayer3)];
    plaintext.extend_from_slice(&[b'A'; 30]);
    let compressed = Bytes::from(compress(&plaintext).expect("30 of one byte compress"));
    let sent =
        |writes: &[&[u8]]| CompressSession::new().compress_outbound(Pid::NoLayer3, writes, 256, 4);
    assert_eq!(sent(&[&[b'A'; 10]]), None);
    assert_eq!(
        sent(&[&[b'A'; 10], &[b'A'; 10], &[b'A'; 10]]),
        Some(Batch { writes: 3, frames: std::vec![(Pid::CompressedFinal, compressed)] })
    );
}

#[test]
fn a_first_write_too_long_for_the_window_is_not_compressed_with_the_next() {
    let lines = counted_lines(200);
    let writes = [&lines[..100], &lines[100..]];
    assert_eq!(CompressSession::new().compress_outbound(Pid::NoLayer3, &writes, 10, 3), None);
}

#[test]
fn a_write_no_shorter_compressed_is_not_compressed() {
    let data = Bytes::from_static(&[b'A'; 10]);
    assert_eq!(CompressSession::new().compress_outbound(Pid::NoLayer3, &[&data], 256, 4), None);
}

/// A first piece longer than the limit is refused and not kept.
#[test]
fn a_first_piece_past_the_accumulate_limit_is_refused() {
    let mut session = CompressSession::new();
    let past_the_limit = Bytes::from(std::vec![0u8; MAX_ACCUMULATE + 1]);
    assert_eq!(
        session.decompress_inbound(Pid::CompressedMore, past_the_limit),
        DecompressResult::Error(Error::OutputTooLarge)
    );
    assert!(!session.is_accumulating());
}

/// A batch that inflates to nothing lacks its PID byte and is refused.
#[test]
fn a_batch_that_inflates_to_nothing_is_refused() {
    let mut session = CompressSession::new();
    let empty_stream = Bytes::from_static(&[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    assert_eq!(
        session.decompress_inbound(Pid::CompressedFinal, empty_stream),
        DecompressResult::Error(Error::DecompressFailed)
    );
}

/// A stream that inflates past one piece, up to the whole bound,
/// comes back whole.
#[test]
fn a_stream_that_inflates_to_the_whole_bound_comes_back_whole() {
    let data: Vec<u8> = (0..=250u8).cycle().take(MAX_DECOMPRESS_OUTPUT).collect();
    let compressed = compress(&data).expect("a repeating pattern compresses");
    assert_eq!(decompress(&compressed, MAX_DECOMPRESS_OUTPUT), Ok(data));
}

/// A batch of exactly the limit is taken.  The stream is one stored
/// block (RFC 1950, RFC 1951): 0xF0 then 65524 'A's, 65536 bytes in
/// all.  Its Adler-32, 0x054A01B4, was computed by Python's
/// zlib.adler32.
#[test]
fn a_batch_of_exactly_the_accumulate_limit_is_decompressed() {
    let mut stream = std::vec![0x78, 0x01, 0x01, 0xF5, 0xFF, 0x0A, 0x00, 0xF0];
    stream.extend_from_slice(&[b'A'; 65524]);
    stream.extend_from_slice(&[0x05, 0x4A, 0x01, 0xB4]);
    assert_eq!(stream.len(), MAX_ACCUMULATE);
    let mut session = CompressSession::new();
    assert_eq!(
        session.decompress_inbound(Pid::CompressedFinal, Bytes::from(stream)),
        DecompressResult::Decompressed(Pid::NoLayer3, Bytes::from(std::vec![b'A'; 65524]))
    );
}

/// A frame outside the batch cuts it off: the batch is lost and the
/// frame is delivered (AX.25 2.2 C6.3.2, as for segments).
#[test]
fn a_frame_outside_a_batch_cuts_it_off_and_is_delivered() {
    let mut session = CompressSession::new();
    assert_eq!(
        session.decompress_inbound(Pid::CompressedMore, Bytes::from_static(b"frag")),
        DecompressResult::Accumulating
    );
    assert_eq!(
        session.decompress_inbound(Pid::NoLayer3, Bytes::from_static(b"text")),
        DecompressResult::Abandoned {
            lost: Error::Interleaving,
            then: Bytes::from_static(b"text"),
        }
    );
    assert!(!session.is_accumulating());
}

#[test]
fn a_write_under_another_pid_is_not_compressed() {
    let data = Bytes::from(std::vec![b'A'; 300]);
    let writes = [&data, &data];
    assert_eq!(CompressSession::new().compress_outbound(Pid::NetRom, &writes, 256, 4), None);
}

#[test]
fn a_batch_is_read_under_the_pid_its_first_byte_names() {
    let mut plaintext = std::vec![u8::from(Pid::NetRom)];
    plaintext.extend_from_slice(&[b'A'; 300]);
    let compressed = compress(&plaintext).expect("300 of one byte compress");
    assert_eq!(
        CompressSession::new().decompress_inbound(Pid::CompressedFinal, Bytes::from(compressed)),
        DecompressResult::Decompressed(Pid::NetRom, Bytes::from(std::vec![b'A'; 300]))
    );
}

#[test]
fn a_reset_session_drops_what_it_was_accumulating() {
    let mut session = CompressSession::new();
    let fragment = compress(b"hello world hello world hello world hello world").unwrap();
    assert_eq!(
        session.decompress_inbound(Pid::CompressedMore, Bytes::from(fragment)),
        DecompressResult::Accumulating
    );
    assert!(session.is_accumulating());
    session.reset();
    assert!(!session.is_accumulating());
}
