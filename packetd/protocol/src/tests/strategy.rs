//! Arbitrary valid values of the wire types, for the property tests.
//!
//! Every codec's round trip draws from here, so a type has one
//! definition of what a valid instance is.  Each strategy builds the
//! value from its parts rather than through the parser under test.

use bytes::Bytes;
use proptest::prelude::*;

use crate::arngll::beacon::{Beacon, Caps, MAX_PROTOCOL, MacCommand, Nonce, Param, SignalReport};
use crate::ax25::frame::{Body, CommandResponse, Frame, Path};
use crate::ax25::xid::{Classes, HdlcOptions, XidParams};
use crate::netrom::frame::Frame as NetRomFrame;
use crate::netrom::header::{
    CircuitT1, ConnectRequestInfo, NetworkHeader, NodeAddress, Opcode, TransportHeader,
};
use crate::netrom::inp3::{Flags, Rif, Rip, RipOption, RttMessage, TargetTime};
use crate::netrom::routing::{Nodes, NodesEntry};
use crate::rose::facility::{Facilities, Failed, MAX_DIGIS, Party};
use crate::rose::packet::{Cause, Lci, Packet, PacketBody};
use crate::seq::Mod8;
use crate::station::WireId;
use urf::types::netrom::Alias;
use urf::types::netrom::routing::Quality;
use urf::types::rose::Address;
use urf::types::rose::Digit;
use urf::types::station::Callsign;
use urf::types::station::{Id, Ssid};
use urf_protocol::ax25::{ControlField, Modulus, Pid, Poll, SupervisoryKind, UnnumberedKind};
use urf_protocol::seq::Seq;

/// Proptest's case count for every codec property.
pub(crate) const CASES: u32 = 1024;

/// One to six uppercase letters and digits.
pub(crate) fn callsign() -> impl Strategy<Value = Callsign> {
    "[A-Z0-9]{1,6}".prop_map(|text| Callsign::try_from(text.as_str()).unwrap())
}

/// Zero to fifteen.
pub(crate) fn ssid() -> impl Strategy<Value = Ssid> {
    (0u8..16).prop_map(|n| Ssid::from_repr(n).unwrap())
}

/// A callsign and an SSID.
pub(crate) fn id() -> impl Strategy<Value = Id> {
    (callsign(), ssid()).prop_map(|(call, ssid)| Id::new(call, ssid))
}

/// An address subfield with any C/H bit and any reserved bits.
pub(crate) fn wire_id() -> impl Strategy<Value = WireId> {
    (id(), any::<bool>(), 0u8..4).prop_map(|(id, c_or_h, reserved)| WireId {
        id,
        c_or_h,
        reserved,
    })
}

/// Either modulus.
pub(crate) fn modulus() -> impl Strategy<Value = Modulus> {
    prop_oneof![Just(Modulus::Mod8), Just(Modulus::Mod128)]
}

/// A destination, a source and up to eight digipeaters.
pub(crate) fn path() -> impl Strategy<Value = Path> {
    (
        wire_id(),
        wire_id(),
        prop::collection::vec(wire_id(), 0..=8),
    )
        .prop_map(|(dst, src, digipeaters)| Path {
            dst,
            src,
            digipeaters,
        })
}

fn seq(modulus: Modulus) -> impl Strategy<Value = Seq<Modulus>> {
    (0..modulus.value()).prop_map(move |value| Seq::wrapping(value, modulus))
}

fn supervisory_kind() -> impl Strategy<Value = SupervisoryKind> {
    prop::sample::select(vec![
        SupervisoryKind::Rr,
        SupervisoryKind::Rnr,
        SupervisoryKind::Rej,
        SupervisoryKind::Srej,
    ])
}

fn unnumbered_kind() -> impl Strategy<Value = UnnumberedKind> {
    prop::sample::select(vec![
        UnnumberedKind::Sabm,
        UnnumberedKind::Sabme,
        UnnumberedKind::Disc,
        UnnumberedKind::Dm,
        UnnumberedKind::Ua,
        UnnumberedKind::Frmr,
        UnnumberedKind::Ui,
        UnnumberedKind::Xid,
        UnnumberedKind::Test,
    ])
}

/// A control field at `modulus`, its P/F bit read as a frame with
/// `cr` reads it.
fn control(modulus: Modulus, cr: CommandResponse) -> impl Strategy<Value = ControlField> {
    prop_oneof![
        (seq(modulus), seq(modulus), any::<bool>()).prop_map(move |(ns, nr, poll)| {
            ControlField::I {
                ns,
                nr,
                poll: if poll { Poll::Poll } else { Poll::NoPoll },
            }
        }),
        (supervisory_kind(), seq(modulus), any::<bool>()).prop_map(move |(kind, nr, bit)| {
            ControlField::S {
                kind,
                nr,
                poll_final: crate::ax25::frame::poll_final(bit, cr),
            }
        }),
        (unnumbered_kind(), any::<bool>()).prop_map(move |(kind, bit)| ControlField::U {
            kind,
            poll_final: crate::ax25::frame::poll_final(bit, cr),
        }),
    ]
}

/// A frame at `modulus` as the parser gives one back: an I frame has
/// a PID, a UI frame has one exactly when anything follows its control
/// field, and no other frame has one.
pub(crate) fn frame(modulus: Modulus) -> impl Strategy<Value = Frame> {
    path().prop_flat_map(move |path| {
        let cr = path.command_response();
        (
            Just(path),
            control(modulus, cr),
            any::<u8>(),
            prop::collection::vec(any::<u8>(), 0..64),
            any::<bool>(),
        )
            .prop_map(|(path, control, pid, info, bare)| {
                let pid = Pid::from_byte(pid);
                let info = Bytes::from(info);
                let body = match control {
                    ControlField::I { ns, nr, poll } => Body::I {
                        ns,
                        nr,
                        poll,
                        pid,
                        info,
                    },
                    ControlField::S {
                        kind,
                        nr,
                        poll_final,
                    } => Body::S {
                        kind,
                        nr,
                        poll_final,
                        info,
                    },
                    ControlField::U {
                        kind: UnnumberedKind::Ui,
                        poll_final,
                    } => Body::U {
                        kind: UnnumberedKind::Ui,
                        poll_final,
                        pid: (!bare).then_some(pid),
                        info: if bare { Bytes::new() } else { info },
                    },
                    ControlField::U { kind, poll_final } => Body::U {
                        kind,
                        poll_final,
                        pid: None,
                        info,
                    },
                };
                Frame { path, body }
            })
    })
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
        .prop_map(
            |(classes, options, i_field, window, ack, retries, compress)| XidParams {
                classes: Classes::from_bits_retain(classes) | Classes::ABM,
                hdlc_options: HdlcOptions::from_bits_retain(options)
                    | HdlcOptions::EXTENDED_ADDRESS,
                i_field_length_rx: i_field,
                window_size_rx: window,
                ack_timer_ms: ack,
                retries,
                can_compress: compress,
            },
        )
}

/// A node's address in a NET/ROM header.
pub(crate) fn node_address() -> impl Strategy<Value = NodeAddress> {
    id().prop_map(NodeAddress::from)
}

/// Six characters as a NODES broadcast holds them, spaces and all.
pub(crate) fn alias() -> impl Strategy<Value = Alias> {
    prop::collection::vec(0x20u8..=0x7A, 6).prop_map(|bytes| {
        Alias::try_from(<[u8; 6]>::try_from(bytes).expect("six bytes")).expect("an alias's range")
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

/// An origin, a destination and a time to live.
pub(crate) fn network_header() -> impl Strategy<Value = NetworkHeader> {
    (node_address(), node_address(), any::<u8>())
        .prop_map(|(origin, destination, ttl)| NetworkHeader::new(origin, destination, ttl))
}

fn opcode() -> impl Strategy<Value = Opcode> {
    prop::sample::select(vec![
        Opcode::Datagram,
        Opcode::ConnectRequest,
        Opcode::ConnectAck,
        Opcode::DisconnectRequest,
        Opcode::DisconnectAck,
        Opcode::Information,
        Opcode::InformationAck,
    ])
}

/// Any circuit, sequence numbers, opcode and flags.
pub(crate) fn transport_header() -> impl Strategy<Value = TransportHeader> {
    (any::<[u8; 4]>(), opcode(), any::<[bool; 3]>()).prop_map(
        |([index, id, tx, rx], opcode, [more, nak, choke])| {
            TransportHeader::new(index, id, tx, rx, opcode).with_flags(more, nak, choke)
        },
    )
}

/// A connect request's window, user and node, and the T1 a BPQ node
/// adds, or none.
pub(crate) fn connect_request() -> impl Strategy<Value = ConnectRequestInfo> {
    (
        any::<u8>(),
        id(),
        id(),
        proptest::option::of(
            (0..=0x0FFFu16)
                .prop_map(|seconds| CircuitT1::new(seconds).expect("twelve bits of seconds")),
        ),
    )
        .prop_map(|(window, user, node, t1)| ConnectRequestInfo {
            window,
            user,
            node,
            t1,
        })
}

/// A NET/ROM frame: both headers and any payload.
pub(crate) fn netrom_frame() -> impl Strategy<Value = NetRomFrame> {
    (
        network_header(),
        transport_header(),
        prop::collection::vec(any::<u8>(), 0..236),
    )
        .prop_map(|(network, transport, info)| NetRomFrame::new(network, &transport, &info))
}

/// A NODES destination.
pub(crate) fn nodes_entry() -> impl Strategy<Value = NodesEntry> {
    (id(), alias(), id(), any::<u8>()).prop_map(|(destination, alias, best_neighbor, quality)| {
        NodesEntry {
            destination,
            alias,
            best_neighbor,
            quality: Quality::new(quality),
        }
    })
}

/// A NODES broadcast.
pub(crate) fn nodes() -> impl Strategy<Value = Nodes> {
    (alias(), prop::collection::vec(nodes_entry(), 0..12))
        .prop_map(|(alias, entries)| Nodes { alias, entries })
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
    (
        id(),
        any::<u8>(),
        0u16..=60_000,
        prop::collection::vec(rip_option(), 0..4),
    )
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
        .prop_map(
            |([sent, srtt, last, id], alias, software, inp, max_rtt, max_hops)| RttMessage {
                sent,
                srtt,
                last,
                id,
                alias,
                software,
                flags: Flags {
                    inp,
                    max_rtt,
                    max_hops,
                    ip: None,
                },
            },
        )
}

/// Ten decimal digits.
pub(crate) fn rose_address() -> impl Strategy<Value = Address> {
    prop::array::uniform10(0u8..10).prop_map(|digits| {
        Address::from_nibbles(digits.map(|d| Digit::try_from(d).expect("under ten")))
    })
}

fn lci() -> impl Strategy<Value = Lci> {
    (0u16..=0x0FFF).prop_map(|value| Lci::try_from(value).expect("twelve bits"))
}

fn three_bits() -> impl Strategy<Value = Seq<Mod8>> {
    (0u8..8).prop_map(|value| Seq::wrapping(value, Mod8))
}

/// Any packet body, as the parser gives one back.
fn packet_body() -> impl Strategy<Value = PacketBody> {
    let bytes = || prop::collection::vec(any::<u8>(), 0..64).prop_map(Bytes::from);
    prop_oneof![
        (rose_address(), rose_address(), bytes()).prop_map(|(dest, src, facilities)| {
            PacketBody::CallRequest {
                dest,
                src,
                facilities,
            }
        }),
        Just(PacketBody::CallAccepted),
        (any::<u8>(), any::<u8>(), bytes()).prop_map(|(cause, diagnostic, facilities)| {
            PacketBody::ClearRequest {
                cause: Cause::from(cause),
                diagnostic,
                facilities,
            }
        }),
        Just(PacketBody::ClearConfirmation),
        (any::<u8>(), any::<u8>()).prop_map(|(cause, diagnostic)| PacketBody::ResetRequest {
            cause: Cause::from(cause),
            diagnostic,
        }),
        Just(PacketBody::ResetConfirmation),
        (any::<u8>(), any::<u8>()).prop_map(|(cause, diagnostic)| PacketBody::RestartRequest {
            cause: Cause::from(cause),
            diagnostic,
        }),
        Just(PacketBody::RestartConfirmation),
        any::<u8>().prop_map(|code| PacketBody::Diagnostic { code }),
        (
            three_bits(),
            three_bits(),
            any::<bool>(),
            any::<bool>(),
            bytes()
        )
            .prop_map(|(ns, nr, q, more, data)| PacketBody::Data {
                ns,
                nr,
                q,
                more,
                data
            }),
        three_bits().prop_map(|nr| PacketBody::Rr { nr }),
        three_bits().prop_map(|nr| PacketBody::Rnr { nr }),
        three_bits().prop_map(|nr| PacketBody::Rej { nr }),
    ]
}

/// A packet on any logical channel.
pub(crate) fn rose_packet() -> impl Strategy<Value = Packet> {
    (lci(), packet_body()).prop_map(|(lci, body)| Packet { lci, body })
}

fn party() -> impl Strategy<Value = Party> {
    (
        rose_address(),
        id(),
        prop::collection::vec(id(), 0..=MAX_DIGIS),
    )
        .prop_map(|(address, call, digis)| Party {
            address,
            call,
            digis,
        })
}

/// Facilities naming both parties, and perhaps a random number and a
/// failed station.
pub(crate) fn facilities() -> impl Strategy<Value = Facilities> {
    (
        party(),
        party(),
        prop::option::of(any::<u16>()),
        prop::option::of((id(), rose_address())),
    )
        .prop_map(|(called, calling, rand, failed)| Facilities {
            called,
            calling,
            rand,
            failed: failed.map(|(call, address)| Failed { call, address }),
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
    (
        0..=MAX_PROTOCOL,
        prop::collection::vec(param(), 0..8),
        prop::option::of(nonce()),
    )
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
        .prop_map(|(protocol, params, nonce)| Beacon {
            protocol,
            params,
            nonce,
        })
}

/// A MAC command frame's command.
pub(crate) fn mac_command() -> impl Strategy<Value = MacCommand> {
    prop_oneof![
        prop::option::of(nonce()).prop_map(|nonce| MacCommand::BeaconRequest { nonce }),
        Just(MacCommand::SignalReportRequest),
        any::<(i8, i8, u8, i8)>().prop_map(|(rssi, noise_floor, lqi, tx_power)| {
            MacCommand::SignalReportResponse(SignalReport {
                rssi,
                noise_floor,
                lqi,
                tx_power,
            })
        }),
        (4u8.., prop::collection::vec(any::<u8>(), 0..40))
            .prop_map(|(number, payload)| MacCommand::Other { number, payload }),
    ]
}
