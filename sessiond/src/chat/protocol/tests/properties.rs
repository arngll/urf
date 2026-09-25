// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

fn frame() -> impl Strategy<Value = Frame> {
    let kind = prop::sample::select(vec![
        (FrameType::Join, 3),
        (FrameType::Leave, 3),
        (FrameType::NodeLink, 3),
        (FrameType::NodeUnlink, 1),
        (FrameType::Data, 2),
        (FrameType::Send, 3),
        (FrameType::Topic, 2),
        (FrameType::UserInfo, 3),
        (FrameType::Keepalive, 2),
        (FrameType::Poll, 1),
        (FrameType::PollResp, 1),
    ]);
    (kind, "[A-Z][A-Z0-9]{0,5}", 0u8..=15).prop_flat_map(|((frame_type, count), call, ssid)| {
        let node = station::Id::parse(&format!("{call}-{ssid}")).unwrap();
        let trailing = if count == 1 { "[A-Z][A-Z0-9]{0,5}" } else { "[^\r]{0,128}" };
        (prop::collection::vec("[A-Za-z0-9]{1,10}", count - 1), trailing).prop_map(
            move |(mut fields, last)| {
                fields.push(last);
                Frame { frame_type, node: node.clone(), fields }
            },
        )
    })
}

#[test]
#[ignore]
fn final_fields_preserve_spaces() {
    let node = id("N1");
    let user = id("W1AW");
    for original in [
        frame_join(&node, &user, "Hiram", "New York"),
        frame_leave(&node, &user, "Hiram", "New York"),
        frame_user_info(&node, &user, "Hiram", "New York"),
        frame_topic(&node, &user, "Packet radio"),
    ] {
        assert_eq!(Frame::parse(&original.encode()), Some(original));
    }
}

#[test]
fn handshake_prefix_preserves_suffix() {
    assert_eq!(LinkMessage::parse(b"OK connected"), Some(LinkMessage::from("OK connected")));
    assert_eq!(LinkMessage::parse(b"*RTL extra"), Some(LinkMessage::from("*RTL extra")));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn frame_round_trip(original in frame()) {
        prop_assert_eq!(Frame::parse(&original.encode()), Some(original));
    }

    #[test]
    #[ignore]
    fn link_frame_round_trip(frame in frame()) {
        let original = LinkMessage::Frame(frame);
        let encoded = original.encode();
        prop_assert_eq!(LinkMessage::parse(encoded.strip_suffix(b"\r").unwrap()), Some(original));
    }

    #[test]
    #[ignore]
    fn frame_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = Frame::parse(&input);
    }

    #[test]
    #[ignore]
    fn marked_frame_arbitrary_input(kind in any::<u8>(), input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let mut bytes = vec![FORMAT, kind];
        bytes.extend(input);
        let _ = Frame::parse(&bytes);
    }

    #[test]
    fn handshake_round_trip(text in "[^\u{1}\r]{1,128}") {
        let original = LinkMessage::Handshake(text);
        let encoded = original.encode();
        let line = encoded.strip_suffix(b"\r").unwrap();
        prop_assert_eq!(LinkMessage::parse(line), Some(original));
    }

    #[test]
    fn handshake_prefix_round_trip(prefix in prop::sample::select(vec!["OK", "*RTL"]), suffix in "[^\r]{1,128}") {
        let original = LinkMessage::Handshake(format!("{prefix}{suffix}"));
        let encoded = original.encode();
        let line = encoded.strip_suffix(b"\r").unwrap();
        prop_assert_eq!(LinkMessage::parse(line), Some(original));
    }

    #[test]
    fn link_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = LinkMessage::parse(&input);
    }
}
