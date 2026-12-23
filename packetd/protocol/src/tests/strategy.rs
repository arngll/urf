//! Arbitrary valid values of the wire types, for the property tests.
//!
//! Every codec's round trip draws from here, so a type has one
//! definition of what a valid instance is.  Each strategy builds the
//! value from its parts rather than through the parser under test.

use proptest::prelude::*;

use crate::arngll::beacon::{Beacon, Caps, MAX_PROTOCOL, MacCommand, Nonce, Param, SignalReport};
use crate::ax25::xid::{Classes, HdlcOptions, XidParams};
use crate::netrom::inp3::{Flags, Rif, Rip, RipOption, RttMessage, TargetTime};
use urf::types::netrom::Alias;
use urf::types::station::testing;
use urf_protocol::ax25::Modulus;

/// Proptest's case count for every codec property.
pub(crate) const CASES: u32 = 1024;

/// Either modulus.
pub(crate) fn modulus() -> impl Strategy<Value = Modulus> {
    prop_oneof![Just(Modulus::Mod8), Just(Modulus::Mod128)]
}

/// XID parameters as a station could send them.  The classes keep
/// balanced ABM and the HDLC options the extended-address bit, which
/// is how the parser tells the order of each field's octets.
pub(crate) fn xid_params() -> impl Strategy<Value = XidParams> {
    (
        any::<u16>(),
        0u32..(1 << 24),
        any::<u16>(),
        any::<u8>(),
        any::<u32>(),
        any::<u8>(),
        any::<bool>(),
    )
        .prop_map(|(classes, options, i_field, window, ack, retries, compress)| XidParams {
            classes: Classes::from_bits_retain(classes) | Classes::ABM,
            hdlc_options: HdlcOptions::from_bits_retain(options) | HdlcOptions::EXTENDED_ADDRESS,
            i_field_length_rx: i_field,
            window_size_rx: window,
            ack_timer_ms: ack,
            retries,
            can_compress: compress,
        })
}

/// One to six letters and digits, space-padded: an alias as INP3
/// trims and pads it.
pub(crate) fn trimmed_alias() -> impl Strategy<Value = Alias> {
    "[A-Z0-9]{1,6}".prop_map(|text| {
        let mut bytes = [b' '; 6];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Alias::try_from(bytes).expect("letters and digits are an alias")
    })
}

/// An INP3 option as the parser gives one back: an alias of one to
/// six characters, an address and mask, or anything else by another
/// type or length.
fn rip_option() -> impl Strategy<Value = RipOption> {
    prop_oneof![
        trimmed_alias().prop_map(RipOption::Alias),
        (any::<[u8; 4]>(), any::<u8>()).prop_map(|(address, mask)| RipOption::Ip { address, mask }),
        (any::<u8>(), prop::collection::vec(any::<u8>(), 0..32))
            .prop_filter("an alias or an address reads as itself", |(kind, data)| {
                !matches!((kind, data.len()), (0, 1..=6) | (1, 5))
            })
            .prop_map(|(kind, data)| RipOption::Other { kind, data }),
    ]
}

/// A routing information packet.
pub(crate) fn rip() -> impl Strategy<Value = Rip> {
    (testing::any_id(), any::<u8>(), 0u16..=60_000, prop::collection::vec(rip_option(), 0..4))
        .prop_map(|(node, hops, ticks, options)| Rip {
            node,
            hops,
            time: TargetTime::new(ticks),
            options,
        })
}

/// A routing information frame.
pub(crate) fn rif() -> impl Strategy<Value = Rif> {
    prop::collection::vec(rip(), 0..6).prop_map(|rips| Rif { rips })
}

/// An RTT probe whose flags fit the twenty columns they are written in.
pub(crate) fn rtt_message() -> impl Strategy<Value = RttMessage> {
    (
        any::<[u32; 4]>(),
        trimmed_alias(),
        any::<[u8; 9]>(),
        any::<bool>(),
        prop::option::of(0u32..100_000),
        prop::option::of(any::<u8>()),
    )
        .prop_map(|([sent, srtt, last, id], alias, software, inp, max_rtt, max_hops)| {
            RttMessage {
                sent,
                srtt,
                last,
                id,
                alias,
                software,
                flags: Flags { inp, max_rtt, max_hops, ip: None },
            }
        })
}

fn nonce() -> impl Strategy<Value = Nonce> {
    prop::collection::vec(any::<u8>(), 1..=8)
        .prop_map(|bytes| Nonce::new(&bytes).expect("one to eight bytes"))
}

/// A parameter numbered `number`, of the shape the tables give that
/// number, or any value under a number they do not define.
fn param() -> impl Strategy<Value = Param> {
    prop_oneof![
        any::<u8>().prop_map(|bits| Param::Caps(Caps::from_bits_retain(bits))),
        "[ -~]{0,16}".prop_map(Param::NetworkName),
        any::<u16>().prop_map(Param::Tsa),
        (127u16..).prop_map(Param::PhyMtu),
        (any::<u16>(), prop::collection::vec(any::<u8>(), 0..40))
            .prop_filter("a defined number reads as its parameter", |(number, _)| {
                ![2, 4, 6, 8].contains(number)
            })
            .prop_map(|(number, value)| Param::Other { number, value }),
    ]
}

/// A beacon as it could be sent.  A parameter that repeats the one
/// before it with no value would begin with a zero byte, which is where
/// the nonce starts, so none does.
pub(crate) fn beacon() -> impl Strategy<Value = Beacon> {
    (0..=MAX_PROTOCOL, prop::collection::vec(param(), 0..8), prop::option::of(nonce()))
        .prop_filter("no parameter begins with a zero byte", |(_, params, _)| {
            let mut last = 0u16;
            params.iter().all(|param| {
                let (number, empty) = match param {
                    Param::Caps(_) => (2, false),
                    Param::NetworkName(name) => (4, name.is_empty()),
                    Param::Tsa(tsa) => (6, *tsa == 0),
                    Param::PhyMtu(_) => (8, false),
                    Param::Other { number, value } => (*number, value.is_empty()),
                };
                let repeats = number == last;
                last = number;
                !(repeats && empty)
            })
        })
        .prop_map(|(protocol, params, nonce)| Beacon { protocol, params, nonce })
}

/// A MAC command frame's command.
pub(crate) fn mac_command() -> impl Strategy<Value = MacCommand> {
    prop_oneof![
        prop::option::of(nonce()).prop_map(|nonce| MacCommand::BeaconRequest { nonce }),
        Just(MacCommand::SignalReportRequest),
        any::<(i8, i8, u8, i8)>().prop_map(|(rssi, noise_floor, lqi, tx_power)| {
            MacCommand::SignalReportResponse(SignalReport { rssi, noise_floor, lqi, tx_power })
        }),
        (4u8.., prop::collection::vec(any::<u8>(), 0..40))
            .prop_map(|(number, payload)| MacCommand::Other { number, payload }),
    ]
}
