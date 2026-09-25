// SPDX-License-Identifier: MIT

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
    assert_eq!(first[1], Pid::NoLayer3.to_byte());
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
    let first = Bytes::from(vec![0x81, Pid::NoLayer3.to_byte(), b'A']);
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
fn non_segment_while_reassembling_is_error() {
    let mut ss = SegmentSession::new();
    // Start reassembly.
    let first = Bytes::from(vec![0x81, Pid::NoLayer3.to_byte(), b'A']);
    assert_eq!(
        ss.reassemble_inbound(Pid::SegmentationFragment, first),
        ReassembleResult::Accumulating,
    );

    // Non-segment frame interrupts — error.
    assert_eq!(
        ss.reassemble_inbound(Pid::NoLayer3, Bytes::from_static(b"oops")),
        ReassembleResult::Error(Error::CountMismatch),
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
    assert_eq!(
        ss.segment_outbound(Pid::NoLayer3, &data, 3),
        Err(Error::TooLarge),
    );
}

#[test]
fn preserves_original_pid() {
    let ss = SegmentSession::new();
    let data = vec![b'N'; 20];
    let segments = ss.segment_outbound(Pid::NetRom, &data, 10).unwrap();

    // First segment has the NetRom PID in byte 1.
    assert_eq!(segments[0].1[1], Pid::NetRom.to_byte());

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
