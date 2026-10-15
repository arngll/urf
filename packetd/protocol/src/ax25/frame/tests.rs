// SPDX-License-Identifier: ISC

//! The frame codec's worked examples: the specification's figures parsed and encoded byte for byte, and the control field at both moduli.

use super::*;

/// Shorthand for mod-8 sequence numbers in tests.
fn s8(v: u8) -> Seq {
    Seq::new(v, Modulus::Mod8).unwrap()
}

/// Shorthand for mod-128 sequence numbers in tests.
fn s128(v: u8) -> Seq {
    Seq::new(v, Modulus::Mod128).unwrap()
}

// --- ControlField decode (mod-8) spec vectors ---

// 0x3E = 0b00111110
// Bit 0 = 0 → I frame.
// Bits 1–3 (N(S)) = 0b111 = 7.
// Bit 4 (P) = 1.
// Bits 5–7 (N(R)) = 0b001 = 1.
#[test]
fn decode_i_frame_0x3e() {
    assert_eq!(
        decode_control_mod8(0x3E, CommandResponse::Command),
        Ok(ControlField::I { ns: s8(7), nr: s8(1), poll: Poll::Poll })
    );
}

// 0x01 = 0b00000001: S/RR, nr=0, P/F=false.
#[test]
fn decode_s_rr_0x01() {
    assert_eq!(
        decode_control_mod8(0x01, CommandResponse::Command),
        Ok(ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: s8(0),
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0x05 = 0b00000101: S/RNR (bits 2-3 = 01), nr=0, P/F=false.
#[test]
fn decode_s_rnr_0x05() {
    assert_eq!(
        decode_control_mod8(0x05, CommandResponse::Command),
        Ok(ControlField::S {
            kind: SupervisoryKind::Rnr,
            nr: s8(0),
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0x09 = 0b00001001: S/REJ (bits 2-3 = 10), nr=0, P/F=false.
#[test]
fn decode_s_rej_0x09() {
    assert_eq!(
        decode_control_mod8(0x09, CommandResponse::Command),
        Ok(ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: s8(0),
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0x0D = 0b00001101: S/SREJ (bits 2-3 = 11), nr=0, P/F=false.
#[test]
fn decode_s_srej_0x0d() {
    assert_eq!(
        decode_control_mod8(0x0D, CommandResponse::Command),
        Ok(ControlField::S {
            kind: SupervisoryKind::Srej,
            nr: s8(0),
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0x2F: SABM, P/F=false.
#[test]
fn decode_u_sabm_0x2f() {
    assert_eq!(
        decode_control_mod8(0x2F, CommandResponse::Command),
        Ok(ControlField::U {
            kind: UnnumberedKind::Sabm,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0x3F: SABM, P/F=true (bit 4 set on 0x2F).
#[test]
fn decode_u_sabm_with_poll_0x3f() {
    assert_eq!(
        decode_control_mod8(0x3F, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) })
    );
}

// 0x6F: SABME, P/F=false.
#[test]
fn decode_u_sabme_0x6f() {
    assert_eq!(
        decode_control_mod8(0x6F, CommandResponse::Command),
        Ok(ControlField::U {
            kind: UnnumberedKind::Sabme,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0x7F: SABME, P/F=true.
#[test]
fn decode_u_sabme_with_poll_0x7f() {
    assert_eq!(
        decode_control_mod8(0x7F, CommandResponse::Command),
        Ok(ControlField::U {
            kind: UnnumberedKind::Sabme,
            poll_final: PollFinal::Poll(Poll::Poll),
        })
    );
}

// 0x43: DISC, P/F=false.
#[test]
fn decode_u_disc_0x43() {
    assert_eq!(
        decode_control_mod8(0x43, CommandResponse::Command),
        Ok(ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0x53: DISC, P/F=true.
#[test]
fn decode_u_disc_with_poll_0x53() {
    assert_eq!(
        decode_control_mod8(0x53, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Disc, poll_final: PollFinal::Poll(Poll::Poll) })
    );
}

// 0x0F: DM, P/F=false.
#[test]
fn decode_u_dm_0x0f() {
    assert_eq!(
        decode_control_mod8(0x0F, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Poll(Poll::NoPoll) })
    );
}

// 0x1F: DM, P/F=true.
#[test]
fn decode_u_dm_with_final_0x1f() {
    assert_eq!(
        decode_control_mod8(0x1F, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Poll(Poll::Poll) })
    );
}

// 0x63: UA, P/F=false.
#[test]
fn decode_u_ua_0x63() {
    assert_eq!(
        decode_control_mod8(0x63, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Poll(Poll::NoPoll) })
    );
}

// 0x73: UA, P/F=true.
#[test]
fn decode_u_ua_with_final_0x73() {
    assert_eq!(
        decode_control_mod8(0x73, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Poll(Poll::Poll) })
    );
}

// 0x03: UI, P/F=false.
#[test]
fn decode_u_ui_0x03() {
    assert_eq!(
        decode_control_mod8(0x03, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Ui, poll_final: PollFinal::Poll(Poll::NoPoll) })
    );
}

// 0xAF: XID, P/F=false.
#[test]
fn decode_u_xid_0xaf() {
    assert_eq!(
        decode_control_mod8(0xAF, CommandResponse::Command),
        Ok(ControlField::U {
            kind: UnnumberedKind::Xid,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0xBF: XID, P/F=true.
#[test]
fn decode_u_xid_with_poll_0xbf() {
    assert_eq!(
        decode_control_mod8(0xBF, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Xid, poll_final: PollFinal::Poll(Poll::Poll) })
    );
}

// 0xE3: TEST, P/F=false.
#[test]
fn decode_u_test_0xe3() {
    assert_eq!(
        decode_control_mod8(0xE3, CommandResponse::Command),
        Ok(ControlField::U {
            kind: UnnumberedKind::Test,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0xF3: TEST, P/F=true.
#[test]
fn decode_u_test_with_poll_0xf3() {
    assert_eq!(
        decode_control_mod8(0xF3, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Test, poll_final: PollFinal::Poll(Poll::Poll) })
    );
}

// 0x87: FRMR, P/F=false.
#[test]
fn decode_u_frmr_0x87() {
    assert_eq!(
        decode_control_mod8(0x87, CommandResponse::Command),
        Ok(ControlField::U {
            kind: UnnumberedKind::Frmr,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        })
    );
}

// 0x97: FRMR, P/F=true.
#[test]
fn decode_u_frmr_with_final_0x97() {
    assert_eq!(
        decode_control_mod8(0x97, CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Frmr, poll_final: PollFinal::Poll(Poll::Poll) })
    );
}

// --- ControlField encode (mod-8): roundtrip decode→encode == original byte ---

fn roundtrip(byte: u8) {
    let cf = decode_control_mod8(byte, CommandResponse::Command).expect("valid test byte");
    assert_eq!(encode_control(&cf), ControlBytes::One(byte), "roundtrip failed for 0x{byte:02X}");
}

#[test]
fn roundtrip_i_frame_0x3e() {
    roundtrip(0x3E);
}

#[test]
fn roundtrip_s_rr_0x01() {
    roundtrip(0x01);
}

#[test]
fn roundtrip_s_rnr_0x05() {
    roundtrip(0x05);
}

#[test]
fn roundtrip_s_rej_0x09() {
    roundtrip(0x09);
}

#[test]
fn roundtrip_s_srej_0x0d() {
    roundtrip(0x0D);
}

#[test]
fn roundtrip_u_sabm_0x2f() {
    roundtrip(0x2F);
}

#[test]
fn roundtrip_u_sabm_0x3f() {
    roundtrip(0x3F);
}

#[test]
fn roundtrip_u_sabme_0x6f() {
    roundtrip(0x6F);
}

#[test]
fn roundtrip_u_sabme_0x7f() {
    roundtrip(0x7F);
}

#[test]
fn roundtrip_u_disc_0x43() {
    roundtrip(0x43);
}

#[test]
fn roundtrip_u_disc_0x53() {
    roundtrip(0x53);
}

#[test]
fn roundtrip_u_dm_0x0f() {
    roundtrip(0x0F);
}

#[test]
fn roundtrip_u_dm_0x1f() {
    roundtrip(0x1F);
}

#[test]
fn roundtrip_u_ua_0x63() {
    roundtrip(0x63);
}

#[test]
fn roundtrip_u_ua_0x73() {
    roundtrip(0x73);
}

#[test]
fn roundtrip_u_ui_0x03() {
    roundtrip(0x03);
}

#[test]
fn roundtrip_u_xid_0xaf() {
    roundtrip(0xAF);
}

#[test]
fn roundtrip_u_xid_0xbf() {
    roundtrip(0xBF);
}

#[test]
fn roundtrip_u_test_0xe3() {
    roundtrip(0xE3);
}

#[test]
fn roundtrip_u_test_0xf3() {
    roundtrip(0xF3);
}

#[test]
fn roundtrip_u_frmr_0x87() {
    roundtrip(0x87);
}

#[test]
fn roundtrip_u_frmr_0x97() {
    roundtrip(0x97);
}

// --- Pid decode ---

#[test]
fn pid_no_layer3() {
    assert_eq!(Pid::from_byte(0xF0), Pid::NoLayer3);
}

#[test]
fn pid_net_rom() {
    assert_eq!(Pid::from_byte(0xCF), Pid::NetRom);
}

#[test]
fn pid_segmentation_fragment() {
    assert_eq!(Pid::from_byte(0x08), Pid::SegmentationFragment);
}

#[test]
fn pid_arpa_internet() {
    assert_eq!(Pid::from_byte(0xCC), Pid::ArpaInternet);
}

#[test]
fn pid_other() {
    assert_eq!(Pid::from_byte(0x42), Pid::Other(0x42));
}

#[test]
fn pid_roundtrip_all_named() {
    let named = [
        (0x01u8, Pid::X25Plp),
        (0x06, Pid::CompressedTcpIp),
        (0x07, Pid::UncompressedTcpIp),
        (0x08, Pid::SegmentationFragment),
        (0xC3, Pid::Texnet),
        (0xC4, Pid::LinkQuality),
        (0xCA, Pid::Appletalk),
        (0xCB, Pid::AppletalkArp),
        (0xCC, Pid::ArpaInternet),
        (0xCD, Pid::ArpaAddress),
        (0xCE, Pid::FlexNet),
        (0xCF, Pid::NetRom),
        (0xF0, Pid::NoLayer3),
        (0xF1, Pid::CompressedFinal),
        (0xF2, Pid::CompressedMore),
        (0xFF, Pid::Escape),
    ];
    for (byte, expected) in named {
        assert_eq!(Pid::from_byte(byte), expected, "decode 0x{byte:02X}");
        assert_eq!(expected.to_byte(), byte, "encode 0x{byte:02X}");
    }
}

// =========================================================================
// Frame tests — spec vectors from AX.25 v2.2 figures 3.4 and 3.8
// =========================================================================

// Wire encoding (verified by passing WireId tests in station.rs):
//   NJ7P-0 dest (C=1, ext=0): 9C 94 6E A0 40 40 E0
//   N7LEM-0 src  (C=0, ext=1): 9C 6E 98 8A 9A 40 61

// Figure 3.4: N7LEM → NJ7P, I frame, N(S)=7, N(R)=1, P=1, PID=F0, no info.
// Wire: dest(7) + src(7) + control(1) + PID(1) = 16 bytes.
const FIG34: [u8; 16] = [
    0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
    0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, // src  N7LEM-0, C=0, ext=1
    0x3E, // control: I, N(S)=7, N(R)=1, P=1
    0xF0, // PID: No Layer 3
];

// Figure 3.8: same frame with digipeater N7OO-1 (H=1).
// Source ext bit changes to 0 (not last); digi has ext=1 (last).
// N7OO-1 digi (H=1, reserved=11, SSID=1, ext=1):
//   'N'<<1=9C '7'<<1=6E 'O'<<1=9E 'O'<<1=9E ' '<<1=40 ' '<<1=40
//   SSID byte: H=1 | reserved=11 | SSID=0001 | ext=1 = 0xE3
const FIG38: [u8; 23] = [
    0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
    0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60, // src  N7LEM-0, C=0, ext=0
    0x9C, 0x6E, 0x9E, 0x9E, 0x40, 0x40, 0xE3, // digi N7OO-1, H=1, ext=1
    0x3E, // control: I, N(S)=7, N(R)=1, P=1
    0xF0, // PID: No Layer 3
];

#[test]
fn a_frame_a_dama_master_sent_says_so_in_its_source_address() {
    // A DAMA master clears the low reserved bit of its source
    // SSID byte, where every other station sets both.
    let mut master = FIG34;
    master[13] &= !0x20;
    assert!(Frame::parse(&master).unwrap().from_dama_master());
    assert!(Addressed::parse(&master).unwrap().from_dama_master());
    assert!(!Frame::parse(&FIG34).unwrap().from_dama_master());
    assert!(!Addressed::parse(&FIG34).unwrap().from_dama_master());

    // What we send never claims to be a master's.
    let ours = Frame::ui(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        &[],
        Pid::NoLayer3,
        b"x",
    );
    assert!(!ours.from_dama_master());
    assert_eq!(ours.encode()[13] & 0x60, 0x60, "both reserved bits set");
}

// --- Frame::parse ---

#[test]
fn parse_fig34_no_digi() {
    let frame = Frame::parse(&FIG34).unwrap();
    assert_eq!(frame.path.dst.id, station::Id::try_from("NJ7P").unwrap());
    assert_eq!(frame.path.src.id, station::Id::try_from("N7LEM").unwrap());
    assert!(frame.path.digipeaters.is_empty());
    assert_eq!(frame.control(), ControlField::I { ns: s8(7), nr: s8(1), poll: Poll::Poll });
    assert_eq!(frame.pid(), Some(Pid::NoLayer3));
    assert!(frame.info().is_empty());
}

#[test]
fn parse_fig34_c_bits() {
    let frame = Frame::parse(&FIG34).unwrap();
    assert!(frame.path.dst.c_or_h, "destination C bit must be 1");
    assert!(!frame.path.src.c_or_h, "source C bit must be 0");
}

#[test]
fn parse_fig34_command_response() {
    let frame = Frame::parse(&FIG34).unwrap();
    assert_eq!(frame.command_response(), CommandResponse::Command);
}

#[test]
fn parse_fig38_with_digi() {
    let frame = Frame::parse(&FIG38).unwrap();
    assert_eq!(frame.path.dst.id, station::Id::try_from("NJ7P").unwrap());
    assert_eq!(frame.path.src.id, station::Id::try_from("N7LEM").unwrap());
    assert_eq!(frame.path.digipeaters.len(), 1);
    assert_eq!(frame.path.digipeaters[0].id, station::Id::try_from("N7OO-1").unwrap());
    assert!(frame.path.digipeaters[0].c_or_h, "digipeater H bit must be set");
    assert_eq!(frame.control(), ControlField::I { ns: s8(7), nr: s8(1), poll: Poll::Poll });
    assert_eq!(frame.pid(), Some(Pid::NoLayer3));
    assert!(frame.info().is_empty());
}

// --- Frame::encode roundtrip ---

#[test]
fn roundtrip_fig34() {
    let frame = Frame::parse(&FIG34).unwrap();
    assert_eq!(frame.encode(), &FIG34[..]);
}

#[test]
fn roundtrip_fig38() {
    let frame = Frame::parse(&FIG38).unwrap();
    assert_eq!(frame.encode(), &FIG38[..]);
}

// --- SABM frame (U frame, no PID, no info, minimum 15 bytes) ---

const SABM_FRAME: [u8; 15] = [
    0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
    0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, // src  N7LEM-0, C=0, ext=1
    0x3F, // control: SABM, P=1
];

#[test]
fn parse_sabm_no_pid_no_info() {
    let frame = Frame::parse(&SABM_FRAME).unwrap();
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) }
    );
    assert_eq!(frame.pid(), None);
    assert!(frame.info().is_empty());
}

#[test]
fn roundtrip_sabm() {
    let frame = Frame::parse(&SABM_FRAME).unwrap();
    assert_eq!(frame.encode(), &SABM_FRAME[..]);
}

// --- UI frame with info payload ---

const UI_HELLO: [u8; 21] = [
    0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
    0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, // src  N7LEM-0, C=0, ext=1
    0x03, // control: UI, P/F=0
    0xF0, // PID: No L3
    b'H', b'e', b'l', b'l', b'o',
];

#[test]
fn parse_ui_with_info() {
    let frame = Frame::parse(&UI_HELLO).unwrap();
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Ui, poll_final: PollFinal::Poll(Poll::NoPoll) }
    );
    assert_eq!(frame.pid(), Some(Pid::NoLayer3));
    assert_eq!(&frame.info()[..], b"Hello");
}

#[test]
fn roundtrip_ui_hello() {
    let frame = Frame::parse(&UI_HELLO).unwrap();
    assert_eq!(frame.encode(), &UI_HELLO[..]);
}

// --- CommandResponse ---

#[test]
fn command_response_response() {
    // Swap C bits: dst.C=0, src.C=1 → Response.
    let mut bytes = FIG34;
    bytes[6] = 0x60; // dest SSID byte: C=0, reserved=11, SSID=0, ext=0
    bytes[13] = 0xE1; // src SSID byte: C=1, reserved=11, SSID=0, ext=1
    let frame = Frame::parse(&bytes).unwrap();
    assert_eq!(frame.command_response(), CommandResponse::Response);
}

#[test]
fn command_response_old_version() {
    // Both C=0 → OldVersion.
    let mut bytes = FIG34;
    bytes[6] = 0x60; // dest C=0
    bytes[13] = 0x61; // src C=0
    let frame = Frame::parse(&bytes).unwrap();
    assert_eq!(frame.command_response(), CommandResponse::OldVersion);
}

// --- Error cases ---

#[test]
fn parse_too_short() {
    assert_eq!(Frame::parse(&[0u8; 14]), Err(Error::TooShort(14)));
}

#[test]
fn parse_empty() {
    assert_eq!(Frame::parse(&[]), Err(Error::TooShort(0)));
}

// --- S frame (no PID, no info) ---

const RR_FRAME: [u8; 15] = [
    0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
    0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, // src  N7LEM-0, C=0, ext=1
    0x01, // control: S/RR, N(R)=0, P/F=0
];

#[test]
fn parse_s_frame_no_pid() {
    let frame = Frame::parse(&RR_FRAME).unwrap();
    assert_eq!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: s8(0),
            poll_final: PollFinal::Poll(Poll::NoPoll),
        }
    );
    assert_eq!(frame.pid(), None, "S frames must not have PID");
    assert!(frame.info().is_empty());
}

#[test]
fn roundtrip_rr() {
    let frame = Frame::parse(&RR_FRAME).unwrap();
    assert_eq!(frame.encode(), &RR_FRAME[..]);
}

// --- Seq arithmetic ---

#[test]
fn seq_next_mod8_wraps() {
    assert_eq!(s8(7).next(), s8(0));
}

#[test]
fn seq_next_mod8_increments() {
    assert_eq!(s8(3).next(), s8(4));
}

#[test]
fn seq_next_mod128_wraps() {
    assert_eq!(s128(127).next(), s128(0));
}

#[test]
fn seq_in_window_simple() {
    // va=2, vs=5: N(R) in {2,3,4,5} are valid.
    assert!(s8(2).in_window(s8(2), s8(5)));
    assert!(s8(3).in_window(s8(2), s8(5)));
    assert!(s8(5).in_window(s8(2), s8(5)));
    assert!(!s8(6).in_window(s8(2), s8(5)));
    assert!(!s8(1).in_window(s8(2), s8(5)));
}

#[test]
fn seq_in_window_wrapping() {
    // va=6, vs=2 (wrapped): valid N(R) = {6,7,0,1,2}.
    assert!(s8(6).in_window(s8(6), s8(2)));
    assert!(s8(7).in_window(s8(6), s8(2)));
    assert!(s8(0).in_window(s8(6), s8(2)));
    assert!(s8(2).in_window(s8(6), s8(2)));
    assert!(!s8(3).in_window(s8(6), s8(2)));
    assert!(!s8(5).in_window(s8(6), s8(2)));
}

#[test]
fn seq_in_window_equal() {
    // va == vs: only N(R) == va is valid (empty window).
    assert!(s8(3).in_window(s8(3), s8(3)));
    assert!(!s8(4).in_window(s8(3), s8(3)));
}

// --- Modulus ---

#[test]
fn modulus_mod8_value_is_8() {
    assert_eq!(Modulus::Mod8.value(), 8);
}

#[test]
fn modulus_mod128_value_is_128() {
    assert_eq!(Modulus::Mod128.value(), 128);
}

#[test]
fn modulus_mod8_max_window_is_7() {
    assert_eq!(Modulus::Mod8.max_window(), 7);
}

#[test]
fn modulus_mod128_max_window_is_127() {
    assert_eq!(Modulus::Mod128.max_window(), 127);
}

// --- Mod-128 control field ---

#[test]
fn decode_mod128_i_frame() {
    // N(S)=42, P=1, N(R)=99.
    // Byte 0: 42 << 1 = 84 (0x54), bit 0 = 0.
    // Byte 1: 99 << 1 | 1 = 199 (0xC7).
    let cf = decode_control_mod128([0x54, 0xC7], CommandResponse::Command).unwrap();
    assert_eq!(cf, ControlField::I { ns: s128(42), nr: s128(99), poll: Poll::Poll });
}

#[test]
fn decode_mod128_s_frame_rr() {
    // RR: SS=00, P/F=0, N(R)=50.
    // Byte 0: (00 << 2) | 01 = 0x01.
    // Byte 1: 50 << 1 | 0 = 100 (0x64).
    let cf = decode_control_mod128([0x01, 0x64], CommandResponse::Command).unwrap();
    assert_eq!(
        cf,
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: s128(50),
            poll_final: PollFinal::Poll(Poll::NoPoll),
        }
    );
}

#[test]
fn encode_mod128_i_frame_roundtrip() {
    let cf = ControlField::I { ns: s128(42), nr: s128(99), poll: Poll::Poll };
    let ControlBytes::Two(encoded) = encode_control(&cf) else {
        panic!("two bytes at modulo 128");
    };
    let decoded = decode_control_mod128(encoded, CommandResponse::Command).unwrap();
    assert_eq!(decoded, cf);
}

#[test]
fn encode_mod128_s_frame_roundtrip() {
    let cf = ControlField::S {
        kind: SupervisoryKind::Srej,
        nr: s128(100),
        poll_final: PollFinal::Poll(Poll::Poll),
    };
    let ControlBytes::Two(encoded) = encode_control(&cf) else {
        panic!("two bytes at modulo 128");
    };
    let decoded = decode_control_mod128(encoded, CommandResponse::Command).unwrap();
    assert_eq!(decoded, cf);
}

// --- Frame::parse_with_modulus Mod128 ---

#[test]
fn parse_mod128_i_frame_two_byte_control() {
    // Build a mod-128 I-frame: NJ7P ← N7LEM, N(S)=42, N(R)=99, P=1.
    let i_ctrl = ControlField::I { ns: s128(42), nr: s128(99), poll: Poll::Poll };
    let frame = Frame {
        path: Path::command(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
        ),
        body: Body::I {
            ns: s128(42),
            nr: s128(99),
            poll: Poll::Poll,
            pid: Pid::NoLayer3,
            info: Bytes::from_static(b"mod128"),
        },
    };
    let encoded = frame.encode();

    // Parse with Mod128 — should recover the 2-byte control field.
    let parsed = Frame::parse_with_modulus(&encoded, Modulus::Mod128).unwrap();
    assert_eq!(parsed.control(), i_ctrl);
    assert_eq!(parsed.pid(), Some(Pid::NoLayer3));
    assert_eq!(&parsed.info()[..], b"mod128");
}

#[test]
fn parse_mod128_u_frame_still_one_byte() {
    // U-frames are always 1-byte control regardless of modulus.
    let frame = Frame::parse_with_modulus(&SABM_FRAME, Modulus::Mod128).unwrap();
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) }
    );
}

#[test]
fn parse_mod128_too_short_for_control() {
    // 14 address bytes + 1 byte = 15, but mod-128 I/S needs 2 control bytes.
    // Craft a byte stream that looks like an I-frame (bit 0 = 0) but
    // has only 1 byte after the address.
    let mut bytes = [0u8; 15];
    // Destination: NJ7P-0, C=1, ext=0
    bytes[0..7].copy_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0]);
    // Source: N7LEM-0, C=0, ext=1
    bytes[7..14].copy_from_slice(&[0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61]);
    // Single control byte: 0x00 → looks like I-frame (bit 0 = 0).
    bytes[14] = 0x00;

    let result = Frame::parse_with_modulus(&bytes, Modulus::Mod128);
    assert_eq!(result, Err(Error::TooShort(15)));
}

// --- Control field bitfield layout verification ---

#[test]
fn i_control_mod8_layout() {
    // I-frame: N(R)=3, P=1, N(S)=5 → 0x7A
    let ctl = IControlMod8::from_bits(0x7A);
    assert_eq!(ctl.i_marker(), 0);
    assert_eq!(ctl.ns(), 5);
    assert!(ctl.poll());
    assert_eq!(ctl.nr(), 3);
}

#[test]
fn i_control_mod8_roundtrip() {
    let ctl = IControlMod8::new().with_ns(2).with_poll(true).with_nr(7);
    // (7<<5)|(1<<4)|(2<<1)|0 = 0xF4
    assert_eq!(ctl.into_bits(), 0xF4);
}

#[test]
fn s_control_mod8_layout() {
    // S-frame: 0x2F decoded as mod-8 → SABM (that's U, wrong test)
    // RR: N(R)=4, P/F=0, SS=00 → (4<<5)|(0<<4)|(0<<2)|01 = 0x81
    let ctl = SControlMod8::from_bits(0x81);
    assert_eq!(ctl.s_marker(), 1); // bits 0-1 = 01
    assert_eq!(ctl.ss(), 0); // RR
    assert!(!ctl.poll_final());
    assert_eq!(ctl.nr(), 4);
}

#[test]
fn s_control_mod8_roundtrip() {
    // REJ: SS=10, N(R)=6, P/F=1 → (6<<5)|(1<<4)|(2<<2)|01 = 0xC0|0x10|0x08|0x01 = 0xD9
    let ctl = SControlMod8::new().with_s_marker(1).with_ss(2).with_poll_final(true).with_nr(6);
    assert_eq!(ctl.into_bits(), 0xD9);
}

#[test]
fn i_control_mod128_layout() {
    // Byte 0: N(S)=42 → (42<<1)|0 = 0x54
    let b0 = IControlMod128B0::from_bits(0x54);
    assert_eq!(b0.i_marker(), 0);
    assert_eq!(b0.ns(), 42);

    // Byte 1: N(R)=100, P=1 → (100<<1)|1 = 0xC9
    let b1 = ControlMod128B1::from_bits(0xC9);
    assert!(b1.poll_final());
    assert_eq!(b1.nr(), 100);
}

#[test]
fn s_control_mod128_layout() {
    // Byte 0: SS=11(SREJ), marker=01 → (3<<2)|01 = 0x0D
    let b0 = SControlMod128B0::from_bits(0x0D);
    assert_eq!(b0.s_marker(), 1);
    assert_eq!(b0.ss(), 3);

    // Byte 1: N(R)=50, P/F=0 → (50<<1)|0 = 0x64
    let b1 = ControlMod128B1::from_bits(0x64);
    assert!(!b1.poll_final());
    assert_eq!(b1.nr(), 50);
}

// --- Display impls ---

#[test]
fn control_decode_error_display_unknown_u_frame() {
    let e = ControlDecodeError::UnknownUFrame(0xAB);
    assert_eq!(e.to_string(), "unknown U-frame control byte: 0xAB");
}

#[test]
fn frame_error_display_too_short() {
    let e = Error::TooShort(5);
    assert_eq!(e.to_string(), "frame too short: 5 bytes (minimum 15)");
}

#[test]
fn frame_error_display_address() {
    let e = Error::Address(DecodeError::InvalidChar { byte_index: 2, raw: 0x01 });
    assert_eq!(e.to_string(), "address decode error: invalid character byte 0x01 at index 2");
}

#[test]
fn frame_error_display_unterminated_chain() {
    let e = Error::UnterminatedAddressChain;
    assert_eq!(e.to_string(), "address chain has no extension-bit terminator");
}

#[test]
fn frame_error_display_control() {
    let e = Error::Control(ControlDecodeError::UnknownUFrame(0xFF));
    assert_eq!(e.to_string(), "control field error: unknown U-frame control byte: 0xFF");
}

#[test]
fn frame_error_source_address() {
    use std::error::Error as StdError;
    let e = Error::Address(DecodeError::InvalidChar { byte_index: 0, raw: 0x01 });
    assert!(e.source().is_some());
}

#[test]
fn frame_error_source_control() {
    use std::error::Error as StdError;
    let e = Error::Control(ControlDecodeError::UnknownUFrame(0xFF));
    assert!(e.source().is_some());
}

#[test]
fn frame_error_source_too_short_is_none() {
    use std::error::Error as StdError;
    let e = Error::TooShort(0);
    assert!(e.source().is_none());
}

#[test]
fn frame_error_source_unterminated_is_none() {
    use std::error::Error as StdError;
    let e = Error::UnterminatedAddressChain;
    assert!(e.source().is_none());
}

// --- Frame accessor methods ---

#[test]
fn frame_dst_id_returns_destination() {
    let frame = Frame::parse(&FIG34).unwrap();
    assert_eq!(*frame.dst_id(), station::Id::try_from("NJ7P").unwrap());
}

#[test]
fn frame_src_id_returns_source() {
    let frame = Frame::parse(&FIG34).unwrap();
    assert_eq!(*frame.src_id(), station::Id::try_from("N7LEM").unwrap());
}

#[test]
fn frame_control_accessor() {
    let frame = Frame::parse(&SABM_FRAME).unwrap();
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) }
    );
}

#[test]
fn frame_info_accessor_empty() {
    let frame = Frame::parse(&FIG34).unwrap();
    assert!(frame.info().is_empty());
}

#[test]
fn frame_info_accessor_with_payload() {
    let frame = Frame::parse(&UI_HELLO).unwrap();
    assert_eq!(&frame.info()[..], b"Hello");
}

// --- Frame::parse edge cases ---

#[test]
fn parse_unknown_control_field() {
    // Build a valid address chain then put an unknown U-frame byte.
    // 0xC3 with bits 0-1 = 11 (U-frame), M-bits don't match any known type.
    // 0x23 = 0b00100011: bits 0-1 = 11 (U), M-bits = 00-01-0 → not a known U-frame.
    let mut bytes = SABM_FRAME;
    bytes[14] = 0x23; // Unknown U-frame M-bits.
    let result = Frame::parse(&bytes);
    assert_eq!(result, Err(Error::Control(ControlDecodeError::UnknownUFrame(0x23))));
}

#[test]
fn parse_unterminated_digipeater_chain() {
    // Source ext=0 (has digipeaters) but the frame ends before digipeater data.
    let mut bytes = [0u8; 15];
    // Destination: NJ7P-0, C=1, ext=0
    bytes[0..7].copy_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0]);
    // Source: N7LEM-0, C=0, ext=0 (signals digipeaters follow)
    bytes[7..14].copy_from_slice(&[0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60]);
    // Only 1 byte left, need 7 for digipeater.
    bytes[14] = 0x00;
    let result = Frame::parse(&bytes);
    assert_eq!(result, Err(Error::UnterminatedAddressChain));
}

#[test]
fn parse_destination_ext_bit_set_rejects() {
    // If destination has extension bit set, the frame is malformed
    // (too few addresses).
    let mut bytes = SABM_FRAME;
    bytes[6] |= 0x01; // Set destination extension bit.
    let result = Frame::parse(&bytes);
    // Destination ext=1 triggers the TooShort early return.
    assert_eq!(result, Err(Error::TooShort(15)));
}

#[test]
fn parse_two_digipeaters() {
    // Build a frame with two digipeaters in the chain.
    let mut bytes = Vec::with_capacity(30);
    // Destination: NJ7P-0, C=1, ext=0
    bytes.extend_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0]);
    // Source: N7LEM-0, C=0, ext=0 (digipeaters follow)
    bytes.extend_from_slice(&[0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60]);
    // Digi 1: N7OO-1, H=1, ext=0 (not last)
    bytes.extend_from_slice(&[0x9C, 0x6E, 0x9E, 0x9E, 0x40, 0x40, 0xE2]);
    // Digi 2: NJ7P-2, H=0, ext=1 (last)
    bytes.extend_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0x65]);
    // Control: SABM with P=1
    bytes.push(0x3F);

    let frame = Frame::parse(&bytes).unwrap();
    assert_eq!(frame.path.digipeaters.len(), 2);
    assert_eq!(frame.path.digipeaters[0].id, station::Id::try_from("N7OO-1").unwrap());
    assert_eq!(frame.path.digipeaters[1].id, station::Id::try_from("NJ7P-2").unwrap());
}

#[test]
fn parse_frame_no_control_byte_after_address() {
    // Exactly 14 bytes of valid addresses but source ext=1 means
    // we expect a control byte at position 14 — but frame is exactly 14 bytes.
    // This triggers TooShort(14) before even getting to the address.
    let result = Frame::parse(&FIG34[..14]);
    assert_eq!(result, Err(Error::TooShort(14)));
}

// --- Poll/Final helpers ---

#[test]
fn poll_is_set_true() {
    assert!(Poll::Poll.is_set());
}

#[test]
fn poll_is_set_false() {
    assert!(!Poll::NoPoll.is_set());
}

#[test]
fn final_is_set_true() {
    assert!(Final::Final.is_set());
}

#[test]
fn final_is_set_false() {
    assert!(!Final::NotFinal.is_set());
}

#[test]
fn final_from_bit_true() {
    assert_eq!(Final::from_bit(true), Final::Final);
}

#[test]
fn final_from_bit_false() {
    assert_eq!(Final::from_bit(false), Final::NotFinal);
}

// --- poll_final accessor on Frame ---

#[test]
fn frame_poll_final_i_frame() {
    let frame = Frame::parse(&FIG34).unwrap();
    // FIG34 has P=1.
    assert!(frame.poll_final());
}

#[test]
fn frame_poll_final_s_frame() {
    let frame = Frame::parse(&RR_FRAME).unwrap();
    // RR_FRAME has P/F=0.
    assert!(!frame.poll_final());
}

#[test]
fn frame_poll_final_u_frame() {
    let frame = Frame::parse(&SABM_FRAME).unwrap();
    // SABM_FRAME has P=1.
    assert!(frame.poll_final());
}

// --- Seq Display ---

#[test]
fn seq_display() {
    assert_eq!(s8(5).to_string(), "5");
    assert_eq!(s128(100).to_string(), "100");
}

// --- Seq::new rejects out of range ---

#[test]
fn seq_new_rejects_out_of_range_mod8() {
    assert!(Seq::new(8, Modulus::Mod8).is_none());
}

#[test]
fn seq_new_rejects_out_of_range_mod128() {
    assert!(Seq::new(128, Modulus::Mod128).is_none());
}

// --- Seq distance_from ---

#[test]
fn seq_distance_from_no_wrap() {
    assert_eq!(s8(5).distance_from(s8(2)), 3);
}

#[test]
fn seq_distance_from_with_wrap() {
    // 1 - 6 mod 8 = 3
    assert_eq!(s8(1).distance_from(s8(6)), 3);
}

#[test]
fn a_control_field_is_one_byte_at_modulo_8_two_at_modulo_128_and_a_u_frame_one_at_either() {
    let i = |ns, nr| ControlField::I { ns, nr, poll: Poll::Poll };
    assert_eq!(encode_control(&i(s8(1), s8(2))), ControlBytes::One(0x52));
    assert_eq!(encode_control(&i(s128(42), s128(99))), ControlBytes::Two([0x54, 0xC7]));
    let s = |nr| ControlField::S {
        kind: SupervisoryKind::Srej,
        nr,
        poll_final: PollFinal::Poll(Poll::Poll),
    };
    assert_eq!(encode_control(&s(s8(5))), ControlBytes::One(0xBD));
    assert_eq!(encode_control(&s(s128(100))), ControlBytes::Two([0x0D, 0xC9]));
    let u = ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) };
    assert_eq!(encode_control(&u), ControlBytes::One(0x3F));
    assert_eq!(encode_control(&u).as_bytes(), &[0x3F]);
    assert_eq!(encode_control(&s(s128(100))).as_bytes(), &[0x0D, 0xC9]);
}

// --- From impls for Error ---

#[test]
fn error_from_decode_error() {
    let de = DecodeError::InvalidChar { byte_index: 0, raw: 0x01 };
    let e: Error = de.into();
    assert!(matches!(e, Error::Address(_)));
}

#[test]
fn error_from_control_decode_error() {
    let cde = ControlDecodeError::UnknownUFrame(0xFF);
    let e: Error = cde.into();
    assert!(matches!(e, Error::Control(_)));
}

// --- parsing ---

#[test]
fn parse_sabm_frame() {
    // Known SABM frame from earlier tests.
    let frame = Frame::command_u(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        Unnumbered::Sabm,
        Poll::Poll,
    );
    let bytes = frame.encode();
    let parsed = Frame::parse(&bytes).unwrap();
    assert_eq!(parsed.path.dst.id, station::Id::try_from("NJ7P").unwrap());
    assert_eq!(parsed.path.src.id, station::Id::try_from("N7LEM").unwrap());
    assert!(parsed.path.digipeaters.is_empty());
    assert_eq!(
        parsed.control(),
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) }
    );
    assert!(parsed.info().is_empty());
}

#[test]
fn parse_i_frame_with_info() {
    let frame = Frame::command_i(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        s8(0),
        s8(0),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(b"Hello"),
    );
    let bytes = frame.encode();
    let parsed = Frame::parse(&bytes).unwrap();
    assert_eq!(parsed.pid(), Some(Pid::NoLayer3));
    assert_eq!(&parsed.info()[..], b"Hello");
}

#[test]
fn parse_too_short_at_the_control_field() {
    assert_eq!(Frame::parse(&[0x00; 10]), Err(Error::TooShort(10)));
}

// --- The addresses are one path, whichever way the frame is held ---

#[test]
fn the_addresses_are_one_path_whichever_way_the_frame_is_held() {
    let bytes = v22_i_frame().encode();
    let addressed = Addressed::parse(&bytes).unwrap();
    let frame = Frame::parse_with_modulus(&bytes, Modulus::Mod128).unwrap();
    assert_eq!(addressed.path(), frame.path());
    let path = frame.path();
    assert_eq!(path.dst_id(), &station::Id::try_from("NJ7P").unwrap());
    assert_eq!(path.src_id(), &station::Id::try_from("N7LEM").unwrap());
    assert_eq!(path.digipeaters(), vec![]);
    assert_eq!(path.command_response(), CommandResponse::Command);
    assert!(path.complete());
    assert!(!path.digipeated());
    assert!(!path.from_dama_master());
    assert_eq!(path.encode(), &bytes[..14], "the address field, as it went out");
}

// --- Digipeating: the next unrepeated hop, if it is ours ---

fn wire(s: &str, c_or_h: bool) -> WireId {
    WireId::new(station::Id::try_from(s).unwrap(), c_or_h)
}

fn id(s: &str) -> station::Id {
    station::Id::try_from(s).unwrap()
}

/// NJ7P <- N7LEM, with `digipeaters` on the way.
fn path(digipeaters: Vec<WireId>) -> Path {
    Path { dst: wire("NJ7P", true), src: wire("N7LEM", false), digipeaters }
}

#[test]
fn the_next_hop_is_repeated_when_it_is_ours() {
    let mut path = path(vec![wire("VK3XX-1", false)]);
    assert_eq!(path.repeat(&[id("VK3XX-1")]), Some(id("VK3XX-1")));
    assert!(path.digipeaters[0].c_or_h, "H bit set");
    assert_eq!(path.dst, wire("NJ7P", true), "the ends are untouched");
    assert_eq!(path.src, wire("N7LEM", false));
    assert!(path.complete());
}

#[test]
fn a_hop_that_is_not_ours_is_left_alone() {
    let mut path = path(vec![wire("OTHER", false)]);
    assert_eq!(path.repeat(&[id("VK3XX-1")]), None);
    assert!(!path.digipeaters[0].c_or_h, "H bit stays clear");
}

#[test]
fn an_alias_is_ours_too() {
    let mut path = path(vec![wire("RELAY", false)]);
    assert_eq!(path.repeat(&[id("RELAY")]), Some(id("RELAY")));
    assert!(path.digipeaters[0].c_or_h);
}

#[test]
fn the_second_hop_is_repeated_once_the_first_has_been() {
    let mut path = path(vec![wire("A", true), wire("B", false)]);
    assert_eq!(path.repeat(&[id("B")]), Some(id("B")));
    assert!(path.digipeaters[0].c_or_h, "first H stays set");
    assert!(path.digipeaters[1].c_or_h, "second H set");
}

#[test]
fn a_later_hop_of_ours_waits_for_the_one_before_it() {
    let mut path = path(vec![wire("A", false), wire("B", false)]);
    assert_eq!(path.repeat(&[id("B")]), None, "A must repeat first");
}

#[test]
fn nothing_to_repeat_with_no_digipeaters_or_all_repeated() {
    assert_eq!(path(vec![]).repeat(&[id("VK3XX-1")]), None);
    let mut done = path(vec![wire("A", true), wire("B", true)]);
    assert_eq!(done.repeat(&[id("A"), id("B")]), None);
}

#[test]
fn an_addressed_frame_is_digipeated_with_the_rest_as_it_came() {
    let mut frame = Addressed {
        path: path(vec![wire("RELAY", false)]),
        rest: Bytes::from_static(&[0x03, 0xF0]),
    };
    assert_eq!(frame.digipeat(&[id("RELAY")]), Some(id("RELAY")));
    assert_eq!(frame.encode()[21..], [0x03, 0xF0]);
    assert!(frame.path_complete());
}

fn shown(path: &Path) -> String {
    path.hops()
        .map(|(id, repeated)| format!("{id}{}", if repeated { "*" } else { "" }))
        .collect::<Vec<_>>()
        .join(",")
}

fn heard(via: &str) -> Path {
    path(
        via.split(',')
            .filter(|hop| !hop.is_empty())
            .map(|hop| match hop.strip_suffix('*') {
                Some(hop) => wire(hop, true),
                None => wire(hop, false),
            })
            .collect(),
    )
}

fn trace(name: &str, hops: u8) -> n_n::Alias {
    n_n::Alias::new(name, hops, n_n::Kind::Trace).unwrap()
}

fn flood(name: &str, hops: u8) -> n_n::Alias {
    n_n::Alias::new(name, hops, n_n::Kind::Flood).unwrap()
}

fn passed(via: &str, aliases: &[n_n::Alias]) -> Option<String> {
    let mut path = heard(via);
    path.repeat_n_n(aliases, id("VK3XX-1")).then(|| shown(&path))
}

#[test]
fn a_trace_hop_is_passed_with_our_callsign_before_it() {
    let aliases = [trace("WIDE", 2)];
    assert_eq!(passed("WIDE2-2", &aliases).as_deref(), Some("VK3XX-1*,WIDE2-1"));
    assert_eq!(passed("W1AW*,WIDE2-1", &aliases).as_deref(), Some("W1AW*,VK3XX-1*,WIDE2*"));
    assert_eq!(passed("WIDE1-1,WIDE2-2", &aliases).as_deref(), Some("VK3XX-1*,WIDE1*,WIDE2-2"));
}

#[test]
fn a_trace_hop_in_a_full_path_is_only_counted_down() {
    let aliases = [trace("WIDE", 2)];
    assert_eq!(
        passed("A*,B*,C*,D*,E*,F*,G*,WIDE2-2", &aliases).as_deref(),
        Some("A*,B*,C*,D*,E*,F*,G*,WIDE2-1")
    );
    assert_eq!(
        passed("A*,B*,C*,D*,E*,F*,G*,WIDE2-1", &aliases).as_deref(),
        Some("A*,B*,C*,D*,E*,F*,G*,WIDE2*")
    );
    assert_eq!(
        passed("A*,B*,C*,D*,E*,F*,WIDE2-1", &aliases).as_deref(),
        Some("A*,B*,C*,D*,E*,F*,VK3XX-1*,WIDE2*")
    );
}

#[test]
fn a_flood_hop_is_counted_down_without_our_callsign() {
    let aliases = [flood("TEMP", 2)];
    assert_eq!(passed("TEMP2-2", &aliases).as_deref(), Some("TEMP2-1"));
    assert_eq!(passed("W1AW*,TEMP2-1,WIDE2-2", &aliases).as_deref(), Some("W1AW*,TEMP2*,WIDE2-2"));
}

#[test]
fn each_alias_is_passed_as_its_kind() {
    let aliases = [trace("WIDE", 2), flood("TEMP", 3)];
    assert_eq!(passed("WIDE2-2", &aliases).as_deref(), Some("VK3XX-1*,WIDE2-1"));
    assert_eq!(passed("TEMP3-3", &aliases).as_deref(), Some("TEMP3-2"));
}

#[test]
fn an_n_n_hop_not_next_or_not_within_the_hops_is_left_alone() {
    let aliases = [trace("WIDE", 2), flood("TEMP", 2)];
    for via in ["", "WIDE2-2*", "W1AW,WIDE2-2", "WIDE3-3", "WIDE2-3", "WIDE2", "TEMP3-1", "RELAY"] {
        assert_eq!(passed(via, &aliases), None, "{via}");
        let mut path = heard(via);
        path.repeat_n_n(&aliases, id("VK3XX-1"));
        assert_eq!(path, heard(via), "{via} left as it was");
    }
}

#[test]
fn an_addressed_frame_is_passed_by_an_n_n_alias_with_the_rest_as_it_came() {
    let mut frame = Addressed { path: heard("WIDE1-1"), rest: Bytes::from_static(&[0x03, 0xF0]) };
    assert!(frame.digipeat_n_n(&[trace("WIDE", 2)], id("VK3XX-1")));
    assert_eq!(shown(frame.path()), "VK3XX-1*,WIDE1*");
    assert_eq!(frame.encode()[28..], [0x03, 0xF0]);
}

// --- Parsed to the addresses, the rest as it came ---

/// A mod-128 I-frame, NJ7P <- N7LEM, whose control field is two bytes.
fn v22_i_frame() -> Frame {
    Frame::command_i(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        Seq::new(42, Modulus::Mod128).unwrap(),
        Seq::new(99, Modulus::Mod128).unwrap(),
        Poll::Poll,
        Pid::NoLayer3,
        Bytes::from_static(b"mod128"),
    )
}

#[test]
fn addressed_keeps_the_rest_as_it_came() {
    let bytes = v22_i_frame().encode();
    let addressed = Addressed::parse(&bytes).unwrap();
    assert_eq!(addressed.dst_id(), &station::Id::try_from("NJ7P").unwrap());
    assert_eq!(addressed.src_id(), &station::Id::try_from("N7LEM").unwrap());
    assert!(addressed.path.digipeaters.is_empty());
    assert_eq!(&addressed.rest[..], &bytes[14..], "two control bytes, PID, info");
    assert_eq!(addressed.encode(), bytes);
}

#[test]
fn addressed_reads_the_control_field_at_the_links_modulus() {
    let frame = v22_i_frame();
    let addressed = Addressed::parse(&frame.encode()).unwrap();
    assert_eq!(addressed.into_frame(Modulus::Mod128), Ok(frame));
}

#[test]
fn addressed_names_a_u_frame_under_either_modulus() {
    let u = |kind| {
        Frame::command_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            kind,
            Poll::Poll,
        )
        .encode()
    };
    let named = |bytes: Bytes| Addressed::parse(&bytes).unwrap().unnumbered();
    assert_eq!(named(u(Unnumbered::Sabm)), Some(UnnumberedKind::Sabm));
    assert_eq!(named(u(Unnumbered::Sabme)), Some(UnnumberedKind::Sabme));
    let ui = Frame::ui(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        &[],
        Pid::NoLayer3,
        b"",
    );
    assert_eq!(named(ui.encode()), Some(UnnumberedKind::Ui));
    assert_eq!(named(v22_i_frame().encode()), None, "an I-frame is not a U-frame");
}

#[test]
fn addressed_gives_a_ui_frame_whole_under_either_modulus() {
    let ui = Frame::ui(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        &[station::Id::try_from("WIDE2-2").unwrap()],
        Pid::NoLayer3,
        b"hello",
    );
    assert_eq!(Addressed::parse(&ui.encode()).unwrap().ui().map(Frame::from), Some(ui));
}

#[test]
fn addressed_gives_a_ui_frames_path_pid_and_info() {
    let ui = Frame::ui(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        &[station::Id::try_from("WIDE2-2").unwrap()],
        Pid::NetRom,
        b"hello",
    );
    let heard = Addressed::parse(&ui.encode()).unwrap().ui().unwrap();
    assert_eq!(heard.path(), ui.path());
    assert_eq!(heard.pid(), Pid::NetRom);
    assert_eq!(heard.info(), &Bytes::from_static(b"hello"));
}

#[test]
fn addressed_gives_a_ui_frames_info_from_its_own_bytes() {
    let ui = Frame::ui(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        &[],
        Pid::NoLayer3,
        b"hello",
    );
    let addressed = Addressed::parse(&ui.encode()).unwrap();
    let heard = addressed.ui().unwrap();
    assert_eq!(heard.info().as_ptr(), addressed.rest[2..].as_ptr());
}

#[test]
fn addressed_gives_a_polled_ui_frame_with_its_poll_bit_and_pid() {
    let polled = Frame::command_u(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        Unnumbered::Ui(Pid::NoLayer3),
        Poll::Poll,
    )
    .with_info(Bytes::from_static(b"hello"));
    assert!(polled.is_poll());
    assert_eq!(
        polled.body,
        Body::U {
            kind: Unnumbered::Ui(Pid::NoLayer3),
            poll_final: PollFinal::Poll(Poll::Poll),
            info: Bytes::from_static(b"hello"),
        }
    );
    assert_eq!(
        Addressed::parse(&polled.encode()).unwrap().ui().map(Frame::from),
        Some(polled.clone())
    );
    assert_eq!(Frame::parse(&polled.encode()), Ok(polled));
}

#[test]
fn a_ui_frame_with_no_pid_is_refused_at_parse() {
    let ui = Frame::ui(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        &[],
        Pid::NoLayer3,
        b"",
    )
    .encode();
    assert_eq!(ui.len(), 16);
    let bare = &ui[..15];
    assert_eq!(Addressed::parse(bare), Err(Error::TooShort(15)));
    assert_eq!(Frame::parse(bare), Err(Error::TooShort(15)));
    assert_eq!(Frame::parse_with_modulus(bare, Modulus::Mod128), Err(Error::TooShort(15)));
    assert_eq!(crate::classify(bare), Err(crate::ClassifyError::Unrecognized));
}

#[test]
fn only_a_ui_frame_of_the_unnumbered_frames_has_a_pid() {
    for (kind, wire, pid) in [
        (Unnumbered::Sabm, UnnumberedKind::Sabm, None),
        (Unnumbered::Sabme, UnnumberedKind::Sabme, None),
        (Unnumbered::Disc, UnnumberedKind::Disc, None),
        (Unnumbered::Dm, UnnumberedKind::Dm, None),
        (Unnumbered::Ua, UnnumberedKind::Ua, None),
        (Unnumbered::Frmr, UnnumberedKind::Frmr, None),
        (Unnumbered::Xid, UnnumberedKind::Xid, None),
        (Unnumbered::Test, UnnumberedKind::Test, None),
        (Unnumbered::Ui(Pid::NetRom), UnnumberedKind::Ui, Some(Pid::NetRom)),
    ] {
        assert_eq!(UnnumberedKind::from(kind), wire);
        let frame = Frame::command_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            kind,
            Poll::Poll,
        );
        assert_eq!(
            frame.body,
            Body::U { kind, poll_final: PollFinal::Poll(Poll::Poll), info: Bytes::new() }
        );
        assert_eq!(
            frame.control(),
            ControlField::U { kind: wire, poll_final: PollFinal::Poll(Poll::Poll) }
        );
        assert_eq!(frame.pid(), pid);
        assert_eq!(Frame::parse(&frame.encode()), Ok(frame));
    }
}

#[test]
fn addressed_gives_no_ui_frame_for_any_other_frame() {
    let sabm = Frame::command_u(
        station::Id::try_from("NJ7P").unwrap(),
        station::Id::try_from("N7LEM").unwrap(),
        Unnumbered::Sabm,
        Poll::Poll,
    );
    assert_eq!(Addressed::parse(&sabm.encode()).unwrap().ui(), None);
    assert_eq!(Addressed::parse(&v22_i_frame().encode()).unwrap().ui(), None);
}

#[test]
fn addressed_rejects_what_the_whole_parse_rejected() {
    assert_eq!(Addressed::parse(&[0u8; 14]), Err(Error::TooShort(14)));
    let mut unknown_u = v22_i_frame().encode().to_vec();
    unknown_u[14] = 0xFF;
    assert!(matches!(
        Addressed::parse(&unknown_u),
        Err(Error::Control(ControlDecodeError::UnknownUFrame(0xFF)))
    ));
}

#[test]
fn a_frame_that_ends_with_its_addresses_is_too_short_at_its_length() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0]);
    bytes.extend_from_slice(&[0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60]);
    bytes.extend_from_slice(&[0x9C, 0x6E, 0x9E, 0x9E, 0x40, 0x40, 0xE2]);
    bytes.extend_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0x65]);
    assert_eq!(Addressed::parse(&bytes), Err(Error::TooShort(28)));
    assert_eq!(Addressed::parse(&bytes[..25]), Err(Error::UnterminatedAddressChain));
    bytes.push(0x3F);
    assert_eq!(Addressed::parse(&bytes).unwrap().rest, Bytes::from_static(&[0x3F]));
}

/// A UI frame sent through two digipeaters names both, neither yet
/// repeated.
#[test]
fn a_ui_frame_goes_by_way_of_its_digipeaters_none_yet_repeated() {
    let frame =
        Frame::ui(id("NJ7P"), id("N7LEM"), &[id("N7OO-1"), id("RELAY")], Pid::NoLayer3, b"hi");
    assert_eq!(
        frame.encode(),
        &[
            0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
            0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60, // src  N7LEM-0, C=0, ext=0
            0x9C, 0x6E, 0x9E, 0x9E, 0x40, 0x40, 0x62, // digi N7OO-1, H=0, ext=0
            0xA4, 0x8A, 0x98, 0x82, 0xB2, 0x40, 0x61, // digi RELAY-0, H=0, ext=1
            0x03, // control: UI, P=0
            0xF0, // PID: No Layer 3
            0x68, 0x69, // info: "hi"
        ][..]
    );
    assert_eq!(frame.digipeaters(), vec![id("N7OO-1"), id("RELAY")]);
    assert!(!frame.path_complete());
    assert_eq!(frame.pid(), Some(Pid::NoLayer3));
}

/// A frame a station sends as though some hops had repeated it already
/// names those first, H set, and then the hops still ahead of it: how
/// a ROSE switch answers a user's link as its far end.
#[test]
fn a_frame_goes_along_hops_repeated_already_and_then_those_ahead() {
    let mut frame = Frame::ui(id("NJ7P"), id("N7LEM"), &[], Pid::NoLayer3, b"hi");
    frame.along(&[(id("N7OO-1"), true), (id("RELAY"), false)]);
    assert_eq!(
        frame.encode(),
        &[
            0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
            0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60, // src  N7LEM-0, C=0, ext=0
            0x9C, 0x6E, 0x9E, 0x9E, 0x40, 0x40, 0xE2, // digi N7OO-1, H=1, ext=0
            0xA4, 0x8A, 0x98, 0x82, 0xB2, 0x40, 0x61, // digi RELAY-0, H=0, ext=1
            0x03, // control: UI, P=0
            0xF0, // PID: No Layer 3
            0x68, 0x69, // info: "hi"
        ][..]
    );
}
/// A frame repeated by its first digipeater and not yet its second.
#[test]
fn a_path_says_which_hops_have_repeated_the_frame() {
    let half_way = [
        0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
        0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60, // src  N7LEM-0, C=0, ext=0
        0x9C, 0x6E, 0x9E, 0x9E, 0x40, 0x40, 0xE2, // digi N7OO-1, H=1, ext=0
        0xA4, 0x8A, 0x98, 0x82, 0xB2, 0x40, 0x61, // digi RELAY-0, H=0, ext=1
        0x03, // control: UI, P=0
        0xF0, // PID: No Layer 3
    ];
    let addressed = Addressed::parse(&half_way).unwrap();
    assert_eq!(addressed.digipeaters(), vec![id("N7OO-1"), id("RELAY")]);
    assert!(addressed.digipeated());
    assert!(!addressed.path_complete());
    assert_eq!(
        addressed.path().hops().collect::<Vec<_>>(),
        vec![(id("N7OO-1"), true), (id("RELAY"), false)]
    );
    assert!(!Addressed::parse(&FIG34).unwrap().digipeated());
    assert!(Frame::parse(&FIG38).unwrap().path_complete());
}

/// A DAMA master's frame differs from ours in the low reserved bit of
/// its source SSID byte and nowhere else.
#[test]
fn a_dama_master_clears_the_low_reserved_bit_of_its_source_and_no_other() {
    let master = Frame::ui(id("NJ7P"), id("N7LEM"), &[], Pid::NoLayer3, b"x").as_dama_master();
    assert_eq!(
        master.encode(),
        &[
            0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
            0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x41, // src  N7LEM-0, C=0, reserved=10, ext=1
            0x03, // control: UI, P=0
            0xF0, // PID: No Layer 3
            0x78, // info: "x"
        ][..]
    );
    assert!(master.from_dama_master());
}

/// Every U-frame kind is its control byte with the P/F bit clear, so
/// setting that bit with `|` or `^` gives the same byte.
#[test]
fn every_unnumbered_kind_is_its_control_byte_with_the_pf_bit_clear() {
    let kinds: Vec<u8> =
        (0..=u8::MAX).filter(|&byte| UnnumberedKind::from_repr(byte).is_some()).collect();
    assert_eq!(kinds, vec![0x03, 0x0F, 0x2F, 0x43, 0x63, 0x6F, 0x87, 0xAF, 0xE3]);
    assert!(kinds.iter().all(|&byte| byte & 0x10 == 0));
}

#[test]
fn a_frame_kind_displays_as_its_mnemonic() {
    assert_eq!(SupervisoryKind::Srej.to_string(), "SREJ");
    assert_eq!(UnnumberedKind::Sabme.to_string(), "SABME");
    assert_eq!(UnnumberedKind::Ui.to_string(), "UI");
}

const EVERY_COMMAND_RESPONSE: [CommandResponse; 3] =
    [CommandResponse::Command, CommandResponse::Response, CommandResponse::OldVersion];

const U_KINDS: [u8; 9] = [0x03, 0x0F, 0x2F, 0x43, 0x63, 0x6F, 0x87, 0xAF, 0xE3];

/// At modulo 8 every bit of the byte means something, so a byte that
/// decodes encodes back to itself.
#[test]
fn every_mod8_control_byte_that_decodes_encodes_back_to_itself() {
    for cr in EVERY_COMMAND_RESPONSE {
        for byte in 0..=u8::MAX {
            if let Ok(control) = decode_control_mod8(byte, cr) {
                assert_eq!(encode_control(&control), ControlBytes::One(byte), "{byte:#04X} {cr:?}");
            }
        }
    }
}

#[test]
fn a_mod8_control_byte_is_refused_exactly_when_it_is_a_u_frame_of_no_known_kind() {
    for cr in EVERY_COMMAND_RESPONSE {
        for byte in 0..=u8::MAX {
            let unknown = byte & 0x03 == 0x03 && !U_KINDS.contains(&(byte & 0xEF));
            assert_eq!(decode_control_mod8(byte, cr).is_err(), unknown, "{byte:#04X} {cr:?}");
        }
    }
}

/// At modulo 128 the first byte of an I or S frame has bits nothing
/// reads, so what decodes is what its encoding decodes to.
#[test]
fn every_mod128_control_field_that_decodes_encodes_to_bytes_that_decode_back_to_it() {
    for cr in EVERY_COMMAND_RESPONSE {
        for (bytes, control) in every_two_bytes()
            .filter_map(|bytes| Some((bytes, decode_control_mod128(bytes, cr).ok()?)))
        {
            assert_eq!(decoded_again(control, cr), Ok(control), "{bytes:02X?} {cr:?}");
        }
    }
}

fn every_two_bytes() -> impl Iterator<Item = [u8; 2]> {
    (0..=u8::MAX).flat_map(|first| (0..=u8::MAX).map(move |second| [first, second]))
}

fn decoded_again(
    control: ControlField,
    cr: CommandResponse,
) -> Result<ControlField, ControlDecodeError> {
    match encode_control(&control) {
        ControlBytes::One(byte) => decode_control_mod8(byte, cr),
        ControlBytes::Two(bytes) => decode_control_mod128(bytes, cr),
    }
}

mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::tests::strategy;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

        #[test]
        fn a_frame_parses_back_at_its_modulus(
            (modulus, frame) in strategy::modulus()
                .prop_flat_map(|modulus| (Just(modulus), strategy::frame(modulus))),
        ) {
            prop_assert_eq!(Frame::parse_with_modulus(&frame.encode(), modulus), Ok(frame));
        }

        #[test]
        fn a_frame_read_to_its_addresses_encodes_as_it_came(
            frame in strategy::modulus().prop_flat_map(strategy::frame),
        ) {
            let bytes = frame.encode();
            prop_assert_eq!(Addressed::parse(&bytes).map(|a| a.encode()), Ok(bytes));
        }

        #[test]
        fn a_frame_read_to_its_addresses_is_whole_as_a_ui_frame_exactly_when_it_is_one(
            frame in strategy::modulus().prop_flat_map(strategy::frame),
        ) {
            let is_ui = matches!(
                frame.control(),
                ControlField::U { kind: UnnumberedKind::Ui, .. }
            );
            let addressed = Addressed::parse(&frame.encode()).unwrap();
            prop_assert_eq!(addressed.ui().map(Frame::from), is_ui.then_some(frame));
        }

        #[test]
        fn any_bytes_parse_or_are_refused(
            bytes in prop::collection::vec(any::<u8>(), 0..128),
            modulus in strategy::modulus(),
        ) {
            let _ = Frame::parse_with_modulus(&bytes, modulus);
            let _ = Addressed::parse(&bytes).map(|a| a.ui());
        }

        #[test]
        fn every_pid_byte_reads_back(byte in any::<u8>()) {
            prop_assert_eq!(Pid::from_byte(byte).to_byte(), byte);
        }

        /// A path from N7LEM to NJ7P through hops named from a pool of
        /// four, the first `repeated` of them already repeated, and a
        /// station answering to some of the four.
        #[test]
        fn a_station_repeats_the_run_of_its_own_hops_next_in_line_and_no_more(
            (pool, hops, repeated, ours) in prop::collection::vec(strategy::id(), 4)
                .prop_flat_map(|pool| {
                    let hops = prop::collection::vec(0..4usize, 0..=8);
                    let ours = prop::collection::vec(any::<bool>(), 4);
                    (Just(pool), hops, ours)
                })
                .prop_flat_map(|(pool, hops, ours)| {
                    let len = hops.len();
                    (Just(pool), Just(hops), 0..=len, Just(ours))
                }),
        ) {
            let our_ids: Vec<station::Id> = pool
                .iter()
                .zip(&ours)
                .filter_map(|(id, &ours)| ours.then_some(*id))
                .collect();
            let mut path = path(
                hops.iter()
                    .enumerate()
                    .map(|(i, &hop)| WireId::new(pool[hop], i < repeated))
                    .collect(),
            );
            let before = path.clone();

            let mut consumed = Vec::new();
            while let Some(id) = path.repeat(&our_ids) {
                consumed.push(id);
                prop_assert!(consumed.len() <= hops.len(), "a hop repeated twice");
            }

            // Exactly the run of our hops that came next, in order.
            let run: Vec<station::Id> = before.digipeaters[repeated..]
                .iter()
                .map(|hop| hop.id)
                .take_while(|id| our_ids.contains(id))
                .collect();
            prop_assert_eq!(&consumed, &run);
            // The H bits: the old prefix and the run, set; the rest,
            // clear.  None is ever cleared.
            for (i, hop) in path.digipeaters.iter().enumerate() {
                prop_assert_eq!(hop.c_or_h, i < repeated + run.len(), "hop {}", i);
                prop_assert_eq!(hop.id, before.digipeaters[i].id);
            }
            // What stops it: the path is done, or its next hop is not
            // ours.
            let next = path.digipeaters.iter().find(|hop| !hop.c_or_h);
            prop_assert!(next.is_none_or(|hop| !our_ids.contains(&hop.id)));
            prop_assert_eq!(path.complete(), next.is_none());
            prop_assert_eq!((path.dst, path.src), (before.dst, before.src));
        }

        /// Stations each answering to one hop of a path, in turn, carry
        /// the frame the whole way: each repeats its own hop and none
        /// other, and the path is complete when the last one has.
        #[test]
        fn a_chain_of_digipeaters_completes_the_path_one_hop_each(
            hops in prop::collection::vec(strategy::id(), 1..=8)
                .prop_filter("distinct hops", |hops| {
                    hops.iter().enumerate().all(|(i, id)| !hops[..i].contains(id))
                }),
        ) {
            let mut path = path(hops.iter().map(|&id| WireId::new(id, false)).collect());
            for (i, &station) in hops.iter().enumerate() {
                prop_assert!(!path.complete());
                prop_assert_eq!(path.repeat(&[station]), Some(station));
                prop_assert_eq!(path.repeat(&[station]), None, "one hop each");
                let set = path.digipeaters.iter().filter(|hop| hop.c_or_h).count();
                prop_assert_eq!(set, i + 1);
            }
            prop_assert!(path.complete());
        }

        #[test]
        fn an_n_n_hop_next_in_line_is_passed_by_the_rule_and_nothing_else_changes(
            repeated in prop::collection::vec(strategy::id(), 0..=7),
            name in prop_oneof![Just("WIDE"), Just("WIDX"), Just("WID")],
            digit in 0u8..=9,
            left in strategy::ssid(),
            after in prop::collection::vec(strategy::id(), 0..=1),
            hops in 1u8..=n_n::MAX_HOPS,
            kind in prop_oneof![Just(n_n::Kind::Trace), Just(n_n::Kind::Flood)],
        ) {
            let ours = station::Id::try_from("VK3XX-1").unwrap();
            let call = urf::types::station::Callsign::new(&format!("{name}{digit}")).unwrap();
            let hop = station::Id::new(call, left);
            let after = &after[..after.len().min(7 - repeated.len())];
            let before_hop = repeated.iter().map(|&id| WireId::new(id, true));
            let after_hop = after.iter().map(|&id| WireId::new(id, false));
            let before = path(
                before_hop
                    .clone()
                    .chain([WireId::new(hop, false)])
                    .chain(after_hop.clone())
                    .collect(),
            );
            let mut passed = before.clone();
            let alias = n_n::Alias::new("WIDE", hops, kind).unwrap();

            let answered = passed.repeat_n_n(&[alias], ours);

            let left = u8::from(left);
            if name != "WIDE" || left == 0 || left > digit || digit > hops {
                prop_assert!(!answered);
                prop_assert_eq!(passed, before);
                return Ok(());
            }
            prop_assert!(answered);
            let counted = WireId::new(
                hop.with_ssid(station::Ssid::from_repr(left - 1).unwrap()),
                left == 1,
            );
            let traced = kind == n_n::Kind::Trace && before.digipeaters.len() < 8;
            let inserted = traced.then(|| WireId::new(ours, true));
            let expected: Vec<WireId> = before_hop
                .chain(inserted)
                .chain([counted])
                .chain(after_hop)
                .collect();
            prop_assert_eq!(passed.digipeaters, expected);
            prop_assert_eq!((passed.dst, passed.src), (before.dst, before.src));
        }
    }
}

fn preempted(via: &str, ours: &[&str], how: Preempt) -> Option<String> {
    let mut path = heard(via);
    let ours: Vec<station::Id> = ours.iter().map(|hop| id(hop)).collect();
    path.preempt(&ours, id("VK3XX-1"), how).then(|| shown(&path))
}

#[test]
fn a_preempted_hop_takes_our_callsign_and_marks_the_hops_before_it() {
    assert_eq!(
        preempted("WIDE1-1,VK3XX-1", &["VK3XX-1"], Preempt::Mark).as_deref(),
        Some("WIDE1-1*,VK3XX-1*")
    );
    assert_eq!(
        preempted("W1AW*,WIDE1-1,RELAY,WIDE2-1", &["VK3XX-1", "RELAY"], Preempt::Mark).as_deref(),
        Some("W1AW*,WIDE1-1*,VK3XX-1*,WIDE2-1")
    );
}

#[test]
fn a_preempted_hop_takes_our_callsign_and_drops_the_hops_before_it() {
    assert_eq!(
        preempted("WIDE1-1,VK3XX-1", &["VK3XX-1"], Preempt::Drop).as_deref(),
        Some("VK3XX-1*")
    );
    assert_eq!(
        preempted("W1AW*,WIDE1-1,RELAY,WIDE2-1", &["VK3XX-1", "RELAY"], Preempt::Drop).as_deref(),
        Some("VK3XX-1*,WIDE2-1")
    );
}

#[test]
fn a_path_naming_none_of_ours_unrepeated_is_not_preempted() {
    for via in ["", "WIDE1-1,WIDE2-2", "VK3XX-1*,WIDE2-2", "W1AW,WIDE2-1"] {
        for how in [Preempt::Mark, Preempt::Drop] {
            assert_eq!(preempted(via, &["VK3XX-1"], how), None, "{via} {how:?}");
        }
    }
}

#[test]
fn an_n_n_alias_of_ours_is_never_preempted() {
    for (how, past) in [(Preempt::Mark, "WIDE2-2*,WIDE1-1*,VK3XX-1*"), (Preempt::Drop, "VK3XX-1*")]
    {
        assert_eq!(preempted("WIDE2-2,WIDE1-1", &["VK3XX-1", "WIDE1-1"], how), None, "{how:?}");
        assert_eq!(
            preempted("WIDE2-2,WIDE1-1,RELAY", &["WIDE1-1", "RELAY"], how).as_deref(),
            Some(past),
            "{how:?}"
        );
    }
}

#[test]
fn a_bad_digipeater_address_is_a_bad_address_not_an_unterminated_chain() {
    let mut bytes = [0u8; 22];
    bytes[0..7].copy_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0]);
    bytes[7..14].copy_from_slice(&[0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60]);
    bytes[14..21].copy_from_slice(&[0x01, 0x40, 0x40, 0x40, 0x40, 0x40, 0x61]);
    bytes[21] = 0x03;
    assert_eq!(
        Frame::parse(&bytes),
        Err(Error::Address(DecodeError::InvalidChar { byte_index: 0, raw: 0x01 }))
    );
}

#[test]
fn decode_mod128_reads_a_u_frame_from_its_first_byte() {
    assert_eq!(
        decode_control_mod128([0x3F, 0x00], CommandResponse::Command),
        Ok(ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) })
    );
}

#[test]
fn a_parse_error_is_its_own_inner_error() {
    assert_eq!(
        <Error as ParserError<Input<'_>>>::into_inner(Error::UnterminatedAddressChain),
        Ok(Error::UnterminatedAddressChain)
    );
}

#[test]
fn an_addressed_frame_is_preempted_as_its_path_is() {
    let bytes =
        Frame::ui(id("APRS"), id("W1AW"), &[id("WIDE1-1"), id("VK3XX-1")], Pid::NoLayer3, b"")
            .encode();
    let mut addressed = Addressed::parse(&bytes).unwrap();
    assert!(addressed.preempt(&[id("VK3XX-1")], id("VK3XX-1"), Preempt::Drop));
    assert_eq!(addressed.digipeaters(), [id("VK3XX-1")]);
}

#[test]
fn an_i_frame_with_no_pid_is_refused() {
    let bytes = v22_i_frame().encode();
    let bare = &bytes[..16];
    assert_eq!(
        Addressed::parse(bare).unwrap().into_frame(Modulus::Mod128),
        Err(Error::TooShort(2)),
    );
    assert_eq!(Frame::parse_with_modulus(bare, Modulus::Mod128), Err(Error::TooShort(16)),);
}

#[test]
fn an_i_frame_carries_its_pid() {
    let frame = Frame::parse_with_modulus(&v22_i_frame().encode(), Modulus::Mod128).unwrap();
    let Body::I { pid, .. } = frame.body else {
        panic!("an I frame: {frame:?}");
    };
    assert_eq!(pid, Pid::NoLayer3);
}
