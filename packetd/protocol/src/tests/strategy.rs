//! Arbitrary valid values of the wire types, for the property tests.
//!
//! Every codec's round trip draws from here, so a type has one
//! definition of what a valid instance is.  Each strategy builds the
//! value from its parts rather than through the parser under test.

use std::num::NonZeroU32;
use std::time::Duration;

use ipnet::Ipv4Net;
use proptest::prelude::*;

use crate::arngll::beacon::{
    Beacon, Caps, MAX_PROTOCOL, MacCommand, Nonce, Param, PhyMtu, SignalReport,
};
use crate::arngll::hello::{self, HelloTime};
use crate::flexnet::wire::{
    Announcement, Ceiling, Entry, Flags as HelloFlags, Hello, Message, Routes, Suffix, Ticks,
};
use crate::netrom::inp3::{Flags, Metric, Rif, Rip, RipOption, RttMessage};
use urf::arngll::Address;
use urf::netrom::Alias;
use urf::station::{self, SsidRange};
use urf_protocol::ax25::Modulus;

/// Proptest's case count for every codec property.
pub(crate) const CASES: u32 = 1024;

/// Either modulus.
pub(crate) fn modulus() -> impl Strategy<Value = Modulus> {
    prop_oneof![Just(Modulus::Mod8), Just(Modulus::Mod128)]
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
        (any::<[u8; 4]>(), 0u8..=32).prop_map(|(address, prefix_len)| {
            RipOption::Ip(Ipv4Net::new(address.into(), prefix_len).expect("a prefix length"))
        }),
        (any::<u8>(), prop::collection::vec(any::<u8>(), 0..32))
            .prop_filter("an alias or an address reads as itself", |(kind, data)| {
                !matches!((kind, data.len()), (0, 1..=6) | (1, 5))
            })
            .prop_map(|(kind, data)| RipOption::Other(kind, data)),
    ]
}

/// A routing information packet.
pub(crate) fn rip() -> impl Strategy<Value = Rip> {
    (any::<station::Id>(), 0u8..=31, 0u64..=60_000, prop::collection::vec(rip_option(), 0..4))
        .prop_map(|(node, hops, ticks, options)| Rip {
            node,
            metric: Metric::new(Duration::from_millis(10 * ticks), hops),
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
        prop::option::of(0u64..100_000),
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
                flags: Flags {
                    inp,
                    max_rtt: max_rtt.map(|ticks| Duration::from_millis(10 * ticks)),
                    max_hops,
                    ip: None,
                },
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
        (127u16..).prop_map(|octets| {
            Param::PhyMtu(PhyMtu::new(octets).expect("at least 127 octets"))
        }),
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
        hello().prop_map(MacCommand::Hello),
        (4u8.., prop::collection::vec(any::<u8>(), 0..40))
            .prop_filter("128 is a hello", |&(number, _)| number != 128)
            .prop_map(|(number, payload)| MacCommand::Other { number, payload }),
    ]
}

fn hello_identity() -> impl Strategy<Value = hello::Identity> {
    (any::<u8>(), "[A-Z0-9/-]{1,12}").prop_map(|(priority, address)| hello::Identity {
        priority,
        address: Address::parse(&address).expect("one to twelve characters of the alphabet"),
    })
}

fn hello() -> impl Strategy<Value = hello::Hello> {
    (hello_identity(), any::<(u8, u8, u16)>(), 1u64..=65_535).prop_map(
        |(root, (switches_to_root, priority, port), seconds)| hello::Hello {
            root,
            switches_to_root,
            priority,
            port,
            hello_time: HelloTime::of(Duration::from_secs(seconds)).expect("1 to 65535 seconds"),
        },
    )
}

fn ssid_range() -> impl Strategy<Value = SsidRange> {
    any::<(station::Ssid, station::Ssid)>()
        .prop_map(|(a, b)| SsidRange::new(a.min(b), a.max(b)).expect("in order"))
}

fn announcement() -> impl Strategy<Value = Announcement> {
    prop_oneof![
        Just(Announcement::Withdrawal),
        (1u32..=10_000)
            .prop_map(|cost| Announcement::Cost(NonZeroU32::new(cost).expect("at least 1"))),
        any::<NonZeroU32>().prop_map(Announcement::Cost),
    ]
}

pub(crate) fn route_entry() -> impl Strategy<Value = Entry> {
    (any::<station::Callsign>(), ssid_range(), announcement())
        .prop_map(|(callsign, ssids, announcement)| Entry { callsign, ssids, announcement })
}

pub(crate) fn suffix() -> impl Strategy<Value = Suffix> {
    prop_oneof![
        Just(Suffix::AskForTurn),
        Just(Suffix::GiveTurn),
        Just(Suffix::Resume),
        Just(Suffix::Pause),
    ]
}

fn routes() -> impl Strategy<Value = Routes> {
    (
        prop::collection::vec(route_entry(), 0..40),
        prop::option::of(suffix()),
        any::<prop::sample::Index>(),
    )
        .prop_filter_map("nothing to send is no message", |(entries, suffix, which)| {
            let messages = Routes::pack(entries, suffix);
            (!messages.is_empty()).then(|| which.get(&messages).clone())
        })
}

pub(crate) fn flexnet_message() -> impl Strategy<Value = Message> {
    prop_oneof![
        (any::<station::Ssid>(), any::<u8>()).prop_map(|(highest, flags)| {
            Message::Hello(Hello { highest, flags: HelloFlags::from_bits(flags) })
        }),
        any::<u32>().prop_map(|mean| Message::LinkTime(Ticks(mean))),
        Just(Message::Probe),
        routes().prop_map(Message::Routes),
        any::<(u32, bool)>().prop_map(|(highest_cost, resend)| {
            Message::Ceiling(Ceiling { highest_cost, resend })
        }),
    ]
}
