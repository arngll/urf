// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn passthrough_when_data_fits() {
    let ss = SegmentSession::new();
    let data = b"hello";
    let result = ss.segment_outbound(Pid::NoLayer3, data, 256).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, Pid::NoLayer3);
    assert_eq!(&result[0].1[..], b"hello");
}

#[test]
fn segment_splits_large_payload() {
    let ss = SegmentSession::new();
    // max_info_len = 10, data = 20 bytes.
    // First segment: 10 - 2 (header) = 8 bytes of data.
    // Continuations: 10 - 1 (header) = 9 bytes each.
    // Remaining after first: 12, needs 2 continuations (9 + 3).
    // Total: 3 segments.
    let data = b"01234567890123456789";
    let segments = ss.segment_outbound(Pid::NoLayer3, data, 10).unwrap();
    assert_eq!(segments.len(), 3);

    // All segments have PID 0x08.
    for (pid, _) in &segments {
        assert_eq!(*pid, Pid::SegmentationFragment);
    }

    // First segment: F=1, remaining=2, original PID=0xF0.
    let first = &segments[0].1;
    assert_eq!(first[0] & 0x80, 0x80, "F=1");
    assert_eq!(first[0] & 0x7F, 2, "2 segments remaining");
    assert_eq!(first[1], u8::from(Pid::NoLayer3));
    assert_eq!(&first[2..], b"01234567");

    // Second: F=0, remaining=1.
    let second = &segments[1].1;
    assert_eq!(second[0] & 0x80, 0, "F=0");
    assert_eq!(second[0] & 0x7F, 1);
    assert_eq!(&second[1..], b"890123456");

    // Third: F=0, remaining=0.
    let third = &segments[2].1;
    assert_eq!(third[0] & 0x80, 0, "F=0");
    assert_eq!(third[0] & 0x7F, 0, "last segment");
    assert_eq!(&third[1..], b"789");
}

#[test]
fn segment_reassemble_roundtrip() {
    let ss = SegmentSession::new();
    let original = b"The quick brown fox jumps over the lazy dog!!!!";
    let segments = ss.segment_outbound(Pid::NetRom, original, 12).unwrap();
    assert!(segments.len() > 1);

    let mut rs = SegmentSession::new();
    let mut result = None;
    for (pid, data) in segments {
        match rs.reassemble_inbound(pid, data) {
            ReassembleResult::Accumulating => {}
            ReassembleResult::Reassembled(pid, payload) => {
                result = Some((pid, payload));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
    let (pid, payload) = result.expect("should have reassembled");
    assert_eq!(pid, Pid::NetRom);
    assert_eq!(&payload[..], original);
}

#[test]
fn reassemble_passthrough_non_segment() {
    let mut ss = SegmentSession::new();
    match ss.reassemble_inbound(Pid::NoLayer3, Bytes::from_static(b"hello")) {
        ReassembleResult::Data(pid, data) => {
            assert_eq!(pid, Pid::NoLayer3);
            assert_eq!(&data[..], b"hello");
        }
        other => panic!("expected Data, got {other:?}"),
    }
}

#[test]
fn reassemble_continuation_without_first_is_error() {
    let mut ss = SegmentSession::new();
    // F=0, remaining=1 — but no first segment received.
    let data = Bytes::from_static(&[0x01, b'x']);
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, data),
        ReassembleResult::Error(Error::NoActiveReassembly),
    );
}

#[test]
fn reassemble_truncated_header() {
    let mut ss = SegmentSession::new();
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, Bytes::new()),
        ReassembleResult::Error(Error::HeaderTruncated),
    );
}

#[test]
fn reassemble_first_segment_truncated_no_pid() {
    let mut ss = SegmentSession::new();
    // F=1 but only 1 byte (no original PID).
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, Bytes::from_static(&[0x81])),
        ReassembleResult::Error(Error::HeaderTruncated),
    );
}

#[test]
fn reset_clears_partial_reassembly() {
    let mut ss = SegmentSession::new();
    // First segment with remaining=1.
    let first = Bytes::from(vec![0x81, u8::from(Pid::NoLayer3), b'A']);
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, first),
        ReassembleResult::Accumulating,
    );
    assert!(ss.is_accumulating());

    ss.reset();
    assert!(!ss.is_accumulating());

    // Normal frame should work after reset.
    match ss.reassemble_inbound(Pid::NoLayer3, Bytes::from_static(b"ok")) {
        ReassembleResult::Data(pid, data) => {
            assert_eq!(pid, Pid::NoLayer3);
            assert_eq!(&data[..], b"ok");
        }
        other => panic!("expected Data after reset, got {other:?}"),
    }
}

#[test]
fn a_frame_that_is_not_a_segment_cuts_off_the_unit_and_is_delivered() {
    let mut ss = SegmentSession::new();
    let first = Bytes::from(vec![0x81, u8::from(Pid::NoLayer3), b'A']);
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, first),
        ReassembleResult::Accumulating,
    );
    assert_eq!(
        ss.reassemble_inbound(Pid::NoLayer3, Bytes::from_static(b"oops")),
        ReassembleResult::Abandoned {
            lost: Error::CutOff,
            then: Some((Pid::NoLayer3, Bytes::from_static(b"oops"))),
        },
    );
    assert!(!ss.is_accumulating());
}

#[test]
fn a_first_segment_while_reassembling_cuts_off_the_unit_and_starts_its_own() {
    let mut ss = SegmentSession::new();
    let first = Bytes::from(vec![0x81, u8::from(Pid::NoLayer3), b'A']);
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, first),
        ReassembleResult::Accumulating,
    );
    let second_first = Bytes::from(vec![0x81, u8::from(Pid::NetRom), b'B']);
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, second_first),
        ReassembleResult::Abandoned { lost: Error::CutOff, then: None },
    );
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, Bytes::from_static(&[0x00, b'C'])),
        ReassembleResult::Reassembled(Pid::NetRom, Bytes::from_static(b"BC")),
    );
}

#[test]
fn a_whole_first_segment_while_reassembling_cuts_off_the_unit_and_is_delivered() {
    let mut ss = SegmentSession::new();
    let first = Bytes::from(vec![0x81, u8::from(Pid::NoLayer3), b'A']);
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, first),
        ReassembleResult::Accumulating,
    );
    let whole = Bytes::from(vec![0x80, u8::from(Pid::NoLayer3), b'D']);
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, whole),
        ReassembleResult::Abandoned {
            lost: Error::CutOff,
            then: Some((Pid::NoLayer3, Bytes::from_static(b"D"))),
        },
    );
    assert!(!ss.is_accumulating());
}

#[test]
fn boundary_data_exactly_n1() {
    let ss = SegmentSession::new();
    let data = vec![b'A'; 256];
    let result = ss.segment_outbound(Pid::NoLayer3, &data, 256).unwrap();
    assert_eq!(result.len(), 1, "exactly N1 should not segment");
    assert_eq!(result[0].0, Pid::NoLayer3);
}

#[test]
fn boundary_data_n1_plus_one() {
    let ss = SegmentSession::new();
    let data = vec![b'A'; 257];
    let segments = ss.segment_outbound(Pid::NoLayer3, &data, 256).unwrap();
    assert_eq!(segments.len(), 2, "N1+1 should split into 2 segments");

    // Roundtrip.
    let mut rs = SegmentSession::new();
    let mut result = None;
    for (pid, seg_data) in segments {
        match rs.reassemble_inbound(pid, seg_data) {
            ReassembleResult::Reassembled(pid, payload) => result = Some((pid, payload)),
            ReassembleResult::Accumulating => {}
            other => panic!("unexpected: {other:?}"),
        }
    }
    let (pid, payload) = result.unwrap();
    assert_eq!(pid, Pid::NoLayer3);
    assert_eq!(&payload[..], &data[..]);
}

#[test]
fn too_large_returns_error() {
    let ss = SegmentSession::new();
    // max_info_len = 3 → first capacity = 1, cont capacity = 2.
    // 128 * 2 + 1 = 257 bytes would need 129 segments > 128.
    let data = vec![b'X'; 257];
    assert_eq!(ss.segment_outbound(Pid::NoLayer3, &data, 3), Err(Error::TooLarge),);
}

#[test]
fn preserves_original_pid() {
    let ss = SegmentSession::new();
    let data = vec![b'N'; 20];
    let segments = ss.segment_outbound(Pid::NetRom, &data, 10).unwrap();

    // First segment has the NetRom PID in byte 1.
    assert_eq!(segments[0].1[1], u8::from(Pid::NetRom));

    // Roundtrip preserves PID.
    let mut rs = SegmentSession::new();
    let mut final_pid = None;
    for (pid, seg_data) in segments {
        if let ReassembleResult::Reassembled(pid, _) = rs.reassemble_inbound(pid, seg_data) {
            final_pid = Some(pid);
        }
    }
    assert_eq!(final_pid, Some(Pid::NetRom));
}

const SEGMENTS_OF_255: [&[u8]; 128] = [
    b"\xff\xf0A",
    b"\x7eAA",
    b"\x7dAA",
    b"\x7cAA",
    b"\x7bAA",
    b"\x7aAA",
    b"\x79AA",
    b"\x78AA",
    b"\x77AA",
    b"\x76AA",
    b"\x75AA",
    b"\x74AA",
    b"\x73AA",
    b"\x72AA",
    b"\x71AA",
    b"\x70AA",
    b"\x6fAA",
    b"\x6eAA",
    b"\x6dAA",
    b"\x6cAA",
    b"\x6bAA",
    b"\x6aAA",
    b"\x69AA",
    b"\x68AA",
    b"\x67AA",
    b"\x66AA",
    b"\x65AA",
    b"\x64AA",
    b"\x63AA",
    b"\x62AA",
    b"\x61AA",
    b"\x60AA",
    b"\x5fAA",
    b"\x5eAA",
    b"\x5dAA",
    b"\x5cAA",
    b"\x5bAA",
    b"\x5aAA",
    b"\x59AA",
    b"\x58AA",
    b"\x57AA",
    b"\x56AA",
    b"\x55AA",
    b"\x54AA",
    b"\x53AA",
    b"\x52AA",
    b"\x51AA",
    b"\x50AA",
    b"\x4fAA",
    b"\x4eAA",
    b"\x4dAA",
    b"\x4cAA",
    b"\x4bAA",
    b"\x4aAA",
    b"\x49AA",
    b"\x48AA",
    b"\x47AA",
    b"\x46AA",
    b"\x45AA",
    b"\x44AA",
    b"\x43AA",
    b"\x42AA",
    b"\x41AA",
    b"\x40AA",
    b"\x3fAA",
    b"\x3eAA",
    b"\x3dAA",
    b"\x3cAA",
    b"\x3bAA",
    b"\x3aAA",
    b"\x39AA",
    b"\x38AA",
    b"\x37AA",
    b"\x36AA",
    b"\x35AA",
    b"\x34AA",
    b"\x33AA",
    b"\x32AA",
    b"\x31AA",
    b"\x30AA",
    b"\x2fAA",
    b"\x2eAA",
    b"\x2dAA",
    b"\x2cAA",
    b"\x2bAA",
    b"\x2aAA",
    b"\x29AA",
    b"\x28AA",
    b"\x27AA",
    b"\x26AA",
    b"\x25AA",
    b"\x24AA",
    b"\x23AA",
    b"\x22AA",
    b"\x21AA",
    b"\x20AA",
    b"\x1fAA",
    b"\x1eAA",
    b"\x1dAA",
    b"\x1cAA",
    b"\x1bAA",
    b"\x1aAA",
    b"\x19AA",
    b"\x18AA",
    b"\x17AA",
    b"\x16AA",
    b"\x15AA",
    b"\x14AA",
    b"\x13AA",
    b"\x12AA",
    b"\x11AA",
    b"\x10AA",
    b"\x0fAA",
    b"\x0eAA",
    b"\x0dAA",
    b"\x0cAA",
    b"\x0bAA",
    b"\x0aAA",
    b"\x09AA",
    b"\x08AA",
    b"\x07AA",
    b"\x06AA",
    b"\x05AA",
    b"\x04AA",
    b"\x03AA",
    b"\x02AA",
    b"\x01AA",
    b"\x00AA",
];

#[test]
fn exactly_128_segments_preserve_every_control_octet() {
    assert_eq!(
        SegmentSession::new().segment_outbound(Pid::NoLayer3, &[b'A'; 255], 3),
        Ok(SEGMENTS_OF_255
            .into_iter()
            .map(|bytes| (Pid::SegmentationFragment, Bytes::from_static(bytes)))
            .collect()),
    );
}

#[test]
fn n1_two_refuses_a_payload_requiring_segmentation() {
    assert_eq!(
        SegmentSession::new().segment_outbound(Pid::NoLayer3, b"ABC", 2),
        Err(Error::TooLarge),
    );
}

#[test]
fn a_first_segment_cut_short_while_reassembling_is_its_own_error() {
    let mut ss = SegmentSession::new();
    let first = Bytes::from(vec![0x81, u8::from(Pid::NoLayer3), b'A']);
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, first),
        ReassembleResult::Accumulating,
    );
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, Bytes::from_static(&[0x81])),
        ReassembleResult::Error(Error::HeaderTruncated),
    );
    assert!(!ss.is_accumulating());
}

fn segment(info: &'static [u8]) -> Bytes {
    Bytes::from_static(info)
}

#[test]
fn continuations_counting_down_to_zero_reassemble_the_unit() {
    let mut ss = SegmentSession::new();
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(b"\x82\xf0A")),
        ReassembleResult::Accumulating,
    );
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(b"\x01B")),
        ReassembleResult::Accumulating,
    );
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(b"\x00C")),
        ReassembleResult::Reassembled(Pid::NoLayer3, Bytes::from_static(b"ABC")),
    );
}

#[test]
fn a_continuation_after_a_lost_segment_discards_the_unit() {
    let mut ss = SegmentSession::new();
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(b"\x83\xf0A")),
        ReassembleResult::Accumulating,
    );
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(b"\x01C")),
        ReassembleResult::Error(Error::OutOfSequence {
            expected: Remaining::from_bits(2),
            got: Remaining::from_bits(1),
        }),
    );
    assert!(!ss.is_accumulating());
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(b"\x00D")),
        ReassembleResult::Error(Error::NoActiveReassembly),
    );
}

#[test]
fn a_repeated_continuation_count_discards_the_unit() {
    let mut ss = SegmentSession::new();
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(b"\x85\xf0A")),
        ReassembleResult::Accumulating,
    );
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(b"\x04B")),
        ReassembleResult::Accumulating,
    );
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(b"\x04B")),
        ReassembleResult::Error(Error::OutOfSequence {
            expected: Remaining::from_bits(3),
            got: Remaining::from_bits(4),
        }),
    );
    assert!(!ss.is_accumulating());
}

#[test]
fn a_unit_takes_at_most_128_segments() {
    let mut ss = SegmentSession::new();
    let (last, rest) = SEGMENTS_OF_255.split_last().unwrap();
    for info in rest {
        assert_eq!(
            ss.reassemble_inbound(Pid::SegmentationFragment, segment(info)),
            ReassembleResult::Accumulating,
        );
    }
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(last)),
        ReassembleResult::Reassembled(Pid::NoLayer3, Bytes::from_static(&[b'A'; 255])),
    );
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(last)),
        ReassembleResult::Error(Error::NoActiveReassembly),
    );
}

#[test]
fn a_continuation_repeated_in_a_128_segment_unit_discards_it() {
    let mut ss = SegmentSession::new();
    for info in &SEGMENTS_OF_255[..64] {
        assert_eq!(
            ss.reassemble_inbound(Pid::SegmentationFragment, segment(info)),
            ReassembleResult::Accumulating,
        );
    }
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, segment(SEGMENTS_OF_255[63])),
        ReassembleResult::Error(Error::OutOfSequence {
            expected: Remaining::from_bits(0x3f),
            got: Remaining::from_bits(0x40),
        }),
    );
}

#[test]
fn the_largest_unit_fills_every_segment_and_one_more_octet_is_too_many() {
    let session = SegmentSession::new();
    assert_eq!(SegmentSession::largest_unit(256), 32_639);
    let fits = session.segment_outbound(Pid::NoLayer3, &vec![0; 32_639], 256);
    assert_eq!(fits.map(|segments| segments.len()), Ok(128));
    assert_eq!(
        session.segment_outbound(Pid::NoLayer3, &vec![0; 32_640], 256),
        Err(Error::TooLarge)
    );
}

#[test]
fn a_frame_with_no_room_for_a_segment_carries_only_what_fits_it_whole() {
    let session = SegmentSession::new();
    assert_eq!(SegmentSession::largest_unit(2), 2);
    assert_eq!(session.segment_outbound(Pid::NoLayer3, b"abc", 2), Err(Error::TooLarge));
}
