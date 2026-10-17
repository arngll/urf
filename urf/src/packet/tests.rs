// SPDX-License-Identifier: ISC

use packet_api::v1;
use proptest::prelude::*;

use bytes::Bytes;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use super::{ClientPid, Frame, Hop, Malformed};
use crate::types::{arngll, netrom, rose, station};

fn ax25(callsign: &str, ssid: u32) -> v1::ax25::Address {
    v1::ax25::Address { callsign: callsign.to_owned(), ssid }
}

fn refused<T: std::fmt::Debug>(converted: Result<T, Malformed>) -> String {
    converted.unwrap_err().to_string()
}

#[test]
fn a_station_crosses_as_its_callsign_and_ssid() {
    let id = station::Id::parse("VK2DOT-5").unwrap();
    assert_eq!(v1::ax25::Address::from(id), ax25("VK2DOT", 5));
    assert_eq!(station::Id::try_from(&ax25("VK2DOT", 5)), Ok(id));
}

#[test]
fn a_callsign_in_lower_case_is_folded_to_upper() {
    assert_eq!(
        station::Id::try_from(&ax25("vk2dot", 0)),
        Ok(station::Id::parse("VK2DOT").unwrap())
    );
}

#[test]
fn a_callsign_is_one_to_six_letters_and_digits() {
    assert_eq!(station::Id::try_from(&ax25("K", 0)), Ok(station::Id::parse("K").unwrap()));
    assert_eq!(refused(station::Id::try_from(&ax25("", 0))), "callsign: callsign is empty");
    assert_eq!(
        refused(station::Id::try_from(&ax25("VK2DOTX", 0))),
        "callsign: callsign base too long (max 6 characters): VK2DOTX"
    );
    assert_eq!(
        refused(station::Id::try_from(&ax25("VK2-OT", 0))),
        "callsign: invalid character in callsign: -"
    );
}

#[test]
fn an_ssid_is_zero_to_fifteen() {
    assert_eq!(
        station::Id::try_from(&ax25("N7LEM", 15)),
        Ok(station::Id::parse("N7LEM-15").unwrap())
    );
    assert_eq!(refused(station::Id::try_from(&ax25("N7LEM", 16))), "ssid: 16 is not 0 to 15");
    assert_eq!(
        refused(station::Id::try_from(&ax25("N7LEM", 4_294_967_295))),
        "ssid: 4294967295 is not 0 to 15"
    );
}

#[test]
fn a_malformed_field_is_named() {
    assert_eq!(station::Id::try_from(&ax25("N7LEM", 16)).unwrap_err().field(), "ssid");
    assert_eq!(station::Id::try_from(&ax25("", 0)).unwrap_err().field(), "callsign");
}

fn alias(text: &str) -> v1::netrom::Alias {
    v1::netrom::Alias { alias: text.to_owned() }
}

#[test]
fn an_alias_crosses_unpadded() {
    let lemhub = netrom::Alias::parse("LEMHUB").unwrap();
    assert_eq!(v1::netrom::Alias::from(lemhub), alias("LEMHUB"));
    assert_eq!(netrom::Alias::try_from(&alias("lemhub")), Ok(lemhub));
}

#[test]
fn an_alias_is_one_to_six_bytes_from_space_to_z_and_trailing_spaces_are_padding() {
    assert_eq!(netrom::Alias::try_from(&alias("BBS   ")), netrom::Alias::try_from(&alias("BBS")));
    assert_eq!(netrom::Alias::try_from(&alias("#A z")).map(|a| a.to_string()), Ok("#A Z".into()));
    assert_eq!(refused(netrom::Alias::try_from(&alias(""))), "alias: \"\" is not an alias");
    assert_eq!(
        refused(netrom::Alias::try_from(&alias("      "))),
        "alias: \"      \" is not an alias"
    );
    assert_eq!(
        refused(netrom::Alias::try_from(&alias("LEMHUBX"))),
        "alias: \"LEMHUBX\" is not an alias"
    );
    assert_eq!(refused(netrom::Alias::try_from(&alias("A{"))), "alias: \"A{\" is not an alias");
}

fn x121(dnic: &str, number: &str) -> v1::rose::Address {
    v1::rose::Address { dnic: dnic.to_owned(), number: number.to_owned() }
}

#[test]
fn an_x121_address_crosses_as_its_dnic_and_national_number() {
    let address = rose::Address::parse("3100555123").unwrap();
    assert_eq!(v1::rose::Address::from(address), x121("3100", "555123"));
    assert_eq!(rose::Address::try_from(&x121("3100", "555123")), Ok(address));
}

#[test]
fn a_dnic_is_four_digits_and_a_national_number_six() {
    assert_eq!(
        refused(rose::Address::try_from(&x121("310", "555123"))),
        "dnic: \"310\" is not 4 digits"
    );
    assert_eq!(
        refused(rose::Address::try_from(&x121("3100", "5551234"))),
        "number: \"5551234\" is not 6 digits"
    );
    assert_eq!(
        refused(rose::Address::try_from(&x121("31a0", "555123"))),
        "dnic: \"31a0\" is not 4 digits"
    );
    assert_eq!(
        refused(rose::Address::try_from(&x121("3100", "555-23"))),
        "number: \"555-23\" is not 6 digits"
    );
}

fn ham64(text: &str) -> v1::arngll::Address {
    v1::arngll::Address { address: text.to_owned() }
}

#[test]
fn a_ham64_address_crosses_as_its_text() {
    let address = arngll::Address::parse("N7LEM/1").unwrap();
    assert_eq!(v1::arngll::Address::from(address), ham64("N7LEM/1"));
    assert_eq!(arngll::Address::try_from(&ham64("n7lem/1")), Ok(address));
}

#[test]
fn a_ham64_address_is_one_to_twelve_of_its_alphabet() {
    assert_eq!(refused(arngll::Address::try_from(&ham64(""))), "address: HAM-64 address is empty");
    assert_eq!(
        refused(arngll::Address::try_from(&ham64("ABCDEFGHIJKLM"))),
        "address: HAM-64 address too long (max 12 characters): ABCDEFGHIJKLM"
    );
    assert_eq!(
        refused(arngll::Address::try_from(&ham64("N7LEM.1"))),
        "address: HAM-64 address has a character outside its alphabet: '.'"
    );
}

#[test]
fn a_client_may_use_any_pid_but_the_implementations_own() {
    assert_eq!(ClientPid::try_from(0xF0).map(u32::from), Ok(0xF0));
    assert_eq!(ClientPid::try_from(0x00).map(u32::from), Ok(0x00));
    assert_eq!(ClientPid::try_from(0xFF).map(u32::from), Ok(0xFF));
    assert_eq!(refused(ClientPid::try_from(0x01)), "pid: 0x01 is the implementation's (ROSE)");
    assert_eq!(
        refused(ClientPid::try_from(0x08)),
        "pid: 0x08 is the implementation's (segmentation)"
    );
    assert_eq!(refused(ClientPid::try_from(0xCF)), "pid: 0xCF is the implementation's (NET/ROM)");
    assert_eq!(refused(ClientPid::try_from(0x100)), "pid: 256 is not 0 to 255");
}

fn id(s: &str) -> station::Id {
    station::Id::parse(s).unwrap()
}

fn seq(n: u8, modulus: Modulus) -> Seq {
    Seq::new(n, modulus).unwrap()
}

fn v1_frame(
    src: &str,
    dst: &str,
    via: &[(&str, bool)],
    command: bool,
    kind: v1::ax25::control::Kind,
) -> v1::ax25::Frame {
    v1::ax25::Frame {
        destination: Some(id(dst).into()),
        source: Some(id(src).into()),
        via: via
            .iter()
            .map(|&(call, repeated)| v1::ax25::Digipeater {
                address: Some(id(call).into()),
                repeated,
            })
            .collect(),
        command,
        control: Some(v1::ax25::Control { kind: Some(kind) }),
        modulus: v1::ax25::Modulus::Unspecified.into(),
        pid: None,
        info: Vec::new(),
    }
}

fn v1_ui(src: &str, dst: &str, via: &[(&str, bool)], info: &[u8]) -> v1::ax25::Frame {
    let kind = v1::ax25::control::Kind::U(v1::ax25::Unnumbered {
        kind: v1::ax25::unnumbered::Kind::Ui.into(),
        poll_final: false,
    });
    v1::ax25::Frame { pid: Some(0xF0), info: info.to_vec(), ..v1_frame(src, dst, via, true, kind) }
}

fn v1_i(
    modulus: v1::ax25::Modulus,
    src: &str,
    dst: &str,
    ns: u8,
    nr: u8,
    info: &[u8],
) -> v1::ax25::Frame {
    let kind = v1::ax25::control::Kind::I(v1::ax25::Information {
        ns: ns.into(),
        nr: nr.into(),
        poll: false,
    });
    v1::ax25::Frame {
        pid: Some(0xF0),
        info: info.to_vec(),
        modulus: modulus.into(),
        ..v1_frame(src, dst, &[], true, kind)
    }
}

fn v1_s(
    command: bool,
    kind: v1::ax25::supervisory::Kind,
    nr: u8,
    poll_final: bool,
) -> v1::ax25::Frame {
    let kind = v1::ax25::control::Kind::S(v1::ax25::Supervisory {
        kind: kind.into(),
        nr: nr.into(),
        poll_final,
    });
    v1::ax25::Frame {
        modulus: v1::ax25::Modulus::Modulus8.into(),
        ..v1_frame("KZ2X", "W1AW", &[], command, kind)
    }
}

fn v1_sabm(src: &str, dst: &str) -> v1::ax25::Frame {
    let kind = v1::ax25::control::Kind::U(v1::ax25::Unnumbered {
        kind: v1::ax25::unnumbered::Kind::Sabm.into(),
        poll_final: true,
    });
    v1_frame(src, dst, &[], true, kind)
}

fn heard(frame: &v1::ax25::Frame) -> Frame {
    Frame::try_from(frame).unwrap()
}

#[test]
fn a_heard_frame_is_what_packetd_read_of_it_and_crosses_back() {
    let seen = v1_ui("W1AW", "APRS", &[("RELAY", true), ("WIDE2-1", false)], b"hi");
    let frame = heard(&seen);
    assert_eq!(
        frame,
        Frame {
            src: id("W1AW"),
            dst: id("APRS"),
            via: vec![
                Hop { id: id("RELAY"), repeated: true },
                Hop { id: id("WIDE2-1"), repeated: false }
            ],
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll)
            },
            pid: Some(Pid::NoLayer3),
            info: Bytes::from_static(b"hi"),
        }
    );
    assert_eq!(v1::ax25::Frame::from(&frame), seen);
    let sabm = heard(&v1_sabm("KZ2X", "W1AW"));
    assert_eq!(
        (sabm.control, sabm.pid, sabm.info.clone()),
        (
            ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) },
            None,
            Bytes::new()
        )
    );
    assert_eq!(v1::ax25::Frame::from(&sabm), v1_sabm("KZ2X", "W1AW"));
}

#[test]
fn an_i_frame_is_numbered_under_the_modulus_packetd_says() {
    let seen = v1_i(v1::ax25::Modulus::Modulus128, "KZ2X", "W1AW", 100, 5, b"good morning");
    let frame = heard(&seen);
    assert_eq!(
        frame.control,
        ControlField::I {
            ns: seq(100, Modulus::Mod128),
            nr: seq(5, Modulus::Mod128),
            poll: Poll::NoPoll
        }
    );
    assert_eq!(v1::ax25::Frame::from(&frame), seen);
    let seen = v1_i(v1::ax25::Modulus::Modulus8, "KZ2X", "W1AW", 2, 5, b"good morning");
    assert_eq!(
        heard(&seen).control,
        ControlField::I {
            ns: seq(2, Modulus::Mod8),
            nr: seq(5, Modulus::Mod8),
            poll: Poll::NoPoll
        }
    );
    assert_eq!(v1::ax25::Frame::from(&heard(&seen)), seen);
}

#[test]
fn an_i_or_s_frame_under_no_modulus_is_malformed() {
    let unsaid = v1_i(v1::ax25::Modulus::Unspecified, "KZ2X", "W1AW", 2, 5, b"good morning");
    assert_eq!(refused(Frame::try_from(&unsaid)), "modulus: is absent");
    let mut rr = v1_s(true, v1::ax25::supervisory::Kind::Rr, 3, false);
    rr.modulus = v1::ax25::Modulus::Unspecified.into();
    assert_eq!(refused(Frame::try_from(&rr)), "modulus: is absent");
}

#[test]
fn a_sequence_number_beyond_the_modulus_is_malformed() {
    let seen = v1_i(v1::ax25::Modulus::Modulus8, "KZ2X", "W1AW", 9, 5, b"");
    assert_eq!(refused(Frame::try_from(&seen)), "control.i.ns: 9 is not under modulus 8");
    let mut seen = v1_i(v1::ax25::Modulus::Modulus128, "KZ2X", "W1AW", 1, 0, b"");
    seen.control = Some(v1::ax25::Control {
        kind: Some(v1::ax25::control::Kind::I(v1::ax25::Information {
            ns: 1,
            nr: 300,
            poll: false,
        })),
    });
    assert_eq!(refused(Frame::try_from(&seen)), "control.i.nr: 300 is not under modulus 128");
    let seen = v1_s(true, v1::ax25::supervisory::Kind::Rr, 8, false);
    assert_eq!(refused(Frame::try_from(&seen)), "control.s.nr: 8 is not under modulus 8");
}

#[test]
fn a_supervisory_frame_is_a_command_or_a_response_by_the_command_bit() {
    let rr = heard(&v1_s(true, v1::ax25::supervisory::Kind::Rr, 3, true));
    assert_eq!(
        rr.control,
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: seq(3, Modulus::Mod8),
            poll_final: PollFinal::Poll(Poll::Poll)
        }
    );
    let rej = heard(&v1_s(false, v1::ax25::supervisory::Kind::Rej, 3, true));
    assert_eq!(
        rej.control,
        ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: seq(3, Modulus::Mod8),
            poll_final: PollFinal::Final(Final::Final)
        }
    );
    let back = v1::ax25::Frame::from(&rej);
    assert_eq!((back.command, back.modulus), (false, i32::from(v1::ax25::Modulus::Modulus8)));
}

#[test]
fn a_frame_missing_a_field_names_it() {
    let mut uncontrolled = v1_ui("W1AW", "APRS", &[], b"hi");
    uncontrolled.control = None;
    assert_eq!(refused(Frame::try_from(&uncontrolled)), "control: is absent");
    let mut unaddressed = v1_ui("W1AW", "APRS", &[], b"hi");
    unaddressed.source = None;
    assert_eq!(refused(Frame::try_from(&unaddressed)), "source: is absent");
    let mut unaddressed = v1_ui("W1AW", "APRS", &[], b"hi");
    unaddressed.destination = None;
    assert_eq!(refused(Frame::try_from(&unaddressed)), "destination: is absent");
    let mut unrouted = v1_ui("W1AW", "APRS", &[("RELAY", true)], b"hi");
    unrouted.via[0].address = None;
    assert_eq!(refused(Frame::try_from(&unrouted)), "via: is absent");
    let mut unkinded = v1_s(true, v1::ax25::supervisory::Kind::Unspecified, 3, false);
    assert_eq!(refused(Frame::try_from(&unkinded)), "control.s.kind: is absent");
    unkinded.control = Some(v1::ax25::Control {
        kind: Some(v1::ax25::control::Kind::U(v1::ax25::Unnumbered {
            kind: v1::ax25::unnumbered::Kind::Unspecified.into(),
            poll_final: false,
        })),
    });
    assert_eq!(refused(Frame::try_from(&unkinded)), "control.u.kind: is absent");
    let mut wide = v1_ui("W1AW", "APRS", &[], b"hi");
    wide.pid = Some(256);
    assert_eq!(refused(Frame::try_from(&wide)), "pid: 256 is not 0 to 255");
    let mut lower = v1_ui("W1AW", "APRS", &[], b"hi");
    lower.source = Some(ax25("", 0));
    assert_eq!(refused(Frame::try_from(&lower)), "callsign: callsign is empty");
}

#[test]
fn the_frame_type_is_the_control_field_with_the_pid_and_length_where_there_is_information() {
    assert_eq!(heard(&v1_ui("W1AW", "APRS", &[], b"hello\r")).frame_type(), "UI pid=F0 len=6");
    let i = v1_i(v1::ax25::Modulus::Modulus8, "KZ2X", "W1AW", 2, 5, b"good morning");
    assert_eq!(heard(&i).frame_type(), "I s2 r5 pid=F0 len=12");
    assert_eq!(heard(&v1_sabm("KZ2X", "W1AW")).frame_type(), "SABM p");
    let rr = v1_s(false, v1::ax25::supervisory::Kind::Rr, 3, true);
    assert_eq!(heard(&rr).frame_type(), "RR r3 f");
}

#[test]
fn only_i_and_ui_frames_carry_information() {
    assert!(heard(&v1_ui("W1AW", "APRS", &[], b"hi")).carries_information());
    let i = v1_i(v1::ax25::Modulus::Modulus8, "KZ2X", "W1AW", 2, 5, b"");
    assert!(heard(&i).carries_information());
    assert!(!heard(&v1_sabm("KZ2X", "W1AW")).carries_information());
    assert!(!heard(&v1_s(true, v1::ax25::supervisory::Kind::Rr, 3, false)).carries_information());
}

#[test]
fn a_hop_displays_with_a_star_once_it_has_repeated() {
    assert_eq!(Hop { id: id("RELAY"), repeated: true }.to_string(), "RELAY*");
    assert_eq!(Hop { id: id("WIDE2-1"), repeated: false }.to_string(), "WIDE2-1");
}

mod properties {
    use super::*;

    fn owned(pid: u32) -> bool {
        matches!(pid, 0x01 | 0x08 | 0xCF)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_station_crosses_and_comes_back(callsign in "[A-Z0-9]{1,6}", ssid in 0u32..16) {
            let id = station::Id::try_from(&ax25(&callsign, ssid)).unwrap();
            prop_assert_eq!(station::Id::try_from(&v1::ax25::Address::from(id)), Ok(id));
            prop_assert_eq!(v1::ax25::Address::from(id), ax25(&callsign, ssid));
        }

        #[test]
        fn any_ax25_address_is_a_station_or_is_refused(callsign in any::<String>(), ssid in any::<u32>()) {
            if let Ok(id) = station::Id::try_from(&ax25(&callsign, ssid)) {
                prop_assert_eq!(v1::ax25::Address::from(id), ax25(&callsign.to_ascii_uppercase(), ssid));
            }
        }

        #[test]
        fn an_alias_crosses_and_comes_back(text in "[ -z]{0,5}[!-z]") {
            let parsed = netrom::Alias::try_from(&alias(&text)).unwrap();
            prop_assert_eq!(v1::netrom::Alias::from(parsed), alias(&text.to_ascii_uppercase()));
            prop_assert_eq!(netrom::Alias::try_from(&v1::netrom::Alias::from(parsed)), Ok(parsed));
        }

        #[test]
        fn any_text_is_an_alias_or_is_refused(text in any::<String>()) {
            if let Ok(parsed) = netrom::Alias::try_from(&alias(&text)) {
                prop_assert_eq!(netrom::Alias::try_from(&v1::netrom::Alias::from(parsed)), Ok(parsed));
            }
        }

        #[test]
        fn an_x121_address_crosses_and_comes_back(dnic in "[0-9]{4}", number in "[0-9]{6}") {
            let address = rose::Address::try_from(&x121(&dnic, &number)).unwrap();
            prop_assert_eq!(v1::rose::Address::from(address), x121(&dnic, &number));
        }

        #[test]
        fn any_dnic_and_number_are_an_address_or_are_refused(dnic in any::<String>(), number in any::<String>()) {
            if let Ok(address) = rose::Address::try_from(&x121(&dnic, &number)) {
                prop_assert_eq!(v1::rose::Address::from(address), x121(&dnic, &number));
            }
        }

        #[test]
        fn a_ham64_address_crosses_and_comes_back(text in "[A-Za-z0-9/-]{1,12}") {
            let address = arngll::Address::try_from(&ham64(&text)).unwrap();
            prop_assert_eq!(v1::arngll::Address::from(address), ham64(&text.to_ascii_uppercase()));
        }

        #[test]
        fn any_text_is_a_ham64_address_or_is_refused(text in any::<String>()) {
            if let Ok(address) = arngll::Address::try_from(&ham64(&text)) {
                prop_assert_eq!(arngll::Address::try_from(&v1::arngll::Address::from(address)), Ok(address));
            }
        }

        #[test]
        fn a_pid_is_a_clients_exactly_when_it_is_a_byte_the_implementation_does_not_own(pid in 0u32..512) {
            let client = ClientPid::try_from(pid);
            prop_assert_eq!(client.is_ok(), pid < 256 && !owned(pid));
            if let Ok(client) = client {
                prop_assert_eq!(u32::from(client), pid);
            }
        }

        #[test]
        fn any_ax25_frame_is_a_frame_or_is_refused(seen in any_v1_frame()) {
            if let Ok(frame) = Frame::try_from(&seen) {
                prop_assert_eq!(Frame::try_from(&v1::ax25::Frame::from(&frame)), Ok(frame));
            }
        }

        #[test]
        fn a_frame_crosses_and_comes_back(frame in any_frame()) {
            let crossed = v1::ax25::Frame::from(&frame);
            prop_assert_eq!(Frame::try_from(&crossed), Ok(frame));
        }
    }

    fn any_v1_address() -> impl Strategy<Value = v1::ax25::Address> {
        ("[A-Z0-9a-z ]{0,7}", 0u32..20).prop_map(|(callsign, ssid)| ax25(&callsign, ssid))
    }

    fn any_v1_control() -> impl Strategy<Value = v1::ax25::Control> {
        use v1::ax25::control::Kind;
        let kind = prop_oneof![
            (0u32..300, 0u32..300, any::<bool>())
                .prop_map(|(ns, nr, poll)| Kind::I(v1::ax25::Information { ns, nr, poll })),
            (0i32..6, 0u32..300, any::<bool>()).prop_map(|(kind, nr, poll_final)| Kind::S(
                v1::ax25::Supervisory { kind, nr, poll_final }
            )),
            (0i32..11, any::<bool>())
                .prop_map(|(kind, poll_final)| Kind::U(v1::ax25::Unnumbered { kind, poll_final })),
        ];
        prop::option::of(kind).prop_map(|kind| v1::ax25::Control { kind })
    }

    fn any_v1_frame() -> impl Strategy<Value = v1::ax25::Frame> {
        (
            prop::option::of(any_v1_address()),
            prop::option::of(any_v1_address()),
            prop::collection::vec((prop::option::of(any_v1_address()), any::<bool>()), 0..3),
            any::<bool>(),
            prop::option::of(any_v1_control()),
            0i32..4,
            prop::option::of(0u32..300),
            prop::collection::vec(any::<u8>(), 0..8),
        )
            .prop_map(
                |(destination, source, via, command, control, modulus, pid, info)| {
                    v1::ax25::Frame {
                        destination,
                        source,
                        via: via
                            .into_iter()
                            .map(|(address, repeated)| v1::ax25::Digipeater { address, repeated })
                            .collect(),
                        command,
                        control,
                        modulus,
                        pid,
                        info,
                    }
                },
            )
    }

    fn any_station() -> impl Strategy<Value = station::Id> {
        ("[A-Z0-9]{1,6}", 0u8..16).prop_map(|(call, ssid)| {
            station::Id::new(
                station::Callsign::new(&call).unwrap(),
                station::Ssid::from_repr(ssid).unwrap(),
            )
        })
    }

    fn any_control() -> impl Strategy<Value = ControlField> {
        let modulus = prop_oneof![Just(Modulus::Mod8), Just(Modulus::Mod128)];
        let poll_final = prop_oneof![
            Just(PollFinal::Poll(Poll::Poll)),
            Just(PollFinal::Poll(Poll::NoPoll)),
            Just(PollFinal::Final(Final::Final)),
            Just(PollFinal::Final(Final::NotFinal)),
        ];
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
            (modulus.clone(), any::<u8>(), any::<u8>(), any::<bool>()).prop_map(
                |(m, ns, nr, poll)| {
                    ControlField::I {
                        ns: Seq::wrapping(ns, m),
                        nr: Seq::wrapping(nr, m),
                        poll: Poll::from_bit(poll),
                    }
                }
            ),
            (modulus, supervisory, any::<u8>(), poll_final.clone()).prop_map(
                |(m, kind, nr, poll_final)| {
                    ControlField::S { kind, nr: Seq::wrapping(nr, m), poll_final }
                }
            ),
            (unnumbered, poll_final)
                .prop_map(|(kind, poll_final)| ControlField::U { kind, poll_final }),
        ]
    }

    fn any_frame() -> impl Strategy<Value = Frame> {
        (
            any_station(),
            any_station(),
            prop::collection::vec((any_station(), any::<bool>()), 0..8),
            any_control(),
            prop::option::of(any::<u8>().prop_map(Pid::from)),
            prop::collection::vec(any::<u8>(), 0..64),
        )
            .prop_map(|(src, dst, via, control, pid, info)| Frame {
                src,
                dst,
                via: via.into_iter().map(|(id, repeated)| Hop { id, repeated }).collect(),
                control,
                pid,
                info: Bytes::from(info),
            })
    }
}
