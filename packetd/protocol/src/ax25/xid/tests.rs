// SPDX-License-Identifier: ISC

use super::*;
use crate::ax25::state::RetriesRestart;

fn v22_negotiated() -> NegotiatedParams {
    NegotiatedParams {
        window_size: WindowSize::new(7, Modulus::Mod128).unwrap(),
        max_info_len: 256,
        ack_timeout: Duration::from_millis(3000),
        resp_delay: Duration::from_millis(500),
        idle_timeout: Some(Duration::from_secs(180)),
        max_retries: 10,
        retries_restart: RetriesRestart::WhenRecovered,
        xid_max_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
        reject_mode: RejectMode::Rej,
        compression: Compression::Off,
    }
}

fn v22_params() -> XidParams {
    XidParams::from_params(&v22_negotiated())
}

#[test]
fn roundtrip() {
    let original = v22_params();
    let encoded = original.encode();
    let parsed = XidParams::parse(&encoded).unwrap();
    assert_eq!(parsed, original);
}

#[test]
fn parse_header_validation() {
    assert_eq!(XidParams::parse(&[]), Err(Error::TooShort));
    assert_eq!(XidParams::parse(&[0x00, 0x80, 0x00, 0x00]), Err(Error::BadFormatIdentifier(0x00)));
    assert_eq!(XidParams::parse(&[0x82, 0x00, 0x00, 0x00]), Err(Error::BadGroupIdentifier(0x00)));
}

#[test]
fn parse_truncated() {
    // GL says 10 bytes but only 2 follow.
    assert_eq!(XidParams::parse(&[0x82, 0x80, 0x00, 0x0A, 0x00, 0x00]), Err(Error::Truncated));
}

#[test]
fn parse_unknown_parameters_skipped() {
    let mut data = vec![0x82, 0x80, 0x00, 0x00];
    // Unknown PI 0xFF with 2 bytes of value.
    data.extend_from_slice(&[0xFF, 0x02, 0xAA, 0xBB]);
    // Known PI 0x08 (window size).
    data.extend_from_slice(&[PI_WINDOW_SIZE_RX, 0x01, 0x05]);
    // Fix group length.
    let gl = (data.len() - 4) as u16;
    data[2..4].copy_from_slice(&gl.to_be_bytes());

    let parsed = XidParams::parse(&data).unwrap();
    assert_eq!(parsed.window_size_rx, 5);
}

#[test]
fn an_item_that_runs_past_the_group_ends_the_reading_and_what_came_before_counts() {
    let mut data = vec![0x82, 0x80, 0x00, 0x00];
    data.extend_from_slice(&[PI_WINDOW_SIZE_RX, 0x01, 0x05]);
    // Retries claims five bytes; one follows.
    data.extend_from_slice(&[PI_RETRIES, 0x05, 0x09]);
    let gl = (data.len() - 4) as u16;
    data[2..4].copy_from_slice(&gl.to_be_bytes());
    let parsed = XidParams::parse(&data).unwrap();
    assert_eq!((parsed.window_size_rx, parsed.retries), (5, 10));
}

#[test]
fn from_params_mod128() {
    let xid = v22_params();
    assert!(xid.supports_mod128());
    assert_eq!(xid.reject_mode(), RejectMode::Rej);
    assert_eq!(xid.i_field_length_rx, 256);
    assert_eq!(xid.window_size_rx, 7);
    assert_eq!(xid.ack_timer_ms, 3000);
    assert_eq!(xid.retries, 10);
}

#[test]
fn negotiate_uses_min_window() {
    let ours = XidParams { window_size_rx: 7, ..v22_params() };
    let theirs = XidParams { window_size_rx: 2, ..v22_params() };
    let result = ours.negotiate(&theirs);
    assert_eq!(result.window_size.get(), 2);
}

#[test]
fn negotiate_uses_min_i_field() {
    let ours = XidParams { i_field_length_rx: 1024, ..v22_params() };
    let theirs = XidParams { i_field_length_rx: 512, ..v22_params() };
    let result = ours.negotiate(&theirs);
    assert_eq!(result.max_info_len, 512);
}

#[test]
fn negotiate_mod128_requires_both() {
    let mod128 = v22_params();
    let mut mod8_only = v22_params();
    mod8_only.hdlc_options.remove(HdlcOptions::MOD128);
    mod8_only.hdlc_options.insert(HdlcOptions::MOD8);

    let result = mod128.negotiate(&mod8_only);
    assert_eq!(result.modulus(), Modulus::Mod8);
}

#[test]
fn the_option_bits_are_the_figures_and_unknown_ones_are_kept_as_they_came() {
    assert_eq!(HdlcOptions::ALWAYS.bits(), 0x0002_A080);
    assert_eq!(Classes::all().bits(), 0x0021);
    let odd =
        XidParams::parse(&[0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3, 0x86, 0xA8, 0x42]).unwrap();
    assert_eq!(odd.hdlc_options.bits(), 0x0042_A886);
    assert!(odd.hdlc_options.contains(HdlcOptions::ALWAYS | HdlcOptions::MOD128));
    assert_eq!(odd.encode()[10..13], [0x86, 0xA8, 0x42]);
}

/// Every bit of the two fields figure 4.5 pins down, checked
/// against the figure rather than against ourselves.  Getting these
/// wrong is invisible between two packetd, which read the same table,
/// and is what LinBPQ rejected with FRMR (ukza-7fy.22).
#[test]
fn the_negotiable_fields_are_the_bits_figure_4_5_names() {
    let mod128 = XidParams::from_params(&NegotiatedParams {
        reject_mode: RejectMode::Rej,
        ..v22_negotiated()
    });
    // Classes: bit 0 balanced ABM and bit 5 half duplex, nothing else.
    assert_eq!(mod128.classes.bits(), 0b0010_0001);
    // HDLC: bits 7, 13, 15, 17 always one, bit 1 implicit reject,
    // bit 11 modulo 128, and bit 10 modulo 8 reset.
    assert_eq!(mod128.hdlc_options.bits(), 0x02_A882);
    assert!(mod128.supports_mod128());
    assert_eq!(mod128.reject_mode(), RejectMode::Rej);

    let mod8 = XidParams::from_params(&NegotiatedParams {
        reject_mode: RejectMode::Rej,
        ..v22_negotiated().at(Modulus::Mod8)
    });
    assert_eq!(mod8.hdlc_options.bits(), 0x02_A482, "modulo 8 is bit 10");
    assert!(!mod8.supports_mod128());

    let srej = XidParams::from_params(&NegotiatedParams {
        reject_mode: RejectMode::Srej,
        ..v22_negotiated()
    });
    assert_eq!(srej.hdlc_options.bits(), 0x02_A884, "selective reject is bit 2");
    assert_eq!(srej.reject_mode(), RejectMode::Srej);

    // Nothing figure 4.5 marks as always zero is ever set.
    let always_zero: u32 = !(0x02_A880 | (1 << 1) | (1 << 2) | (1 << 10)) & 0x00FF_FFFF;
    for params in [&mod128, &mod8, &srej] {
        assert_eq!(
            params.hdlc_options.bits() & always_zero,
            0,
            "a bit the figure has at zero: {:#08x}",
            params.hdlc_options.bits()
        );
    }
}

/// Figure 4.6's worked example, read as the figure reads it: the
/// lowest-numbered bits are in the first octet.  Getting this
/// backwards is a separate mistake from getting the bit numbers
/// wrong, and this is the assertion that catches it (ukza-7fy.22).
#[test]
fn the_octets_go_out_lowest_bits_first() {
    let ours = XidParams::from_params(&NegotiatedParams {
        reject_mode: RejectMode::Rej,
        ..v22_negotiated()
    });
    let encoded = ours.encode();
    let at = encoded
        .windows(2)
        .position(|w| w == [PI_HDLC_OPTIONS, 3])
        .expect("the HDLC optional functions are in there");
    assert_eq!(
        &encoded[at + 2..at + 5],
        &[0x82, 0xA8, 0x02],
        "extended address and reject first, then FCS, TEST and modulo 128, then sync"
    );
    let classes_at =
        encoded.windows(2).position(|w| w == [PI_CLASSES, 2]).expect("the classes are in there");
    assert_eq!(&encoded[classes_at + 2..classes_at + 4], &[0x21, 0x00]);

    // The figure's own example: SREJ/REJ and modulo 128.
    let figure = XidParams::parse(&[0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3, 0x86, 0xA8, 0x02])
        .expect("figure 4.6's field");
    assert!(figure.supports_mod128());
    assert_eq!(figure.reject_mode(), RejectMode::Srej);

    // LinBPQ reverses the octets.  Read either way, since it sends
    // an XID before its SABM and nothing else makes sense of it.
    let linbpq = XidParams::parse(&[0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3, 0x22, 0xA4, 0x80])
        .expect("what LinBPQ sends");
    assert!(!linbpq.supports_mod128(), "it offers modulo 8");
    assert_eq!(
        linbpq.hdlc_options & HdlcOptions::ALWAYS,
        HdlcOptions::ALWAYS,
        "and read the other way round it is well formed"
    );
}

#[test]
fn negotiate_srej_requires_both() {
    let mut with_srej = v22_params();
    with_srej.hdlc_options.insert(HdlcOptions::SREJ);

    let without_srej = v22_params();
    assert_eq!(with_srej.negotiate(&without_srej).reject_mode, RejectMode::Rej);

    let mut both_srej = v22_params();
    both_srej.hdlc_options.insert(HdlcOptions::SREJ);
    assert_eq!(with_srej.negotiate(&both_srej).reject_mode, RejectMode::Srej);
}

#[test]
fn negotiate_uses_max_timer() {
    let ours = XidParams { ack_timer_ms: 3000, ..v22_params() };
    let theirs = XidParams { ack_timer_ms: 5000, ..v22_params() };
    let result = ours.negotiate(&theirs);
    assert_eq!(result.ack_timeout, Duration::from_millis(5000));
}

#[test]
fn roundtrip_with_compression() {
    let original = XidParams { can_compress: true, ..v22_params() };
    let encoded = original.encode();
    let parsed = XidParams::parse(&encoded).unwrap();
    assert!(parsed.can_compress);
    assert_eq!(parsed, original);
}

#[test]
fn negotiate_compression_requires_both() {
    let with = XidParams { can_compress: true, ..v22_params() };
    let without = v22_params();
    assert!(!without.can_compress);

    // One side only — no compression.
    assert_eq!(with.negotiate(&without).compression, Compression::Off);
    assert_eq!(without.negotiate(&with).compression, Compression::Off);

    // Both sides — compression enabled.
    let both = XidParams { can_compress: true, ..v22_params() };
    assert_eq!(with.negotiate(&both).compression, Compression::Agreed);
}

#[test]
fn parse_linbpq_compression_pi() {
    // Hand-craft XID with PI 0x10 (can_compress), length 0.
    let mut data = vec![0x82, 0x80, 0x00, 0x00];
    data.extend_from_slice(&[PI_CAN_COMPRESS, 0x00]);
    // Fix group length.
    let gl = (data.len() - 4) as u16;
    data[2..4].copy_from_slice(&gl.to_be_bytes());

    let parsed = XidParams::parse(&data).unwrap();
    assert!(parsed.can_compress);
}

/// An XID that names no parameter leaves 6.3.2's v2.2 default set
/// standing: its answer says the station is v2.2, so selective reject,
/// modulo 128 and its window of 32 (ukza-831.96.42).
#[test]
fn an_empty_group_leaves_the_v2_2_default_set() {
    assert_eq!(
        XidParams::parse(&[0x82, 0x80, 0x00, 0x00]),
        Ok(XidParams {
            classes: Classes::ABM | Classes::HALF_DUPLEX,
            hdlc_options: HdlcOptions::ALWAYS | HdlcOptions::SREJ | HdlcOptions::MOD128,
            i_field_length_rx: 256,
            window_size_rx: 32,
            ack_timer_ms: 3000,
            retries: 10,
            can_compress: false,
        })
    );
}

/// With no window named, the window is the default at the modulus the
/// XID does name: 4 at modulo 8.
#[test]
fn a_modulo_8_xid_that_names_no_window_has_the_window_of_4() {
    let mod8 = [0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3, 0x82, 0xA4, 0x02];
    assert_eq!(XidParams::parse(&mod8).unwrap().window_size_rx, 4);
}

/// What JNOS2's `sendxid` (lapb.c) puts in an XID at its defaults:
/// classes and HDLC functions in the figure's order, then PI 5, 6 and 9
/// as two-octet numbers, most significant first.  Its PI 6 is its
/// receive buffer in bits (`Axwindow`, 2048 octets), PI 7 and 8 are
/// `Maxframe` (1), PI 9 is its T1 (4000 here) and PI 10 is N2 (10).
const JNOS2_XID: [u8; 34] = [
    0x82, 0x80, 0x00, 0x1E, //
    0x02, 0x02, 0x21, 0x00, //
    0x03, 0x03, 0x82, 0xA8, 0x02, //
    0x05, 0x02, 0x08, 0x00, //
    0x06, 0x02, 0x40, 0x00, //
    0x07, 0x01, 0x01, //
    0x08, 0x01, 0x01, //
    0x09, 0x02, 0x0F, 0xA0, //
    0x0A, 0x01, 0x0A,
];

/// A numeric field is as many octets as its length says, not four
/// (figure 4.5's N): JNOS2 sends two, and LinBPQ sends its PI 6 in two
/// (ukza-831.96.43).
#[test]
fn a_jnos2_xid_reads_as_it_was_written() {
    assert_eq!(
        XidParams::parse(&JNOS2_XID),
        Ok(XidParams {
            classes: Classes::ABM | Classes::HALF_DUPLEX,
            hdlc_options: HdlcOptions::ALWAYS | HdlcOptions::REJ | HdlcOptions::MOD128,
            i_field_length_rx: 2048,
            window_size_rx: 1,
            ack_timer_ms: 4000,
            retries: 10,
            can_compress: false,
        })
    );
}

/// Against JNOS2 the I field is ours, the smaller, and the window its.
#[test]
fn negotiating_with_jnos2_keeps_our_i_field() {
    let ours = XidParams::from_params(&NegotiatedParams::defaults_at(Modulus::Mod128));
    let theirs = XidParams::parse(&JNOS2_XID).unwrap();
    assert_eq!(
        ours.negotiate(&theirs),
        NegotiatedParams {
            window_size: WindowSize::new(1, Modulus::Mod128).unwrap(),
            max_info_len: 256,
            ack_timeout: Duration::from_millis(4000),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Some(Duration::from_secs(180)),
            max_retries: 10,
            retries_restart: RetriesRestart::WhenRecovered,
            xid_max_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            reject_mode: RejectMode::Rej,
            compression: Compression::Off,
        }
    );
}

/// An XID whose PI 6 is `octets`, in a four-octet field.
fn receive_limit_of(octets: u32) -> Vec<u8> {
    let mut data = vec![0x82, 0x80, 0x00, 0x06, PI_I_FIELD_LENGTH_RX, 4];
    data.extend_from_slice(&(octets * 8).to_be_bytes());
    data
}

/// A receive limit below AX.25 v2.0's 256 octets is not believed: the
/// link keeps 256.  One of 256 is taken as it is.
#[test]
fn a_receive_limit_below_256_octets_is_taken_as_256() {
    let ours = XidParams::from_params(&NegotiatedParams::v2_0_defaults());
    let small = XidParams::parse(&receive_limit_of(128)).unwrap();
    let default = XidParams::parse(&receive_limit_of(256)).unwrap();
    assert_eq!((small.i_field_length_rx, default.i_field_length_rx), (128, 256));
    assert_eq!(
        (ours.negotiate(&small).max_info_len, ours.negotiate(&default).max_info_len),
        (256, 256)
    );
}

/// LinBPQ writes its classes most significant octet first, 0x00 0x21;
/// balanced ABM, at one always, says which way round a field is.
#[test]
fn classes_read_either_way_round() {
    let linbpq = [0x82, 0x80, 0x00, 0x04, PI_CLASSES, 2, 0x00, 0x21];
    assert_eq!(XidParams::parse(&linbpq).unwrap().classes, Classes::ABM | Classes::HALF_DUPLEX);
}

mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::tests::strategy;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

        #[test]
        fn xid_parameters_parse_back(params in strategy::xid_params()) {
            prop_assert_eq!(XidParams::parse(&params.encode()), Ok(params));
        }

        #[test]
        fn any_info_parses_or_is_refused(
            bytes in prop::collection::vec(any::<u8>(), 0..96),
        ) {
            let _ = XidParams::parse(&bytes);
        }
    }
}

#[test]
fn an_hdlc_field_with_no_extended_address_either_way_is_read_forward() {
    let xid = [0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3, 0x00, 0x00, 0x00];
    assert_eq!(XidParams::parse(&xid).unwrap().hdlc_options, HdlcOptions::empty());
}

#[test]
fn a_number_of_no_octets_or_more_than_four_says_nothing() {
    let none = [0x82, 0x80, 0x00, 0x02, PI_ACK_TIMER, 0];
    assert_eq!(XidParams::parse(&none).unwrap().ack_timer_ms, 3000);
    let five = [0x82, 0x80, 0x00, 0x07, PI_ACK_TIMER, 5, 0, 0, 0, 0x27, 0x10];
    assert_eq!(XidParams::parse(&five).unwrap().ack_timer_ms, 3000);
}

#[test]
fn a_parse_error_is_its_own_inner_error() {
    assert_eq!(<Error as ParserError<Input<'_>>>::into_inner(Error::TooShort), Ok(Error::TooShort));
}

fn offer_at(modulus: Modulus) -> XidParams {
    XidParams::capabilities(&NegotiatedParams::defaults_at(modulus), modulus == Modulus::Mod128)
}

fn naming(hdlc: [u8; 3]) -> Vec<u8> {
    let mut xid = vec![0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3];
    xid.extend_from_slice(&hdlc);
    xid
}

fn saying(hdlc: [u8; 3], window: u8) -> [u8; 31] {
    let [a, b, c] = hdlc;
    [
        0x82, 0x80, 0x00, 0x1B, //
        0x02, 0x02, 0x21, 0x00, //
        0x03, 0x03, a, b, c, //
        0x06, 0x04, 0x00, 0x00, 0x08, 0x00, //
        0x08, 0x01, window, //
        0x09, 0x04, 0x00, 0x00, 0x0B, 0xB8, //
        0x0A, 0x01, 0x0A,
    ]
}

#[test]
fn an_xid_command_offers_every_reject_mode_at_either_modulus_and_in_either_order() {
    let params = NegotiatedParams::defaults_at(Modulus::Mod128);
    let v22 = XidParams::command(&params, true, Order::Figure);
    assert_eq!(v22, saying([0x86, 0xA8, 0x22], 32));
    let v20 = XidParams::command(&NegotiatedParams::v2_0_defaults(), false, Order::Figure);
    assert_eq!(v20, saying([0x86, 0xA4, 0x22], 4));
    let linbpqs = XidParams::command(&params, true, Order::Reversed);
    assert_eq!(linbpqs, saying([0x22, 0xAC, 0x86], 32));
}

#[test]
fn the_answer_to_a_peers_offer_names_one_reject_mode_and_both_ends_settle_it() {
    let mod128 = [
        ([0x84, 0xA8, 0x22], [0x84, 0xA8, 0x22]),
        ([0x86, 0xA8, 0x22], [0x84, 0xA8, 0x22]),
        ([0x86, 0xA8, 0x02], [0x84, 0xA8, 0x02]),
        ([0x84, 0xA8, 0x02], [0x84, 0xA8, 0x02]),
        ([0x80, 0xA8, 0x22], [0x84, 0xA8, 0x22]),
        ([0x82, 0xA8, 0x22], [0x84, 0xA8, 0x22]),
        ([0x82, 0xA8, 0x02], [0x82, 0xA8, 0x02]),
    ];
    let mod8 = [
        ([0x84, 0xA4, 0x22], [0x84, 0xA4, 0x22]),
        ([0x86, 0xA4, 0x22], [0x84, 0xA4, 0x22]),
        ([0x86, 0xA4, 0x02], [0x84, 0xA4, 0x02]),
        ([0x84, 0xA4, 0x02], [0x84, 0xA4, 0x02]),
        ([0x82, 0xA4, 0x02], [0x82, 0xA4, 0x02]),
        ([0x22, 0xA4, 0x86], [0x84, 0xA4, 0x22]),
        ([0x22, 0xA4, 0x80], [0x84, 0xA4, 0x22]),
    ];
    let of_window = |cases: &[([u8; 3], [u8; 3])], window| {
        cases.iter().map(move |&(offer, answer)| (offer, answer, window)).collect::<Vec<_>>()
    };
    for (offer, answer, window) in [of_window(&mod128, 32), of_window(&mod8, 4)].concat() {
        let agreed =
            offer_at(Modulus::Mod128).negotiate(&XidParams::parse(&naming(offer)).unwrap());
        let answered = XidParams::from_params(&agreed).encode_answer();
        assert_eq!(answered, saying(answer, window), "{offer:02X?}");
        let settled = offer_at(Modulus::Mod128).negotiate(&XidParams::parse(&answered).unwrap());
        assert_eq!(settled.reject_mode, agreed.reject_mode, "{offer:02X?}");
        assert_eq!(settled.modulus(), agreed.modulus(), "{offer:02X?}");
    }
}

#[test]
fn an_xid_that_names_no_reject_mode_is_answered_with_selective_reject_alone() {
    let agreed =
        offer_at(Modulus::Mod128).negotiate(&XidParams::parse(&[0x82, 0x80, 0x00, 0x00]).unwrap());
    let answer = XidParams::from_params(&agreed).encode_answer();
    assert_eq!(answer, saying([0x84, 0xA8, 0x02], 32));
}
