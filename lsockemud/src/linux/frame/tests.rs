// SPDX-License-Identifier: ISC

use bytes::Bytes;
use proptest::collection::vec;
use proptest::prelude::*;
use rustix::io::Errno;
use urf::types::ax25::{Frame, Hop};
use urf::types::station::testing::{any_id, id};
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use super::*;

const BEACON: [u8; 7] = [0x84, 0x8a, 0x82, 0x86, 0x9e, 0x9c, 0xe0];
const BEACON_LAST: [u8; 7] = [0x84, 0x8a, 0x82, 0x86, 0x9e, 0x9c, 0xe1];
const BEACON_NEITHER: [u8; 7] = [0x84, 0x8a, 0x82, 0x86, 0x9e, 0x9c, 0x60];
const KZ2X_1: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62];
const KZ2X_1_LAST: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x63];
const KZ2X_1_RESPONDING_LAST: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0xe3];
const G4KLX_REPEATED: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0xe0];
const N0CALL_LAST: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x61];
const W1AW_5_COMMANDED: [u8; 7] = [0xae, 0x62, 0x82, 0xae, 0x40, 0x40, 0xea];
const W1AW_5: [u8; 7] = [0xae, 0x62, 0x82, 0xae, 0x40, 0x40, 0x6a];

fn seq(value: u8, modulus: Modulus) -> Seq {
    Seq::new(value, modulus).unwrap()
}

fn command(set: bool) -> PollFinal {
    PollFinal::Poll(Poll::from_bit(set))
}

fn response(set: bool) -> PollFinal {
    PollFinal::Final(Final::from_bit(set))
}

fn ui(via: Vec<Hop>) -> Frame {
    Frame {
        src: id("KZ2X-1"),
        dst: id("BEACON"),
        via,
        control: ControlField::U { kind: UnnumberedKind::Ui, poll_final: command(false) },
        pid: Some(Pid::NoLayer3),
        info: Bytes::from_static(b"hello"),
    }
}

fn to_w1aw(control: ControlField, pid: Option<Pid>, info: &'static [u8]) -> Frame {
    Frame {
        src: id("KZ2X-1"),
        dst: id("W1AW-5"),
        via: vec![],
        control,
        pid,
        info: Bytes::from_static(info),
    }
}

fn through() -> Vec<Hop> {
    vec![Hop { id: id("G4KLX"), repeated: true }, Hop { id: id("N0CALL"), repeated: false }]
}

fn hello_through_two() -> Vec<u8> {
    [&BEACON[..], &KZ2X_1, &G4KLX_REPEATED, &N0CALL_LAST, &[0x03, 0xf0], b"hello"].concat()
}

#[test]
fn a_ui_frame_is_its_addresses_with_the_command_bits_then_ui_the_pid_and_the_information() {
    let expected = [&BEACON[..], &KZ2X_1_LAST, &[0x03, 0xf0], b"hello"].concat();
    assert_eq!(encode(&ui(vec![])), expected);
}

#[test]
fn a_frame_through_digipeaters_marks_each_one_repeated_and_ends_after_the_last() {
    assert_eq!(encode(&ui(through())), hello_through_two());
}

#[test]
fn an_i_frame_is_numbered_in_one_octet_under_modulus_8_and_in_two_under_128() {
    let mod8 =
        ControlField::I { ns: seq(2, Modulus::Mod8), nr: seq(5, Modulus::Mod8), poll: Poll::Poll };
    let expected = [&W1AW_5_COMMANDED[..], &KZ2X_1_LAST, &[0xb4, 0xf0], b"x"].concat();
    assert_eq!(encode(&to_w1aw(mod8, Some(Pid::NoLayer3), b"x")), expected);
    let mod128 = ControlField::I {
        ns: seq(100, Modulus::Mod128),
        nr: seq(37, Modulus::Mod128),
        poll: Poll::Poll,
    };
    let expected = [&W1AW_5_COMMANDED[..], &KZ2X_1_LAST, &[0xc8, 0x4b, 0xf0], b"x"].concat();
    assert_eq!(encode(&to_w1aw(mod128, Some(Pid::NoLayer3), b"x")), expected);
}

#[test]
fn a_supervisory_frame_is_its_kind_its_number_and_the_poll_or_final_bit() {
    let rr = ControlField::S {
        kind: SupervisoryKind::Rr,
        nr: seq(3, Modulus::Mod8),
        poll_final: response(true),
    };
    let expected = [&W1AW_5[..], &KZ2X_1_RESPONDING_LAST, &[0x71]].concat();
    assert_eq!(encode(&to_w1aw(rr, None, b"")), expected);
    let rej = ControlField::S {
        kind: SupervisoryKind::Rej,
        nr: seq(7, Modulus::Mod8),
        poll_final: command(true),
    };
    let expected = [&W1AW_5_COMMANDED[..], &KZ2X_1_LAST, &[0xf9]].concat();
    assert_eq!(encode(&to_w1aw(rej, None, b"")), expected);
    let srej = ControlField::S {
        kind: SupervisoryKind::Srej,
        nr: seq(100, Modulus::Mod128),
        poll_final: response(true),
    };
    let expected = [&W1AW_5[..], &KZ2X_1_RESPONDING_LAST, &[0x0d, 0xc9]].concat();
    assert_eq!(encode(&to_w1aw(srej, None, b"")), expected);
}

#[test]
fn an_unnumbered_frame_is_its_kind_and_the_poll_or_final_bit() {
    let cases = [
        (UnnumberedKind::Sabm, command(true), W1AW_5_COMMANDED, KZ2X_1_LAST, 0x3f),
        (UnnumberedKind::Dm, response(true), W1AW_5, KZ2X_1_RESPONDING_LAST, 0x1f),
        (UnnumberedKind::Ua, response(true), W1AW_5, KZ2X_1_RESPONDING_LAST, 0x73),
        (UnnumberedKind::Disc, command(false), W1AW_5_COMMANDED, KZ2X_1_LAST, 0x43),
    ];
    for (kind, poll_final, destination, source, control) in cases {
        let frame = to_w1aw(ControlField::U { kind, poll_final }, None, b"");
        assert_eq!(encode(&frame), [&destination[..], &source, &[control]].concat(), "{kind}");
    }
}

#[test]
fn a_frame_decodes_from_its_octets_with_each_digipeater_and_whether_it_repeated() {
    assert_eq!(decode(&hello_through_two()), Ok(ui(through())));
}

#[test]
fn a_response_decodes_with_the_final_bit_and_a_command_with_the_poll_bit() {
    let octets = [&W1AW_5[..], &KZ2X_1_RESPONDING_LAST, &[0x71]].concat();
    let rr = ControlField::S {
        kind: SupervisoryKind::Rr,
        nr: seq(3, Modulus::Mod8),
        poll_final: response(true),
    };
    assert_eq!(decode(&octets), Ok(to_w1aw(rr, None, b"")));
    let octets = [&W1AW_5_COMMANDED[..], &KZ2X_1_LAST, &[0x3f]].concat();
    let sabm = ControlField::U { kind: UnnumberedKind::Sabm, poll_final: command(true) };
    assert_eq!(decode(&octets), Ok(to_w1aw(sabm, None, b"")));
}

#[test]
fn a_frame_whose_command_bits_agree_is_einval() {
    let both = [&BEACON[..], &KZ2X_1_RESPONDING_LAST, &[0x03, 0xf0]].concat();
    assert_eq!(decode(&both), Err(Errno::INVAL));
    let neither = [&BEACON_NEITHER[..], &KZ2X_1_LAST, &[0x03, 0xf0]].concat();
    assert_eq!(decode(&neither), Err(Errno::INVAL));
}

#[test]
fn an_i_frame_marked_as_a_response_is_einval() {
    let octets = [&W1AW_5[..], &KZ2X_1_RESPONDING_LAST, &[0xb4, 0xf0]].concat();
    assert_eq!(decode(&octets), Err(Errno::INVAL));
}

#[test]
fn a_frame_with_one_address_or_with_no_end_to_its_addresses_is_einval() {
    assert_eq!(decode(&[&BEACON_LAST[..], &[0x03, 0xf0]].concat()), Err(Errno::INVAL));
    assert_eq!(decode(&[&BEACON[..], &KZ2X_1, &[0x03, 0xf0]].concat()), Err(Errno::INVAL));
}

#[test]
fn a_frame_with_more_than_eight_digipeaters_is_einval() {
    let open: Vec<u8> = [BEACON, KZ2X_1].into_iter().chain([KZ2X_1; 7]).flatten().collect();
    let eight = [&open[..], &N0CALL_LAST, &[0x03, 0xf0]].concat();
    assert_eq!(decode(&eight).map(|frame| frame.via.len()), Ok(8));
    let nine = [&open[..], &KZ2X_1, &N0CALL_LAST, &[0x03, 0xf0]].concat();
    assert_eq!(decode(&nine), Err(Errno::INVAL));
}

#[test]
fn a_frame_without_a_control_field_or_an_i_or_ui_frame_without_a_pid_is_einval() {
    assert_eq!(decode(&[&BEACON[..], &KZ2X_1_LAST].concat()), Err(Errno::INVAL));
    assert_eq!(decode(&[&BEACON[..], &KZ2X_1_LAST, &[0x03]].concat()), Err(Errno::INVAL));
    let i = [&W1AW_5_COMMANDED[..], &KZ2X_1_LAST, &[0xb4]].concat();
    assert_eq!(decode(&i), Err(Errno::INVAL));
}

#[test]
fn an_unnumbered_control_that_is_no_kind_is_einval() {
    assert_eq!(decode(&[&BEACON[..], &KZ2X_1_LAST, &[0x07]].concat()), Err(Errno::INVAL));
}

fn any_hop() -> impl Strategy<Value = Hop> {
    (any_id(), any::<bool>()).prop_map(|(id, repeated)| Hop { id, repeated })
}

fn any_poll_final() -> impl Strategy<Value = PollFinal> {
    (any::<bool>(), any::<bool>()).prop_map(
        |(set, is_command)| {
            if is_command { command(set) } else { response(set) }
        },
    )
}

fn any_seq() -> impl Strategy<Value = Seq> {
    (0..8u8).prop_map(|value| seq(value, Modulus::Mod8))
}

fn any_control() -> impl Strategy<Value = ControlField> {
    let supervisory = prop_oneof![
        Just(SupervisoryKind::Rr),
        Just(SupervisoryKind::Rnr),
        Just(SupervisoryKind::Rej),
        Just(SupervisoryKind::Srej),
    ];
    let unnumbered = prop_oneof![
        Just(UnnumberedKind::Sabm),
        Just(UnnumberedKind::Sabme),
        Just(UnnumberedKind::Disc),
        Just(UnnumberedKind::Dm),
        Just(UnnumberedKind::Ua),
        Just(UnnumberedKind::Frmr),
        Just(UnnumberedKind::Ui),
        Just(UnnumberedKind::Xid),
        Just(UnnumberedKind::Test),
    ];
    prop_oneof![
        (any_seq(), any_seq(), any::<bool>()).prop_map(|(ns, nr, poll)| ControlField::I {
            ns,
            nr,
            poll: Poll::from_bit(poll)
        }),
        (supervisory, any_seq(), any_poll_final())
            .prop_map(|(kind, nr, poll_final)| ControlField::S { kind, nr, poll_final }),
        (unnumbered, any_poll_final())
            .prop_map(|(kind, poll_final)| ControlField::U { kind, poll_final }),
    ]
}

fn any_frame() -> impl Strategy<Value = Frame> {
    (any_id(), any_id(), vec(any_hop(), 0..=8), any_control(), any::<u8>(), vec(any::<u8>(), 0..64))
        .prop_map(|(src, dst, via, control, pid, info)| {
            let carries = matches!(
                control,
                ControlField::I { .. } | ControlField::U { kind: UnnumberedKind::Ui, .. }
            );
            let pid = carries.then(|| Pid::from(pid));
            Frame { src, dst, via, control, pid, info: Bytes::from(info) }
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_frame_under_modulus_8_decodes_as_it_was_encoded(frame in any_frame()) {
        prop_assert_eq!(decode(&encode(&frame)), Ok(frame));
    }

    #[test]
    fn any_octets_decode_to_a_frame_or_are_einval(octets in vec(any::<u8>(), 0..120)) {
        if let Err(errno) = decode(&octets) {
            prop_assert_eq!(errno, Errno::INVAL);
        }
    }
}
