// SPDX-License-Identifier: ISC

//! Round-trip and never-panic properties of segmentation and header
//! compression, the two layers between a session's data and its
//! frames.

use bytes::Bytes;
use proptest::prelude::*;

use super::compress::{Batch, CompressSession, DecompressResult};
use super::segment::{Error, ReassembleResult, SegmentSession};
use crate::tests::strategy;
use urf_protocol::ax25::Pid;

/// Data a session might send: random bytes, which do not compress,
/// and runs of a short pattern, which do.
fn data() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        prop::collection::vec(any::<u8>(), 0..2048),
        (prop::collection::vec(any::<u8>(), 1..8), 0usize..512)
            .prop_map(|(pattern, times)| pattern.repeat(times)),
    ]
}

fn frames() -> impl Strategy<Value = Vec<(Pid, Bytes)>> {
    let segment = (any::<bool>(), 0u8..4, prop::collection::vec(any::<u8>(), 0..4)).prop_map(
        |(first, remaining, rest)| {
            let mut info = vec![u8::from(first) << 7 | remaining];
            info.extend(rest);
            (Pid::SegmentationFragment, Bytes::from(info))
        },
    );
    let any_frame = (any::<u8>().prop_map(Pid::from), prop::collection::vec(any::<u8>(), 0..4))
        .prop_map(|(pid, info)| (pid, Bytes::from(info)));
    prop::collection::vec(prop_oneof![4 => segment, 1 => any_frame], 0..32)
}

fn unit_ending_with(frames: &[(Pid, Bytes)]) -> Option<(Pid, Bytes)> {
    let mut pieces = Vec::new();
    for (k, (pid, info)) in frames.iter().rev().enumerate() {
        if *pid != Pid::SegmentationFragment {
            return None;
        }
        let (&control, rest) = info.split_first()?;
        if usize::from(control & 0x7f) != k {
            return None;
        }
        if control & 0x80 == 0 {
            pieces.push(rest);
            continue;
        }
        let (&original, first) = rest.split_first()?;
        pieces.push(first);
        return Some((
            Pid::from(original),
            Bytes::from(pieces.into_iter().rev().collect::<Vec<_>>().concat()),
        ));
    }
    None
}

fn delivered(result: ReassembleResult) -> Option<(Pid, Bytes)> {
    match result {
        ReassembleResult::Data(pid, data) | ReassembleResult::Reassembled(pid, data) => {
            Some((pid, data))
        }
        ReassembleResult::Abandoned { then, .. } => then,
        ReassembleResult::Accumulating | ReassembleResult::Error(_) => None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn segments_fit_their_frames_and_reassemble_to_the_whole(
        data in data(),
        max_info_len in 3u16..=512,
        pid in any::<u8>().prop_map(Pid::from),
    ) {
        let segmented = SegmentSession::new().segment_outbound(pid, &data, max_info_len);
        if pid == Pid::SegmentationFragment {
            prop_assert_eq!(segmented, Err(Error::FragmentPid));
            return Ok(());
        }
        let Ok(segments) = segmented else {
            return Ok(());
        };
        prop_assert!(segments.iter().all(|(_, s)| s.len() <= usize::from(max_info_len)));
        let mut session = SegmentSession::new();
        let results: Vec<_> = segments
            .into_iter()
            .map(|(pid, segment)| session.reassemble_inbound(pid, segment))
            .collect();
        let (last, rest) = results.split_last().expect("at least one segment");
        prop_assert!(rest.iter().all(|r| *r == ReassembleResult::Accumulating));
        let whole = Bytes::from(data);
        prop_assert!(
            *last == ReassembleResult::Data(pid, whole.clone())
                || *last == ReassembleResult::Reassembled(pid, whole),
            "{last:?}"
        );
    }

    #[test]
    fn what_is_delivered_is_the_frame_or_the_unit_its_segments_count_down_to(
        frames in frames(),
    ) {
        let mut session = SegmentSession::new();
        for (i, (pid, info)) in frames.iter().enumerate() {
            let expected = if *pid == Pid::SegmentationFragment {
                unit_ending_with(&frames[..=i])
            } else {
                Some((*pid, info.clone()))
            };
            prop_assert_eq!(delivered(session.reassemble_inbound(*pid, info.clone())), expected);
        }
    }

    #[test]
    fn what_is_compressed_decompresses_to_what_was_sent(
        writes in prop::collection::vec(data(), 1..=8),
        max_info_len in 16usize..=512,
        window in 1u8..=127,
    ) {
        let sent =
            CompressSession::new().compress_outbound(Pid::NoLayer3, &writes, max_info_len, window);
        if let Some(Batch { writes: taken, frames }) = sent {
            prop_assert!((1..=writes.len()).contains(&taken));
            let whole = Bytes::from(writes[..taken].concat());
            prop_assert!(whole.len() < 8192);
            prop_assert!(frames.len() <= usize::from(window));
            prop_assert!(frames.iter().all(|(_, piece)| piece.len() <= max_info_len));
            let mut session = CompressSession::new();
            let mut received: Vec<_> = frames
                .into_iter()
                .map(|(pid, piece)| session.decompress_inbound(pid, piece))
                .collect();
            prop_assert_eq!(
                received.pop(),
                Some(DecompressResult::Decompressed(Pid::NoLayer3, whole))
            );
            prop_assert!(received.iter().all(|r| *r == DecompressResult::Accumulating));
        }
    }

    #[test]
    fn any_segments_or_compressed_pieces_are_taken_or_refused(
        pieces in prop::collection::vec(
            (any::<u8>().prop_map(Pid::from), prop::collection::vec(any::<u8>(), 0..300)),
            0..8,
        ),
    ) {
        let mut segments = SegmentSession::new();
        let mut compressed = CompressSession::new();
        for (pid, piece) in pieces {
            let piece = Bytes::from(piece);
            let _ = segments.reassemble_inbound(pid, piece.clone());
            let _ = compressed.decompress_inbound(pid, piece);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn the_shortest_piece_is_the_least_that_holds_a_packet(len in 1usize..=32_639) {
        let shortest = SegmentSession::shortest_piece(len);
        let holds = |piece: usize| len <= SegmentSession::largest_unit(u16::try_from(piece).unwrap());
        prop_assert!(holds(shortest));
        prop_assert!(shortest == 3 || !holds(shortest - 1));
    }
}
