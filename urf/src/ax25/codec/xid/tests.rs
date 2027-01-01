// SPDX-License-Identifier: ISC

use super::*;

fn v22_params() -> XidParams {
    XidParams {
        classes: Classes::ABM | Classes::HALF_DUPLEX,
        hdlc_options: HdlcOptions::ALWAYS | HdlcOptions::REJ | HdlcOptions::MOD128,
        i_field_length_rx: 256,
        window_size_rx: 7,
        ack_timer_ms: 3000,
        retries: 10,
        can_compress: false,
    }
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
fn the_option_bits_are_the_figures_and_unknown_ones_are_kept_as_they_came() {
    assert_eq!(HdlcOptions::ALWAYS.bits(), 0x0002_A080);
    assert_eq!(Classes::all().bits(), 0x0021);
    let odd =
        XidParams::parse(&[0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3, 0x86, 0xA8, 0x42]).unwrap();
    assert_eq!(odd.hdlc_options.bits(), 0x0042_A886);
    assert!(odd.hdlc_options.contains(HdlcOptions::ALWAYS | HdlcOptions::MOD128));
    assert_eq!(odd.encode()[10..13], [0x86, 0xA8, 0x42]);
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

#[test]
fn what_an_xid_names_is_kept_apart_from_what_it_leaves_out() {
    let nothing = Named::parse(&[0x82, 0x80, 0x00, 0x00]);
    assert_eq!(nothing, Ok(Named::default()));
    let some = Named::parse(&[
        0x82,
        0x80,
        0x00,
        0x0B,
        PI_HDLC_OPTIONS,
        3,
        0x84,
        0xA8,
        0x62,
        PI_ACK_TIMER,
        2,
        0x10,
        0x00,
        PI_RETRIES,
        0,
    ]);
    let srej = HdlcOptions::SREJ | HdlcOptions::SREJ_MULTIFRAME;
    let functions = srej | HdlcOptions::MOD128 | HdlcOptions::SEGMENTER;
    assert_eq!(
        some,
        Ok(Named {
            hdlc_options: Some(HdlcOptions::ALWAYS | functions),
            ack_timer_ms: Some(4096),
            ..Named::default()
        })
    );
}

/// An XID that names no parameter leaves 6.3.2's v2.2 default set
/// standing: its answer says the station is v2.2, so selective reject,
/// modulo 128 and its window of 32.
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
/// (figure 4.5's N): JNOS2 sends two, and LinBPQ sends its PI 6 in two.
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
    use crate::ax25::codec::strategy;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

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
