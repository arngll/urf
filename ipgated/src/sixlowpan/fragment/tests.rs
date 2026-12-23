// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use proptest::prelude::*;
use urf::codec::ipv6::{self, FlowLabel, Header};
use urf::types::arngll::Address;
use urf::wire::arngll::Destination;

use super::*;

fn ham(callsign: &str) -> Address {
    Address::parse(callsign).unwrap()
}

fn to_n6drc() -> Destination {
    Destination::Station(ham("N6DRC"))
}

fn header(next_header: u8) -> Header {
    Header {
        traffic_class: 0,
        flow_label: FlowLabel::new(0).unwrap(),
        next_header,
        hop_limit: 64,
        src: "fe80::48:edff:fe96:0".parse().unwrap(),
        dst: "fe80::5c:acff:fe70:f800".parse().unwrap(),
    }
}

fn echo(length: usize) -> Vec<u8> {
    let payload: Vec<u8> = (0..length).map(|n| u8::try_from(n % 251).unwrap()).collect();
    ipv6::write_header(&header(58), &payload)
}

fn cut_for(packet: &[u8], room: usize) -> Vec<Vec<u8>> {
    cut(packet, ham("KZ2X"), to_n6drc(), room, 0x1234).unwrap()
}

fn heard(
    reassembly: &mut Reassembly,
    now: Instant,
    frame: &[u8],
) -> Result<Option<Vec<u8>>, Error> {
    reassembly.heard(now, frame, ham("KZ2X"), to_n6drc())
}

#[test]
fn a_full_sized_packet_is_cut_into_aligned_fragments() {
    let packet = echo(1240);
    let frames = cut_for(&packet, 256);
    let payload = &packet[40..];
    let first = [&[0xC5, 0x00, 0x12, 0x34, 0x7A, 0x33, 0x3A][..], &payload[..248]].concat();
    assert_eq!(frames[0], first);
    for (n, offset) in [36u8, 67, 98, 129].into_iter().enumerate() {
        let from = 248 * (n + 1);
        let later = [&[0xE5, 0x00, 0x12, 0x34, offset][..], &payload[from..from + 248]].concat();
        assert_eq!(frames[n + 1], later);
    }
    assert_eq!(frames.len(), 5);
}

#[test]
fn a_packet_that_fits_goes_whole_and_compressed() {
    let packet = echo(8);
    let compressed =
        crate::sixlowpan::compress(&header(58), &packet[40..], ham("KZ2X"), to_n6drc());
    assert_eq!(cut_for(&packet, 256), vec![compressed]);
}

#[test]
fn no_frame_too_small_for_the_compressed_header_is_cut() {
    assert_eq!(cut(&echo(100), ham("KZ2X"), to_n6drc(), 6, 1), None);
}

#[test]
fn fragments_in_any_order_come_out_whole() {
    let packet = echo(1240);
    let frames = cut_for(&packet, 256);
    let (mut reassembly, now) = (Reassembly::default(), Instant::now());
    for frame in frames[1..].iter().rev() {
        assert_eq!(heard(&mut reassembly, now, frame), Ok(None));
    }
    assert_eq!(heard(&mut reassembly, now, &frames[0]), Ok(Some(packet)));
    assert_eq!(reassembly.deadline(), None);
}

#[test]
fn a_fragment_heard_twice_is_taken_once() {
    let packet = echo(600);
    let frames = cut_for(&packet, 256);
    let (mut reassembly, now) = (Reassembly::default(), Instant::now());
    assert_eq!(heard(&mut reassembly, now, &frames[0]), Ok(None));
    assert_eq!(heard(&mut reassembly, now, &frames[0]), Ok(None));
    assert_eq!(heard(&mut reassembly, now, &frames[1]), Ok(None));
    assert_eq!(heard(&mut reassembly, now, &frames[2]), Ok(Some(packet)));
}

#[test]
fn a_differing_overlap_starts_the_datagram_again() {
    let packet = echo(600);
    let frames = cut_for(&packet, 256);
    let (mut reassembly, now) = (Reassembly::default(), Instant::now());
    heard(&mut reassembly, now, &frames[0]).unwrap();
    let mut shorter = frames[1].clone();
    shorter.truncate(5 + 8);
    heard(&mut reassembly, now, &shorter).unwrap();
    assert_eq!(heard(&mut reassembly, now, &frames[1]), Ok(None));
    assert_eq!(heard(&mut reassembly, now, &frames[2]), Ok(None));
    assert_eq!(heard(&mut reassembly, now, &frames[0]), Ok(Some(packet)));
    assert_eq!(reassembly.take_dropped(), 1);
}

#[test]
fn a_datagram_not_whole_in_sixty_seconds_is_dropped() {
    let frames = cut_for(&echo(600), 256);
    let (mut reassembly, t0) = (Reassembly::default(), Instant::now());
    heard(&mut reassembly, t0, &frames[0]).unwrap();
    assert_eq!(reassembly.deadline(), Some(t0 + Duration::from_secs(60)));
    assert_eq!(reassembly.take_dropped(), 0);
    reassembly.tick(t0 + Duration::from_secs(60));
    assert_eq!(reassembly.deadline(), None);
    assert_eq!(reassembly.take_dropped(), 1);
    assert_eq!(reassembly.take_dropped(), 0);
    heard(&mut reassembly, t0 + Duration::from_secs(61), &frames[1]).unwrap();
    assert_eq!(heard(&mut reassembly, t0 + Duration::from_secs(61), &frames[2]), Ok(None));
}

#[test]
fn fragments_of_one_tag_to_two_destinations_are_two_datagrams() {
    let packet = echo(600);
    let frames = cut_for(&packet, 256);
    let (mut reassembly, now) = (Reassembly::default(), Instant::now());
    let elsewhere = Destination::Station(ham("W1AW"));
    reassembly.heard(now, &frames[0], ham("KZ2X"), elsewhere).ok();
    heard(&mut reassembly, now, &frames[1]).unwrap();
    assert_eq!(heard(&mut reassembly, now, &frames[2]), Ok(None));
    assert_eq!(heard(&mut reassembly, now, &frames[0]), Ok(Some(packet)));
}

#[test]
fn the_oldest_datagram_gives_way_past_eight() {
    let (mut reassembly, now) = (Reassembly::default(), Instant::now());
    let frames: Vec<_> =
        (0u16..9).map(|tag| cut(&echo(600), ham("KZ2X"), to_n6drc(), 256, tag).unwrap()).collect();
    for datagram in &frames {
        heard(&mut reassembly, now, &datagram[0]).unwrap();
    }
    assert_eq!(reassembly.take_dropped(), 1);
    heard(&mut reassembly, now, &frames[0][1]).unwrap();
    assert_eq!(heard(&mut reassembly, now, &frames[0][2]), Ok(None));
    heard(&mut reassembly, now, &frames[8][1]).unwrap();
    assert_eq!(heard(&mut reassembly, now, &frames[8][2]), Ok(Some(echo(600))));
}

#[test]
fn what_cannot_be_a_datagram_is_refused() {
    let (mut reassembly, now) = (Reassembly::default(), Instant::now());
    let mut read = |frame: &[u8]| heard(&mut reassembly, now, frame);
    assert_eq!(read(&[0xE0, 0x1E, 0, 1, 0, 1, 2, 3, 4, 5, 6, 7]), Err(Error::Size(30)));
    assert_eq!(read(&[0xE5, 0x14, 0, 1, 0, 1, 2, 3, 4, 5, 6, 7]), Err(Error::Size(1300)));
    assert_eq!(read(&[0xE0, 0x50, 0, 1, 9, 1, 2, 3, 4, 5, 6, 7, 8, 9]), Err(Error::Past));
    assert_eq!(read(&[0xE0, 0x50, 0, 1, 1, 1, 2, 3]), Err(Error::Unaligned));
    assert_eq!(read(&[0x80, 0, 0]), Err(Error::Dispatch(0x80)));
    assert_eq!(read(&[0x50, 0]), Err(Error::Dispatch(0x50)));
    assert_eq!(read(&[0x42, 0]), Err(Error::Dispatch(0x42)));
    assert_eq!(read(&[0xF1, 0]), Err(Error::Dispatch(0xF1)));
    assert_eq!(read(&[0x00, 0]), Err(Error::Dispatch(0x00)));
    assert_eq!(read(&[0xC0]), Err(Error::TooShort(1)));
}

#[test]
fn an_uncompressed_packet_and_a_whole_compressed_one_are_read_at_once() {
    let (mut reassembly, now) = (Reassembly::default(), Instant::now());
    let packet = echo(8);
    let uncompressed = [&[0x41][..], &packet].concat();
    assert_eq!(heard(&mut reassembly, now, &uncompressed), Ok(Some(packet.clone())));
    assert_eq!(heard(&mut reassembly, now, &cut_for(&packet, 256)[0]), Ok(Some(packet)));
}

#[test]
fn a_udp_datagram_in_fragments_takes_its_lengths_from_the_datagram_size() {
    let data: Vec<u8> = (0..500u16).map(|n| u8::try_from(n % 251).unwrap()).collect();
    let length = u16::try_from(8 + data.len()).unwrap().to_be_bytes();
    let udp = [&[0x04, 0xD2, 0x00, 0x35, length[0], length[1], 0xAB, 0xCD][..], &data].concat();
    let packet = ipv6::write_header(&header(17), &udp);
    let frames = cut_for(&packet, 128);
    assert_eq!(&frames[0][4..12], &[0x7E, 0x33, 0xF0, 0x04, 0xD2, 0x00, 0x35, 0xAB]);
    let (mut reassembly, now) = (Reassembly::default(), Instant::now());
    let mut whole = None;
    for frame in frames.iter().rev() {
        whole = heard(&mut reassembly, now, frame).unwrap();
    }
    assert_eq!(whole, Some(packet));
}

#[test]
fn a_first_fragment_that_elides_the_udp_checksum_is_refused() {
    let (mut reassembly, now) = (Reassembly::default(), Instant::now());
    let frame = [0xC0, 0x50, 0, 1, 0x7E, 0x33, 0xF7, 0x12, 1, 2, 3, 4, 5, 6, 7, 8];
    let refused = Err(Error::Header(crate::sixlowpan::Error::ElidedChecksum));
    assert_eq!(heard(&mut reassembly, now, &frame), refused);
}

fn packet() -> impl Strategy<Value = Vec<u8>> {
    let icmp = (8..1240usize).prop_map(echo);
    let udp = proptest::collection::vec(any::<u8>(), 0..1232).prop_map(|data| {
        let length = u16::try_from(8 + data.len()).unwrap().to_be_bytes();
        let udp = [&[0xF0, 0xB1, 0x00, 0x35, length[0], length[1], 1, 2][..], &data].concat();
        ipv6::write_header(&header(17), &udp)
    });
    prop_oneof![icmp, udp]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_packet_cut_for_any_frame_comes_out_whole_in_any_order(
        packet in packet(),
        room in 50..300usize,
        order in any::<u64>(),
    ) {
        let mut frames = cut_for(&packet, room);
        prop_assert!(frames.iter().all(|frame| frame.len() <= room));
        let shift = usize::try_from(order % 64).unwrap() % frames.len();
        frames.rotate_left(shift);
        let (mut reassembly, now) = (Reassembly::default(), Instant::now());
        let mut whole = None;
        for frame in &frames {
            whole = heard(&mut reassembly, now, frame).unwrap();
        }
        prop_assert_eq!(whole, Some(packet));
    }

    #[test]
    fn any_frame_is_part_of_a_datagram_or_is_refused(frames in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..64), 0..8)) {
        let (mut reassembly, now) = (Reassembly::default(), Instant::now());
        for frame in &frames {
            if let Ok(Some(whole)) = heard(&mut reassembly, now, frame) {
                prop_assert!(ipv6::header(&whole).is_ok());
            }
        }
    }
}
