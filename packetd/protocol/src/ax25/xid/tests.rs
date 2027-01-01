// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;
use crate::tests::strategy;

fn v22_negotiated() -> NegotiatedParams {
    NegotiatedParams {
        recovery: Recovery::new(RejectMode::Rej, WindowSize::new(7, Modulus::Mod128).unwrap()),
        max_info_len: NonZeroU16::new(256).unwrap(),
        ack_timeout: Duration::from_millis(3000),
        resp_delay: Duration::from_millis(500),
        idle_timeout: Some(Duration::from_secs(180)),
        max_retries: 10,
        retries_restart: RetriesRestart::WhenRecovered,
        missing_frame_limit: None,
        xid_max_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
        compression: Compression::Off,
    }
}

fn v22_params() -> XidParams {
    XidParams::from_params(&v22_negotiated())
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
    assert_eq!(result.recovery.window_size().get(), 2);
}

#[test]
fn negotiate_uses_min_i_field() {
    let ours = XidParams { i_field_length_rx: 1024, ..v22_params() };
    let theirs = XidParams { i_field_length_rx: 512, ..v22_params() };
    let result = ours.negotiate(&theirs);
    assert_eq!(result.max_info_len.get(), 512);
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

/// Every bit of the two fields figure 4.5 pins down, checked
/// against the figure rather than against ourselves.  Getting these
/// wrong is invisible between two packetd, which read the same table,
/// and is what LinBPQ rejected with FRMR.
#[test]
fn the_negotiable_fields_are_the_bits_figure_4_5_names() {
    let mod128 = XidParams::from_params(&v22_negotiated());
    // Classes: bit 0 balanced ABM and bit 5 half duplex, nothing else.
    assert_eq!(mod128.classes.bits(), 0b0010_0001);
    // HDLC: bits 7, 13, 15, 17 always one, bit 1 implicit reject,
    // bit 11 modulo 128, and bit 10 modulo 8 reset.
    assert_eq!(mod128.hdlc_options.bits(), 0x02_A882);
    assert!(mod128.supports_mod128());
    assert_eq!(mod128.reject_mode(), RejectMode::Rej);

    let mod8 = XidParams::from_params(&v22_negotiated().at(Modulus::Mod8));
    assert_eq!(mod8.hdlc_options.bits(), 0x02_A482, "modulo 8 is bit 10");
    assert!(!mod8.supports_mod128());

    let srej = XidParams::from_params(&NegotiatedParams {
        recovery: Recovery::new(RejectMode::Srej, v22_negotiated().recovery.window_size()),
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
/// wrong, and this is the assertion that catches it.
#[test]
fn the_octets_go_out_lowest_bits_first() {
    let ours = XidParams::from_params(&v22_negotiated());
    let encoded = ours.encode();
    let at = encoded
        .windows(2)
        .position(|w| w == [0x03, 3])
        .expect("the HDLC optional functions are in there");
    assert_eq!(
        &encoded[at + 2..at + 5],
        &[0x82, 0xA8, 0x02],
        "extended address and reject first, then FCS, TEST and modulo 128, then sync"
    );
    let classes_at =
        encoded.windows(2).position(|w| w == [0x02, 2]).expect("the classes are in there");
    assert_eq!(&encoded[classes_at + 2..classes_at + 4], &[0x21, 0x00]);

    // The figure's own example: SREJ/REJ and modulo 128.
    let figure = XidParams::parse(&[0x82, 0x80, 0x00, 0x05, 0x03, 3, 0x86, 0xA8, 0x02])
        .expect("figure 4.6's field");
    assert!(figure.supports_mod128());
    assert_eq!(figure.reject_mode(), RejectMode::Srej);

    // LinBPQ reverses the octets.  Read either way, since it sends
    // an XID before its SABM and nothing else makes sense of it.
    let linbpq = XidParams::parse(&[0x82, 0x80, 0x00, 0x05, 0x03, 3, 0x22, 0xA4, 0x80])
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
    assert_eq!(with_srej.negotiate(&without_srej).recovery.reject_mode(), RejectMode::Rej);

    let mut both_srej = v22_params();
    both_srej.hdlc_options.insert(HdlcOptions::SREJ);
    assert_eq!(with_srej.negotiate(&both_srej).recovery.reject_mode(), RejectMode::Srej);
}

#[test]
fn negotiate_uses_max_timer() {
    let ours = XidParams { ack_timer_ms: 3000, ..v22_params() };
    let theirs = XidParams { ack_timer_ms: 5000, ..v22_params() };
    let result = ours.negotiate(&theirs);
    assert_eq!(result.ack_timeout, Duration::from_millis(5000));
}

fn t1_and_n2(ours: (u32, u8), theirs: (u32, u8)) -> (Duration, u8) {
    let [ours, theirs] = [ours, theirs].map(|(ack_timer_ms, retries)| XidParams {
        ack_timer_ms,
        retries,
        ..v22_params()
    });
    let agreed = ours.negotiate(&theirs);
    (agreed.ack_timeout, agreed.max_retries)
}

#[test]
fn a_peer_raises_t1_to_300_seconds_and_n2_to_31_at_most() {
    assert_eq!(t1_and_n2((3_000, 10), (300_000, 31)), (Duration::from_secs(300), 31));
    assert_eq!(t1_and_n2((3_000, 10), (300_001, 32)), (Duration::from_secs(300), 31));
    assert_eq!(t1_and_n2((3_000, 10), (u32::MAX, 255)), (Duration::from_secs(300), 31));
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

/// Against JNOS2 the I field is ours, the smaller, and the window its.
#[test]
fn negotiating_with_jnos2_keeps_our_i_field() {
    let ours = XidParams::from_params(&NegotiatedParams::defaults_at(Modulus::Mod128));
    let theirs = XidParams {
        i_field_length_rx: 2048,
        window_size_rx: 1,
        ack_timer_ms: 4000,
        ..v22_params()
    };
    assert_eq!(
        ours.negotiate(&theirs),
        NegotiatedParams {
            recovery: Recovery::new(RejectMode::Rej, WindowSize::new(1, Modulus::Mod128).unwrap()),
            max_info_len: NonZeroU16::new(256).unwrap(),
            ack_timeout: Duration::from_millis(4000),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Some(Duration::from_secs(180)),
            max_retries: 10,
            retries_restart: RetriesRestart::WhenRecovered,
            missing_frame_limit: None,
            xid_max_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            compression: Compression::Off,
        }
    );
}

/// An XID whose PI 6 is `octets`, in a four-octet field.
fn receive_limit_of(octets: u32) -> Vec<u8> {
    let mut data = vec![0x82, 0x80, 0x00, 0x06, 0x06, 4];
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
        (ours.negotiate(&small).max_info_len.get(), ours.negotiate(&default).max_info_len.get()),
        (256, 256)
    );
}

#[test]
fn a_receive_limit_of_no_octets_is_taken_as_256_and_is_not_believed() {
    let ours = XidParams::from_params(&NegotiatedParams::v2_0_defaults());
    let none = XidParams::parse(&receive_limit_of(0)).unwrap();
    assert_eq!(ours.negotiate(&none).max_info_len(), NonZeroU16::new(256).unwrap());
    assert_eq!(none.ignored_receive_limit(), Some(0));
}

fn offer_at(modulus: Modulus) -> XidParams {
    XidParams::capabilities(&NegotiatedParams::defaults_at(modulus), modulus == Modulus::Mod128)
}

fn naming(hdlc: [u8; 3]) -> Vec<u8> {
    let mut xid = vec![0x82, 0x80, 0x00, 0x05, 0x03, 3];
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
    assert_eq!(linbpqs, saying([0x22, 0xAC, 0x86], 4));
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
        assert_eq!(settled.recovery.reject_mode(), agreed.recovery.reject_mode(), "{offer:02X?}");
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

fn both_offering(hdlc: [u8; 3], window: u8) -> (Modulus, RejectMode, u8) {
    let xid = XidParams::parse(&saying(hdlc, window)).unwrap();
    let settled = xid.negotiate(&xid);
    (settled.modulus(), settled.recovery.reject_mode(), settled.recovery.window_size().get())
}

#[test]
fn selective_reject_settles_no_window_past_half_the_modulus_and_implicit_reject_any() {
    use Modulus::{Mod8, Mod128};
    use RejectMode::{Rej, Srej, SrejMultiframe};
    assert_eq!(both_offering([0x84, 0xA4, 0x22], 7), (Mod8, SrejMultiframe, 4));
    assert_eq!(both_offering([0x84, 0xA4, 0x02], 7), (Mod8, Srej, 4));
    assert_eq!(both_offering([0x82, 0xA4, 0x02], 7), (Mod8, Rej, 7));
    assert_eq!(both_offering([0x84, 0xA8, 0x22], 127), (Mod128, SrejMultiframe, 64));
    assert_eq!(both_offering([0x84, 0xA8, 0x02], 127), (Mod128, Srej, 64));
    assert_eq!(both_offering([0x82, 0xA8, 0x02], 127), (Mod128, Rej, 127));
    assert_eq!(both_offering([0x84, 0xA4, 0x22], 3), (Mod8, SrejMultiframe, 3));
    assert_eq!(both_offering([0x84, 0xA8, 0x22], 7), (Mod128, SrejMultiframe, 7));
}

#[test]
fn an_xid_command_names_no_window_past_half_the_least_modulus_it_offers() {
    let of_window = |k| {
        let window = crate::seq::Window::new(k).unwrap();
        NegotiatedParams::defaults_at(Modulus::Mod128).with_window(window)
    };
    let command = |k, v22, order| XidParams::command(&of_window(k), v22, order);
    assert_eq!(command(7, false, Order::Figure), saying([0x86, 0xA4, 0x22], 4));
    assert_eq!(command(3, false, Order::Figure), saying([0x86, 0xA4, 0x22], 3));
    assert_eq!(command(7, true, Order::Figure), saying([0x86, 0xA8, 0x22], 7));
    assert_eq!(command(127, true, Order::Figure), saying([0x86, 0xA8, 0x22], 64));
    assert_eq!(command(7, true, Order::Reversed), saying([0x22, 0xAC, 0x86], 4));
    assert_eq!(command(127, true, Order::Reversed), saying([0x22, 0xAC, 0x86], 4));
    assert_eq!(command(7, false, Order::Reversed), saying([0x22, 0xA4, 0x86], 4));
}

fn any_offer() -> impl Strategy<Value = XidParams> {
    let rejects = prop_oneof![Just([0x82, 0x02]), Just([0x84, 0x02]), Just([0x84, 0x22])];
    let modulus = prop_oneof![Just(0xA4), Just(0xA8)];
    (rejects, modulus, any::<u8>())
        .prop_map(|([a, c], b, window)| XidParams::parse(&saying([a, b, c], window)).unwrap())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn whatever_two_stations_offer_selective_reject_leaves_the_window_within_half_the_modulus(
        ours in any_offer(),
        theirs in any_offer(),
    ) {
        let settled = ours.negotiate(&theirs);
        let k = settled.recovery.window_size().get();
        let modulus = settled.modulus().value();
        prop_assert!((1..modulus).contains(&k));
        prop_assert!(settled.recovery.reject_mode() == RejectMode::Rej || 2 * u16::from(k) <= u16::from(modulus));
        prop_assert_eq!(ours.negotiate(&theirs), theirs.negotiate(&ours));
    }
}
