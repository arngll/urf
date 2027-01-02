// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::time::Duration;

use bytes::Bytes;
use proptest::prelude::*;
use proptest::strategy::Union;
use strum::IntoEnumIterator;
use urf_protocol::ax25::{ControlField, Modulus, Pid, UnnumberedKind};

use crate::arngll::Group;
use crate::ax25::codec::xid::HdlcOptions;
use crate::ax25::{N2, T1};
use crate::monitor::testing::any_frame;
use crate::monitor::wire::{ArngllFilter, Ax25Filter, How, Kind, Observed, Seen, Watch};
use crate::monitor::{self, Hop};
use crate::netrom::routing::{self, Obsolescence, Quality, Word};
use crate::netrom::wire::{Inp3Settings, NegativeLimit};
use crate::packet::calls::{
    Abort, Answer, Attach, AttachEvent, AttachRequest, Ax25, Bind, Bound, Call, Cause, Circuit,
    CircuitStatus, ConnectEvent, ConnectRequest, Connected, Control, Dialed, DialedStatus,
    Endpoint, EndpointStatus, Figures, HandedCall, ListenEvent, Netrom, Offered, Outcome, Protocol,
    Reject, Response, Ring, Ringing, RingingStatus, Rose, SequenceNumbers,
};
use crate::packet::link::{
    Attempt, Framing, Link, Loss, Medium, Mode, Modulation, Occupancy, Offers, Port, Reception,
};
use crate::packet::wire::{
    Bounded, Local, OptionRefused, ResetRefused, Setting, Settings, State, Via,
};
use crate::rose::codec::packet::{InterruptData, Lci};
use crate::rose::testing::max_calls;
use crate::station::wire::{
    BroughtUp, Client, Conditions, Configuration, Configure, Identity, Info, Instance, Loopback,
    Neighbor, NeighborOptions, NeighborRemove, NeighborStatus, Objects, PortIdentity,
    ProtocolObjects, Registered, RouteAdd, RouteRemove, Routes,
};
use crate::station::{self, SsidRange};
use crate::{arngll, ax25, flexnet, netrom, port, rose};

fn one_of<T: IntoEnumIterator + Clone + std::fmt::Debug + 'static>() -> BoxedStrategy<T> {
    prop::sample::select(T::iter().collect::<Vec<_>>()).boxed()
}

fn few<S: Strategy>(of: S) -> impl Strategy<Value = Vec<S::Value>> {
    prop::collection::vec(of, 0..4)
}

fn data() -> impl Strategy<Value = Bytes> {
    prop::collection::vec(any::<u8>(), 0..32).prop_map(Bytes::from)
}

fn opaque() -> impl Strategy<Value = Bytes> {
    prop::collection::vec(any::<u8>(), 1..=64).prop_map(Bytes::from)
}

fn bounded<const LEAST: u32, const MOST: u32>() -> impl Strategy<Value = Bounded<LEAST, MOST>> {
    (LEAST..=MOST).prop_map(|n| Bounded::new(n).unwrap())
}

fn seconds(range: std::ops::RangeInclusive<u64>) -> impl Strategy<Value = Duration> {
    range.prop_map(Duration::from_secs)
}

fn length() -> impl Strategy<Value = Duration> {
    (0u64..1_000_000, 0u32..1_000_000_000).prop_map(|(s, n)| Duration::new(s, n))
}

fn time_left() -> impl Strategy<Value = Option<Duration>> {
    prop::option::of(length())
}

fn at() -> impl Strategy<Value = jiff::Timestamp> {
    (0i64..4_000_000_000, 0i32..1_000_000_000)
        .prop_map(|(s, n)| jiff::Timestamp::new(s, n).unwrap())
}

fn port_name() -> impl Strategy<Value = port::Name> {
    "[A-Za-z0-9_-]{1,32}".prop_map(|name| name.parse::<port::Name>().unwrap())
}

fn via<const MOST: usize>() -> impl Strategy<Value = Via<MOST>> {
    prop::collection::vec(any::<station::Id>(), 0..=MOST).prop_map(|hops| Via::new(hops).unwrap())
}

fn pattern() -> impl Strategy<Value = station::Pattern> {
    (any::<station::Callsign>(), prop::option::of(any::<station::Ssid>()))
        .prop_map(|(callsign, ssid)| station::Pattern { callsign, ssid })
}

fn node_alias() -> impl Strategy<Value = netrom::Alias> {
    "[A-Z0-9#]{1,6}".prop_map(|text| netrom::Alias::new(&text).unwrap())
}

fn rose_address() -> impl Strategy<Value = rose::Address> {
    "[0-9]{10}".prop_map(|text| text.parse::<rose::Address>().unwrap())
}

fn rose_station() -> impl Strategy<Value = rose::wire::Station> {
    (rose_address(), any::<station::Id>())
        .prop_map(|(address, ax25)| rose::wire::Station { address, ax25 })
}

fn ham_address() -> impl Strategy<Value = arngll::Address> {
    "[A-Z0-9]{3,8}".prop_map(|text| arngll::Address::parse(&text).unwrap())
}

fn quality() -> impl Strategy<Value = Quality> {
    (1u8..=255).prop_map(|n| Quality::new(n).unwrap())
}

fn mode() -> impl Strategy<Value = Mode> {
    (one_of::<Modulation>(), one_of::<Framing>())
        .prop_map(|(modulation, framing)| Mode { modulation, framing })
}

fn arngll_mode() -> impl Strategy<Value = arngll::link::Mode> {
    (one_of::<Modulation>(), one_of::<arngll::link::Framing>())
        .prop_map(|(modulation, framing)| arngll::link::Mode { modulation, framing })
}

fn link() -> impl Strategy<Value = Link> {
    let medium = prop_oneof![prop::option::of(mode()).prop_map(Medium::Radio), Just(Medium::Wire)];
    (port_name(), medium, any::<u32>(), any::<u32>()).prop_map(
        |(port, medium, bit_rate, largest_frame)| Link { port, medium, bit_rate, largest_frame },
    )
}

pub(super) fn any_port() -> impl Strategy<Value = Port> {
    let offers = prop_oneof![
        (prop::option::of(mode()), few(mode()))
            .prop_map(|(default, modes)| Offers::Radio { default, modes }),
        Just(Offers::Wire),
    ];
    let size = any::<std::num::NonZeroU16>;
    let sizes = (any::<u32>(), size(), size());
    let measured = (
        prop::option::of((0.0..=1.0_f64).prop_map(|loss| Loss::new(loss).unwrap())),
        prop::option::of((0.0..=1.0_f64).prop_map(|fraction| Occupancy::new(fraction).unwrap())),
        any::<Option<std::num::NonZeroU16>>(),
    );
    let protocol = prop::option::of(arngll_protocol());
    (port_name(), offers, any::<u32>(), sizes, protocol, measured).prop_map(
        |(name, offers, bit_rate, sizes, arngll_protocol, measured)| {
            let (largest_frame, largest_arngll_packet, paclen) = sizes;
            let (loss, occupancy, effective_packet_size) = measured;
            Port {
                name,
                offers,
                bit_rate,
                largest_frame,
                largest_arngll_packet,
                paclen,
                arngll_protocol,
                loss,
                occupancy,
                effective_packet_size,
            }
        },
    )
}

fn reception() -> impl Strategy<Value = Reception> {
    let level = || -120.0f32..40.0;
    (prop::option::of(mode()), level(), level(), level(), any::<Option<u32>>()).prop_map(
        |(mode, level, noise_floor, snr_db, corrected)| Reception {
            mode,
            level,
            noise_floor,
            snr_db,
            corrected,
        },
    )
}

fn attempt() -> impl Strategy<Value = Attempt> {
    any::<(u32, u32)>().prop_map(|(number, of)| Attempt { number, of })
}

fn neighbor_linked() -> impl Strategy<Value = ax25::wire::NeighborLinked> {
    (any::<station::Id>(), link(), any::<station::Id>())
        .prop_map(|(neighbor, link, local)| ax25::wire::NeighborLinked { neighbor, link, local })
}

fn version() -> impl Strategy<Value = ax25::wire::Version> {
    prop_oneof![Just(ax25::wire::Version::V2_0), Just(ax25::wire::Version::V2_2)]
}

fn client_pid() -> impl Strategy<Value = ax25::wire::ClientPid> {
    any::<u8>().prop_filter_map("the provider's", |pid| ax25::wire::ClientPid::try_from(pid).ok())
}

fn listed() -> impl Strategy<Value = ax25::wire::Listed> {
    (prop::collection::btree_set(client_pid(), 1..4), few(any::<station::Id>()))
        .prop_filter_map("no PID", |(pids, peers)| {
            ax25::wire::Pids::new(pids).map(|pids| ax25::wire::Listed { pids, peers })
        })
}

fn behalf() -> impl Strategy<Value = ax25::wire::Behalf> {
    (any::<station::Id>(), prop::collection::vec(any::<station::Id>(), 0..=7))
        .prop_map(|(source, behind)| ax25::wire::Behalf { source, behind })
}

fn within_eight(via: ax25::wire::Path, behalf: Option<&ax25::wire::Behalf>) -> ax25::wire::Path {
    let Some(behalf) = behalf else { return via };
    let mut hops = via.into_vec();
    hops.truncate(7 - behalf.behind.len());
    ax25::wire::Path::new(hops).unwrap()
}

fn hop() -> impl Strategy<Value = Hop> {
    (any::<station::Id>(), any::<bool>()).prop_map(|(id, repeated)| Hop { id, repeated })
}

fn off_or_seconds() -> impl Strategy<Value = Option<Duration>> {
    prop::option::of(seconds(1..=86_400))
}

fn rose_party() -> impl Strategy<Value = rose::wire::Party> {
    (rose_address(), prop::option::of(any::<station::Id>()))
        .prop_map(|(address, ax25)| rose::wire::Party { address, ax25 })
}

fn cause() -> impl Strategy<Value = rose::wire::Cause> {
    any::<(u8, u8)>().prop_map(|(cause, diagnostic)| rose::wire::Cause { cause, diagnostic })
}

fn cleared() -> BoxedStrategy<rose::wire::Cleared> {
    (cause(), any::<bool>(), prop::option::of(rose_station()))
        .prop_map(|(cause, local, failed_at)| rose::wire::Cleared { cause, local, failed_at })
        .boxed()
}

pub(super) trait Sample: Protocol {
    fn name() -> BoxedStrategy<Self::Name>;
    fn setting() -> BoxedStrategy<Self::Setting>;
    fn source() -> BoxedStrategy<Self::Source>;
    fn dial() -> BoxedStrategy<Self::Dial>;
    fn progress() -> BoxedStrategy<Self::Progress>;
    fn caller() -> BoxedStrategy<Self::Caller>;
    fn established() -> BoxedStrategy<Self::Established>;
    fn not_connected() -> BoxedStrategy<Self::NotConnected>;
    fn ended() -> BoxedStrategy<Self::Ended>;
    fn lost() -> BoxedStrategy<Self::Lost>;

    fn clear() -> BoxedStrategy<Option<Self::Clear>> {
        Just(None).boxed()
    }

    fn call() -> BoxedStrategy<Self::CallStatus>;

    fn packets() -> Vec<BoxedStrategy<Self::Packet>> {
        Vec::new()
    }

    fn resets() -> Vec<BoxedStrategy<Self::Reset>> {
        Vec::new()
    }

    fn under() -> Vec<BoxedStrategy<Self::Under>> {
        Vec::new()
    }

    fn qualified() -> Vec<BoxedStrategy<Self::Qualified>> {
        Vec::new()
    }

    fn drops() -> Vec<BoxedStrategy<Self::Drops>> {
        Vec::new()
    }

    fn through() -> Vec<BoxedStrategy<Self::Through>> {
        Vec::new()
    }

    fn interrupts() -> Vec<BoxedStrategy<Self::Interrupt>> {
        Vec::new()
    }

    fn interrupted() -> Vec<BoxedStrategy<Self::Interrupted>> {
        Vec::new()
    }
}

impl Sample for Ax25 {
    fn under() -> Vec<BoxedStrategy<ax25::wire::Under>> {
        let packet = (any::<u8>(), data());
        vec![packet.prop_map(|(pid, data)| ax25::wire::Under { pid, data }).boxed()]
    }

    fn call() -> BoxedStrategy<ax25::wire::CallStatus> {
        (time_left(), time_left(), time_left(), time_left(), any::<u32>())
            .prop_map(|(t1_left, t2_left, t3_left, idle_left, tries)| ax25::wire::CallStatus {
                t1_left,
                t2_left,
                t3_left,
                idle_left,
                tries,
            })
            .boxed()
    }

    fn name() -> BoxedStrategy<ax25::wire::Name> {
        let station = (pattern(), prop::option::of(listed()))
            .prop_map(|(station, lists)| ax25::wire::Role::Station { station, lists });
        let role = prop_oneof![
            station,
            any::<station::Id>().prop_map(ax25::wire::Role::Digipeater),
            any::<station::Id>().prop_map(ax25::wire::Role::CallsOnly),
        ];
        (role, few(port_name())).prop_map(|(role, ports)| ax25::wire::Name { role, ports }).boxed()
    }

    fn setting() -> BoxedStrategy<ax25::wire::Setting> {
        use ax25::wire::Setting as S;
        prop_oneof![
            bounded().prop_map(S::Paclen),
            version().prop_map(S::Version),
            bounded().prop_map(S::Window),
            bounded().prop_map(S::N1),
            (1u8..=31).prop_map(|n| S::N2(N2::new(n).unwrap())),
            seconds(1..=300).prop_map(|t| S::T1(T1::new(t).unwrap())),
            seconds(0..=300).prop_map(S::T2),
            off_or_seconds().prop_map(S::T3),
            off_or_seconds().prop_map(S::Idle),
            client_pid().prop_map(S::Pid),
            any::<bool>().prop_map(S::Compression),
            any::<bool>().prop_map(S::EveryPid),
            any::<bool>().prop_map(S::Stream),
        ]
        .boxed()
    }

    fn source() -> BoxedStrategy<station::Id> {
        any::<station::Id>().boxed()
    }

    fn dial() -> BoxedStrategy<ax25::wire::Dial> {
        (
            any::<station::Id>(),
            prop::option::of(any::<station::Id>()),
            via(),
            prop::option::of(port_name()),
            prop::option::of(mode()),
            any_settings(Self::setting()),
            prop::option::of(behalf()),
        )
            .prop_map(|(destination, from, via, port, mode, options, behalf)| ax25::wire::Dial {
                destination,
                ssid: from.map(|from| from.ssid()),
                via: within_eight(via, behalf.as_ref()),
                port,
                mode,
                options,
                behalf,
            })
            .boxed()
    }

    fn progress() -> BoxedStrategy<ax25::wire::Progress> {
        prop_oneof![
            attempt().prop_map(ax25::wire::Progress::Attempt),
            effective().prop_map(ax25::wire::Progress::Negotiated),
            any::<station::Id>().prop_map(ax25::wire::Progress::RepeatedBy),
        ]
        .boxed()
    }

    fn caller() -> BoxedStrategy<ax25::wire::Caller> {
        (
            any::<station::Id>(),
            any::<station::Id>(),
            via(),
            link(),
            prop::option::of(version()),
            any::<bool>(),
            client_pid(),
            via(),
        )
            .prop_map(|(remote, local, via, link, version, rides_link, pid, behind)| {
                ax25::wire::Caller { remote, local, via, link, version, rides_link, pid, behind }
            })
            .boxed()
    }

    fn established() -> BoxedStrategy<ax25::wire::Established> {
        (any::<station::Id>(), any::<station::Id>(), via(), effective(), any::<u32>(), link())
            .prop_map(|(remote, local, via, effective, largest_packet, link)| {
                ax25::wire::Established { remote, local, via, effective, largest_packet, link }
            })
            .boxed()
    }

    fn not_connected() -> BoxedStrategy<ax25::wire::NotConnected> {
        one_of()
    }

    fn ended() -> BoxedStrategy<ax25::wire::Ended> {
        one_of()
    }

    fn lost() -> BoxedStrategy<ax25::wire::Lost> {
        one_of()
    }

    fn packets() -> Vec<BoxedStrategy<ax25::wire::Received>> {
        let packet = (
            (port_name(), at(), any::<station::Id>(), any::<station::Id>(), few(hop())),
            (any::<u8>(), any::<bool>(), any::<bool>(), data(), prop::option::of(reception())),
        )
            .prop_map(
                |((port, at, source, destination, via), (pid, command, poll, info, reception))| {
                    ax25::wire::Received {
                        port,
                        at,
                        source,
                        destination,
                        via,
                        pid,
                        command,
                        poll,
                        info,
                        reception,
                    }
                },
            );
        vec![packet.boxed()]
    }

    fn drops() -> Vec<BoxedStrategy<u64>> {
        vec![any::<u64>().boxed()]
    }

    fn resets() -> Vec<BoxedStrategy<ax25::wire::Restarted>> {
        vec![one_of()]
    }
}

fn effective() -> impl Strategy<Value = ax25::wire::Effective> {
    let modulus = prop::option::of(prop_oneof![Just(Modulus::Mod8), Just(Modulus::Mod128)]);
    (prop::option::of(version()), modulus, any::<(u32, u32, u32, u8, bool)>()).prop_map(
        |(version, modulus, (window, n1, paclen, pid, compression))| ax25::wire::Effective {
            version,
            modulus,
            window,
            n1,
            paclen,
            pid,
            compression,
        },
    )
}

fn netrom_address() -> impl Strategy<Value = netrom::wire::Address> {
    (any::<station::Id>(), any::<station::Id>())
        .prop_map(|(node, user)| netrom::wire::Address { node, user })
}

fn client_family() -> impl Strategy<Value = netrom::wire::ClientFamily> {
    any::<(u8, u8)>()
        .prop_filter("the provider's", |&(family, id)| family != 0 || id > 1)
        .prop_map(|(family, id)| netrom::wire::ClientFamily::new(family, id).unwrap())
}

pub(super) fn any_datagram() -> impl Strategy<Value = netrom::wire::Send> {
    (
        any::<station::Id>(),
        any::<station::Id>(),
        client_family(),
        prop::collection::vec(any::<u8>(), 0..=236),
    )
        .prop_map(|(source, destination, family, info)| netrom::wire::Send {
            source,
            destination,
            family,
            info: info.into(),
        })
}

fn advertisement() -> impl Strategy<Value = netrom::wire::Advertisement> {
    (node_alias(), quality())
        .prop_map(|(alias, quality)| netrom::wire::Advertisement { alias, quality })
}

impl Sample for Netrom {
    fn call() -> BoxedStrategy<netrom::wire::CallStatus> {
        (time_left(), time_left(), time_left(), time_left(), any::<u32>())
            .prop_map(|(t1_left, t2_left, busy_left, idle_left, tries)| netrom::wire::CallStatus {
                t1_left,
                t2_left,
                busy_left,
                idle_left,
                tries,
            })
            .boxed()
    }

    fn packets() -> Vec<BoxedStrategy<netrom::wire::Received>> {
        let received = (at(), any_datagram()).prop_map(|(at, sent)| netrom::wire::Received {
            at,
            source: sent.source,
            destination: sent.destination,
            family: sent.family,
            info: sent.info,
        });
        vec![received.boxed()]
    }

    fn name() -> BoxedStrategy<netrom::wire::Name> {
        prop_oneof![
            (any::<station::Id>(), few(advertisement()))
                .prop_map(|(id, advertise)| netrom::wire::Name::Station { id, advertise }),
            Just(netrom::wire::Name::CallsOnly),
            any::<station::Callsign>().prop_map(netrom::wire::Name::AnySsid),
            (any::<station::Id>(), prop::collection::btree_set(client_family(), 1..4)).prop_map(
                |(node, families)| netrom::wire::Name::Datagrams {
                    node,
                    families: netrom::wire::Families::new(families).unwrap(),
                }
            ),
        ]
        .boxed()
    }

    fn setting() -> BoxedStrategy<netrom::wire::Setting> {
        use netrom::wire::Setting as S;
        prop_oneof![
            bounded().prop_map(S::Window),
            seconds(1..=3600).prop_map(S::T1),
            bounded().prop_map(S::N2),
            seconds(1..=3600).prop_map(S::Busy),
            off_or_seconds().prop_map(S::Idle),
            bounded().prop_map(S::Paclen),
            any::<bool>().prop_map(S::Stream),
        ]
        .boxed()
    }

    fn source() -> BoxedStrategy<station::Id> {
        any::<station::Id>().boxed()
    }

    fn dial() -> BoxedStrategy<netrom::wire::Dial> {
        let called = prop_oneof![
            any::<station::Id>().prop_map(netrom::wire::Called::Node),
            node_alias().prop_map(netrom::wire::Called::Alias),
        ];
        let through = (any::<station::Id>(), prop::option::of(port_name()))
            .prop_map(|(neighbor, port)| netrom::wire::FirstHop { neighbor, port });
        (called, any::<station::Id>(), prop::option::of(through), any_settings(Self::setting()))
            .prop_map(|(destination, user, through, options)| netrom::wire::Dial {
                destination,
                user,
                through,
                options,
            })
            .boxed()
    }

    fn progress() -> BoxedStrategy<netrom::wire::Progress> {
        prop_oneof![
            neighbor_linked().prop_map(netrom::wire::Progress::Linked),
            attempt().prop_map(netrom::wire::Progress::Attempt),
        ]
        .boxed()
    }

    fn caller() -> BoxedStrategy<netrom::wire::Caller> {
        (netrom_address(), any::<station::Id>(), any::<u32>(), neighbor_linked())
            .prop_map(|(remote, local, window, through)| netrom::wire::Caller {
                remote,
                local,
                window,
                through,
            })
            .boxed()
    }

    fn established() -> BoxedStrategy<netrom::wire::Established> {
        (netrom_address(), netrom_address(), any::<u32>(), any::<u32>(), neighbor_linked())
            .prop_map(|(remote, local, window, largest_packet, through)| {
                netrom::wire::Established { remote, local, window, largest_packet, through }
            })
            .boxed()
    }

    fn not_connected() -> BoxedStrategy<netrom::wire::NotConnected> {
        one_of()
    }

    fn ended() -> BoxedStrategy<netrom::wire::Ended> {
        one_of()
    }

    fn lost() -> BoxedStrategy<netrom::wire::Lost> {
        one_of()
    }

    fn through() -> Vec<BoxedStrategy<ax25::wire::NeighborLinked>> {
        vec![neighbor_linked().boxed()]
    }
}

fn user_data() -> impl Strategy<Value = rose::wire::UserData> {
    prop::collection::vec(any::<u8>(), 0..=16)
        .prop_map(|data| rose::wire::UserData::new(data.into()).unwrap())
}

fn rose_digipeaters() -> impl Strategy<Value = rose::wire::Digipeaters> {
    (prop::collection::vec(any::<station::Id>(), 0..=6), 0..=6usize).prop_map(|(mut called, at)| {
        let calling = called.split_off(at.min(called.len()));
        rose::wire::Digipeaters::called_side(Via::new(called).unwrap())
            .with_calling_side(Via::new(calling).unwrap())
            .unwrap()
    })
}

impl Sample for Rose {
    fn call() -> BoxedStrategy<rose::wire::CallStatus> {
        (one_of::<rose::wire::CallState>(), time_left(), time_left())
            .prop_map(|(state, timer_left, idle_left)| rose::wire::CallStatus {
                state,
                timer_left,
                idle_left,
            })
            .boxed()
    }

    fn name() -> BoxedStrategy<rose::wire::Name> {
        let identifiers = prop::option::of(
            prop::collection::btree_set(any::<u8>(), 1..4)
                .prop_map(|listed| rose::wire::Identifiers::new(listed).unwrap()),
        );
        let listening = (rose_address(), prop::option::of(any::<station::Id>()), identifiers)
            .prop_map(|(address, ax25, identifiers)| rose::wire::Name::Station {
                address,
                ax25,
                identifiers,
            });
        prop_oneof![listening, Self::source().prop_map(rose::wire::Name::CallsOnly)].boxed()
    }

    fn setting() -> BoxedStrategy<rose::wire::Setting> {
        use rose::wire::Setting as S;
        prop_oneof![
            seconds(1..=3600).prop_map(S::T1),
            seconds(1..=3600).prop_map(S::T2),
            seconds(1..=3600).prop_map(S::T3),
            off_or_seconds().prop_map(S::Idle),
            bounded().prop_map(S::Paclen),
            seconds(1..=3600).prop_map(S::HoldBack),
            any::<bool>().prop_map(S::Stream),
        ]
        .boxed()
    }

    fn source() -> BoxedStrategy<rose::wire::Station> {
        (rose_address(), any::<station::Id>())
            .prop_map(|(address, ax25)| rose::wire::Station { address, ax25 })
            .boxed()
    }

    fn dial() -> BoxedStrategy<rose::wire::Dial> {
        (
            rose_address(),
            prop::option::of(any::<station::Id>()),
            rose_digipeaters(),
            any_settings(Self::setting()),
            user_data(),
        )
            .prop_map(|(destination, called, via, options, user_data)| rose::wire::Dial {
                destination,
                called,
                user_data,
                via,
                options,
            })
            .boxed()
    }

    fn progress() -> BoxedStrategy<rose::wire::Progress> {
        let requested = (neighbor_linked(), lci(), any::<Option<u16>>()).prop_map(
            |(through, lci, random_number)| {
                rose::wire::Progress::Requested(rose::wire::Requested {
                    through,
                    lci,
                    random_number,
                })
            },
        );
        prop_oneof![neighbor_linked().prop_map(rose::wire::Progress::Linked), requested].boxed()
    }

    fn caller() -> BoxedStrategy<rose::wire::Caller> {
        let link = (neighbor_linked(), lci());
        (rose_party(), rose_party(), via(), via(), link, any::<Option<u16>>(), user_data())
            .prop_map(|(remote, local, via, called_via, link, random_number, user_data)| {
                let (through, lci) = link;
                rose::wire::Caller {
                    remote,
                    local,
                    via,
                    called_via,
                    through,
                    lci,
                    random_number,
                    user_data,
                }
            })
            .boxed()
    }

    fn established() -> BoxedStrategy<rose::wire::Established> {
        (rose_party(), rose_party(), any::<u32>(), any::<u32>(), neighbor_linked())
            .prop_map(|(remote, local, lci, largest_packet, through)| rose::wire::Established {
                remote,
                local,
                lci,
                largest_packet,
                through,
            })
            .boxed()
    }

    fn not_connected() -> BoxedStrategy<rose::wire::Cleared> {
        cleared()
    }

    fn ended() -> BoxedStrategy<rose::wire::Cleared> {
        cleared()
    }

    fn lost() -> BoxedStrategy<rose::wire::Lost> {
        one_of()
    }

    fn clear() -> BoxedStrategy<Option<rose::wire::Cause>> {
        prop::option::of(cause()).boxed()
    }

    fn resets() -> Vec<BoxedStrategy<rose::wire::Cause>> {
        vec![cause().boxed()]
    }

    fn qualified() -> Vec<BoxedStrategy<Bytes>> {
        vec![data().boxed()]
    }

    fn interrupts() -> Vec<BoxedStrategy<InterruptData>> {
        let data = prop::collection::vec(any::<u8>(), 1..=32);
        vec![data.prop_map(|data| InterruptData::new(data.into()).expect("one to 32")).boxed()]
    }

    fn interrupted() -> Vec<BoxedStrategy<Result<(), rose::wire::InterruptRefused>>> {
        vec![
            prop_oneof![Just(Ok(())), one_of::<rose::wire::InterruptRefused>().prop_map(Err)]
                .boxed(),
        ]
    }
}

fn any_settings<S: Setting>(setting: BoxedStrategy<S>) -> impl Strategy<Value = Settings<S>> {
    few(setting).prop_filter_map("conflicting", |settings| Settings::new(settings).ok())
}

fn any_cause<T: Clone + std::fmt::Debug + 'static>(
    protocol: BoxedStrategy<T>,
) -> impl Strategy<Value = Cause<T>> {
    prop_oneof![one_of::<Local>().prop_map(Cause::Local), protocol.prop_map(Cause::Protocol)]
}

pub(super) fn any_bind<P: Sample>() -> impl Strategy<Value = Bind<P>> {
    (P::name(), prop::option::of(bounded()), prop::option::of(length()))
        .prop_map(|(name, backlog, answer_time)| Bind { name, backlog, answer_time })
}

pub(super) fn any_bound<P: Sample>() -> impl Strategy<Value = Bound<P>> {
    (opaque(), any::<u64>(), any::<u32>(), length()).prop_map(
        |(endpoint, number, backlog, answer_time)| Bound {
            endpoint: Endpoint::new(endpoint),
            number,
            backlog,
            answer_time,
        },
    )
}

fn ringing<P: Sample>() -> impl Strategy<Value = Ringing<P>> {
    opaque().prop_map(Ringing::new)
}

fn any_ring<P: Sample>() -> impl Strategy<Value = Ring<P>> {
    (ringing(), any::<u64>(), P::caller()).prop_map(|(ringing, number, caller)| Ring {
        ringing,
        number,
        caller,
    })
}

pub(super) fn any_listen_event<P: Sample>() -> impl Strategy<Value = ListenEvent<P>> {
    let mut arms = vec![
        any::<u64>().prop_map(ListenEvent::Dropped).boxed(),
        any_port().prop_map(ListenEvent::PortChanged).boxed(),
        any_ring().prop_map(ListenEvent::Ring).boxed(),
        ringing().prop_map(ListenEvent::Unanswered).boxed(),
        (ringing(), any_cause(P::ended()))
            .prop_map(|(ringing, cause)| ListenEvent::Abandoned(ringing, cause))
            .boxed(),
        P::caller().prop_map(ListenEvent::Refused).boxed(),
        ringing().prop_map(ListenEvent::Handed).boxed(),
    ];
    arms.extend(P::packets().into_iter().map(|p| p.prop_map(ListenEvent::Received).boxed()));
    Union::new(arms)
}

pub(super) fn any_answer<P: Sample>() -> impl Strategy<Value = Answer<P>> {
    (ringing(), any_settings(P::setting()))
        .prop_map(|(ringing, options)| Answer { ringing, options })
}

pub(super) fn any_outcome<P: Sample>() -> impl Strategy<Value = Outcome<P>> {
    let connected =
        (opaque(), any::<u64>(), P::established()).prop_map(|(circuit, number, established)| {
            Connected { circuit: Circuit::new(circuit), number, established }
        });
    prop_oneof![
        connected.prop_map(Outcome::Connected),
        any_cause(P::not_connected()).prop_map(Outcome::Failed),
    ]
}

pub(super) fn any_reject<P: Sample>() -> impl Strategy<Value = Reject<P>> {
    let call = prop_oneof![
        ringing().prop_map(Call::Ringing),
        opaque().prop_map(|dialed| Call::Dialed(Dialed::new(dialed))),
    ];
    (call, P::clear()).prop_map(|(call, clear)| Reject { call, clear })
}

pub(super) fn any_abort<P: Sample>() -> impl Strategy<Value = Abort<P>> {
    (opaque(), P::clear())
        .prop_map(|(circuit, clear)| Abort { circuit: Circuit::new(circuit), clear })
}

pub(super) fn any_connect_request<P: Sample>() -> impl Strategy<Value = ConnectRequest<P>> {
    (opaque(), P::dial())
        .prop_map(|(endpoint, dial)| ConnectRequest { endpoint: Endpoint::new(endpoint), dial })
}

pub(super) fn any_connect_event<P: Sample>() -> impl Strategy<Value = ConnectEvent<P>> {
    prop_oneof![
        (opaque(), any::<u64>()).prop_map(|(dialed, number)| ConnectEvent::Dialing {
            dialed: Dialed::new(dialed),
            number
        }),
        P::progress().prop_map(ConnectEvent::Progress),
        any_outcome().prop_map(ConnectEvent::Outcome),
    ]
}

pub(super) fn any_attach_request<P: Sample>() -> impl Strategy<Value = AttachRequest<P>> {
    let attach = opaque()
        .prop_map(|circuit| AttachRequest::Attach(Attach { circuit: Circuit::new(circuit) }));
    let mut controls = vec![
        P::setting().prop_map(Control::Set).boxed(),
        P::setting().prop_map(|setting| Control::Get(setting.name())).boxed(),
        P::clear().prop_map(Control::Disconnect).boxed(),
        P::clear().prop_map(Control::Reset).boxed(),
    ];
    controls.extend(P::interrupts().into_iter().map(|i| i.prop_map(Control::Interrupt).boxed()));
    let control = Union::new(controls);
    let mut arms = vec![
        attach.boxed(),
        data().prop_map(AttachRequest::Data).boxed(),
        control.prop_map(AttachRequest::Control).boxed(),
        Just(AttachRequest::Flush).boxed(),
    ];
    arms.extend(P::under().into_iter().map(|u| u.prop_map(AttachRequest::Under).boxed()));
    arms.extend(P::qualified().into_iter().map(|q| q.prop_map(AttachRequest::Qualified).boxed()));
    Union::new(arms)
}

pub(super) fn any_attach_event<P: Sample>() -> impl Strategy<Value = AttachEvent<P>> {
    let mut responses = vec![
        P::setting().prop_map(Response::Option).boxed(),
        one_of::<OptionRefused>().prop_map(Response::Refused).boxed(),
        Just(Response::Disconnecting).boxed(),
        prop_oneof![Just(Ok(())), one_of::<ResetRefused>().prop_map(Err)]
            .prop_map(Response::Reset)
            .boxed(),
    ];
    responses
        .extend(P::interrupted().into_iter().map(|i| i.prop_map(Response::Interrupted).boxed()));
    let response = Union::new(responses);
    let mut arms = vec![
        data().prop_map(AttachEvent::Data).boxed(),
        response.prop_map(AttachEvent::Response).boxed(),
        P::lost().prop_map(AttachEvent::Lost).boxed(),
        any_cause(P::ended()).prop_map(AttachEvent::Closed).boxed(),
    ];
    arms.extend(P::resets().into_iter().map(|r| r.prop_map(AttachEvent::Reset).boxed()));
    arms.extend(P::under().into_iter().map(|u| u.prop_map(AttachEvent::Under).boxed()));
    arms.extend(P::qualified().into_iter().map(|q| q.prop_map(AttachEvent::Qualified).boxed()));
    arms.extend(P::drops().into_iter().map(|d| d.prop_map(AttachEvent::Dropped).boxed()));
    arms.extend(P::through().into_iter().map(|t| t.prop_map(AttachEvent::Through).boxed()));
    arms.extend(P::interrupts().into_iter().map(|i| i.prop_map(AttachEvent::Interrupt).boxed()));
    Union::new(arms)
}

fn offered<P: Sample>() -> impl Strategy<Value = Option<Offered<P>>> {
    let offered = (any::<u32>(), few(P::setting())).prop_map(|(largest_packet, settings)| {
        Offered { largest_packet, live_options: settings.iter().map(Setting::name).collect() }
    });
    prop::option::of(offered)
}

fn figures() -> impl Strategy<Value = Figures> {
    (
        any::<(u64, u64, u64, u64, u64, u64, u64, u64)>(),
        prop::option::of(length()),
        any::<(u32, u32, u32, u64)>(),
        length(),
        any::<(u8, u8, u8)>(),
    )
        .prop_map(
            |(
                counts,
                round_trip,
                (window, unsent, unacknowledged, resets),
                since_heard,
                numbers,
            )| {
                let (send, receive, acknowledged) = numbers;
                Figures {
                    packets_sent: counts.0,
                    packets_received: counts.1,
                    bytes_sent: counts.2,
                    bytes_received: counts.3,
                    frames_sent: counts.4,
                    frames_received: counts.5,
                    retransmissions: counts.6,
                    rejects: counts.7,
                    round_trip,
                    window,
                    unsent,
                    unacknowledged,
                    since_heard,
                    sequence: SequenceNumbers { send, receive, acknowledged },
                    resets,
                }
            },
        )
}

fn protocol_objects<P: Sample>() -> impl Strategy<Value = ProtocolObjects<P>> {
    let mine = || prop::option::of(opaque());
    let endpoint = (any::<u64>(), mine(), P::name(), any::<(u32, u32)>(), length()).prop_map(
        |(number, endpoint, name, (backlog, ringing), answer_time)| EndpointStatus {
            number,
            endpoint: endpoint.map(Endpoint::new),
            name,
            backlog,
            answer_time,
            ringing,
        },
    );
    let dialed = (any::<u64>(), mine(), P::source(), P::dial(), at()).prop_map(
        |(number, dialed, source, dial, since)| DialedStatus {
            number,
            dialed: dialed.map(Dialed::new),
            source,
            dial,
            since,
        },
    );
    let ringing =
        (any::<u64>(), mine(), P::caller(), at()).prop_map(|(number, ringing, caller, since)| {
            RingingStatus { number, ringing: ringing.map(Ringing::new), caller, since }
        });
    let circuit = (
        any::<(u64, bool, bool)>(),
        mine(),
        one_of::<State>(),
        at(),
        P::established(),
        figures(),
        prop::option::of(P::call()),
        prop::option::of(any_cause(P::ended())),
        any::<Option<u32>>(),
    )
        .prop_map(
            |(
                (number, inbound, attached),
                circuit,
                state,
                since,
                established,
                figures,
                call,
                ended,
                effective_packet_size,
            )| {
                CircuitStatus {
                    number,
                    circuit: circuit.map(Circuit::new),
                    inbound,
                    attached,
                    state,
                    since,
                    established,
                    figures,
                    call,
                    ended,
                    effective_packet_size,
                }
            },
        );
    (
        prop::collection::vec(endpoint, 0..2),
        prop::collection::vec(dialed, 0..2),
        prop::collection::vec(ringing, 0..2),
        prop::collection::vec(circuit, 0..2),
    )
        .prop_map(|(endpoints, dialed, ringing, circuits)| ProtocolObjects {
            endpoints,
            dialed,
            ringing,
            circuits,
        })
}

fn arngll_group() -> impl Strategy<Value = Group> {
    prop_oneof![any::<[u8; 3]>().prop_map(Group::Ipv4), any::<[u8; 7]>().prop_map(Group::Ipv6),]
}

fn arngll_protocol() -> impl Strategy<Value = crate::arngll::Protocol> {
    (1..=crate::arngll::Protocol::MOST).prop_map(|n| crate::arngll::Protocol::new(n).unwrap())
}

fn arngll_name() -> impl Strategy<Value = arngll::wire::Name> {
    let protocols = prop::option::of(
        prop::collection::btree_set(arngll_protocol(), 1..4)
            .prop_map(|listed| arngll::wire::Protocols::new(listed).unwrap()),
    );
    (ham_address(), port_name(), prop::collection::vec(arngll_group(), 0..3), protocols).prop_map(
        |(address, port, groups, protocols)| arngll::wire::Name {
            address,
            port,
            groups,
            protocols,
        },
    )
}

pub(super) fn any_arngll_bind() -> impl Strategy<Value = arngll::wire::Bind> {
    arngll_name().prop_map(|name| arngll::wire::Bind { name })
}

pub(super) fn any_arngll_bound() -> impl Strategy<Value = arngll::wire::Bound> {
    (opaque(), any::<u64>()).prop_map(|(endpoint, number)| arngll::wire::Bound {
        endpoint: Endpoint::new(endpoint),
        number,
    })
}

fn arngll_destination() -> impl Strategy<Value = arngll::wire::Destination> {
    prop_oneof![
        4 => ham_address().prop_map(arngll::wire::Destination::Station),
        1 => Just(arngll::wire::Destination::AllStations),
        2 => arngll_group().prop_map(arngll::wire::Destination::Group),
    ]
}

fn relayed() -> impl Strategy<Value = Option<arngll::wire::Relayed>> {
    let direction = prop::option::of(prop_oneof![
        Just(arngll::wire::Direction::TowardRelay),
        Just(arngll::wire::Direction::FromRelay),
    ]);
    prop::option::of(
        (ham_address(), direction)
            .prop_map(|(relay, direction)| arngll::wire::Relayed { relay, direction }),
    )
}

pub(super) fn any_arngll_listen_event() -> impl Strategy<Value = arngll::wire::ListenEvent> {
    let packet = (
        port_name(),
        at(),
        ham_address(),
        arngll_destination(),
        relayed(),
        data(),
        (prop::option::of(reception()), prop::option::of(arngll_protocol())),
    )
        .prop_map(
            |(port, at, source, destination, relayed, payload, (reception, protocol))| {
                arngll::wire::Received {
                    port,
                    at,
                    source,
                    destination,
                    relayed,
                    payload,
                    reception,
                    protocol,
                }
            },
        );
    prop_oneof![
        any::<u64>().prop_map(arngll::wire::ListenEvent::Dropped),
        any_port().prop_map(arngll::wire::ListenEvent::PortChanged),
        packet.prop_map(arngll::wire::ListenEvent::Received),
    ]
}

pub(super) fn any_arngll_send() -> impl Strategy<Value = arngll::wire::Send> {
    (
        port_name(),
        ham_address(),
        arngll_destination(),
        prop::option::of(ham_address()),
        any::<Option<bool>>(),
        data(),
        (prop::option::of(arngll_mode()), prop::option::of(arngll_protocol())),
    )
        .prop_map(
            |(port, source, destination, relay, acknowledge, payload, (mode, protocol))| {
                arngll::wire::Send {
                    port,
                    source,
                    destination,
                    relay,
                    acknowledge,
                    payload,
                    mode,
                    protocol,
                }
            },
        )
}

pub(super) fn any_ax25_send() -> impl Strategy<Value = ax25::wire::Send> {
    (
        port_name(),
        any::<station::Id>(),
        any::<station::Id>(),
        via(),
        client_pid(),
        data(),
        prop::option::of(mode()),
    )
        .prop_map(|(port, source, destination, via, pid, info, mode)| ax25::wire::Send {
            port,
            source,
            destination,
            via,
            pid,
            info,
            mode,
        })
}

pub(super) fn any_ax25_test() -> impl Strategy<Value = ax25::wire::Test> {
    (
        port_name(),
        any::<station::Id>(),
        any::<station::Id>(),
        via(),
        data(),
        prop::option::of(mode()),
    )
        .prop_map(|(port, source, destination, via, info, mode)| ax25::wire::Test {
            port,
            source,
            destination,
            via,
            info,
            mode,
        })
}

pub(super) fn any_ax25_tested() -> impl Strategy<Value = ax25::wire::Tested> {
    (data(), prop::option::of(reception()), length())
        .prop_map(|(info, reception, elapsed)| ax25::wire::Tested { info, reception, elapsed })
}

pub(super) fn any_ax25_query() -> impl Strategy<Value = ax25::wire::Query> {
    (port_name(), any::<station::Id>(), any::<station::Id>(), via(), prop::option::of(mode()))
        .prop_map(|(port, source, destination, via, mode)| ax25::wire::Query {
            port,
            source,
            destination,
            via,
            mode,
        })
}

fn xid_parameters() -> impl Strategy<Value = ax25::wire::Parameters> {
    let functions = any::<u32>()
        .prop_map(|bits| ax25::wire::Functions::of(HdlcOptions::from_bits_retain(bits)));
    (
        prop::option::of(functions),
        any::<Option<u16>>(),
        any::<Option<u8>>(),
        prop::option::of(length()),
        any::<Option<u8>>(),
        any::<bool>(),
    )
        .prop_map(|(functions, receive_info, receive_window, t1, n2, compression)| {
            ax25::wire::Parameters { functions, receive_info, receive_window, t1, n2, compression }
        })
}

pub(super) fn any_ax25_queried() -> impl Strategy<Value = ax25::wire::Queried> {
    let refusal = prop_oneof![
        Just(ax25::wire::Refusal::DisconnectedMode),
        Just(ax25::wire::Refusal::FrameReject),
    ];
    let answer = prop_oneof![
        xid_parameters().prop_map(ax25::wire::XidAnswer::Named),
        refusal.prop_map(ax25::wire::XidAnswer::Refused),
        data().prop_map(ax25::wire::XidAnswer::Unreadable),
    ];
    (answer, prop::option::of(reception()), length())
        .prop_map(|(answer, reception, elapsed)| ax25::wire::Queried { answer, reception, elapsed })
}

pub(super) fn any_ax25_send_raw() -> impl Strategy<Value = ax25::wire::SendRaw> {
    (port_name(), any_frame(), prop::option::of(mode())).prop_map(|(port, mut frame, mode)| {
        let has_pid = match frame.control {
            ControlField::I { .. } => true,
            ControlField::S { .. } => false,
            ControlField::U { kind, .. } => kind == UnnumberedKind::Ui,
        };
        let pid = frame.pid.unwrap_or(Pid::NoLayer3);
        frame.pid = has_pid.then_some(pid);
        ax25::wire::SendRaw { port, frame, mode }
    })
}

pub(super) fn any_watch() -> impl Strategy<Value = Watch> {
    let watched = prop_oneof![
        Just(monitor::wire::Watched::Heard),
        Just(monitor::wire::Watched::Frames),
        Just(monitor::wire::Watched::Both),
    ];
    let direction = prop_oneof![
        Just(monitor::wire::Direction::Received),
        Just(monitor::wire::Direction::Transmitted),
    ];
    let kind = prop_oneof![
        Just(Kind::Information),
        Just(Kind::Supervisory),
        Just(Kind::Ui),
        Just(Kind::OtherUnnumbered),
    ];
    let ax25 = (few(pattern()), few(pattern()), few(any::<u8>()), few(kind)).prop_map(
        |(sources, destinations, pids, kinds)| Ax25Filter { sources, destinations, pids, kinds },
    );
    let arngll = (few(ham_address()), few(arngll_destination()))
        .prop_map(|(sources, destinations)| ArngllFilter { sources, destinations });
    (watched, few(port_name()), few(direction), prop::option::of(ax25), prop::option::of(arngll))
        .prop_map(|(watched, ports, directions, ax25, arngll)| Watch {
            watched,
            ports,
            directions,
            ax25,
            arngll,
        })
}

pub(super) fn any_monitor_event() -> impl Strategy<Value = monitor::wire::Event> {
    let how = prop_oneof![
        prop::option::of(reception()).prop_map(How::Received),
        prop::option::of(mode()).prop_map(How::Transmitted),
    ];
    let relay = (ham_address(), arngll_destination(), relayed(), any::<bool>(), data()).prop_map(
        |(source, destination, relayed, acknowledgment_requested, payload)| arngll::wire::Frame {
            source,
            destination,
            relayed,
            acknowledgment_requested,
            payload,
        },
    );
    let seen = any_frame().prop_map(|frame| {
        let numbering = matches!(
            frame.control,
            urf_protocol::ax25::ControlField::I { .. } | urf_protocol::ax25::ControlField::S { .. }
        );
        Seen { frame, modulus_known: numbering }
    });
    let frame = prop_oneof![
        seen.prop_map(monitor::wire::Frame::Ax25),
        relay.prop_map(monitor::wire::Frame::Arngll),
        Just(monitor::wire::Frame::Undecodable),
    ];
    let station = prop_oneof![
        any::<station::Id>().prop_map(monitor::wire::Station::Ax25),
        ham_address().prop_map(monitor::wire::Station::Arngll),
    ];
    prop_oneof![
        (port_name(), at(), how, data(), frame).prop_map(|(port, at, how, octets, frame)| {
            monitor::wire::Event::Observed(Box::new(Observed { port, at, how, octets, frame }))
        }),
        (port_name(), at(), station, few(hop())).prop_map(|(port, at, station, via)| {
            monitor::wire::Event::Heard(monitor::wire::Heard { port, at, station, via })
        }),
        any::<u64>().prop_map(monitor::wire::Event::Dropped),
    ]
}

pub(super) fn any_registered() -> impl Strategy<Value = Registered> {
    let handed = prop_oneof![
        any_ring().prop_map(HandedCall::Ax25),
        any_ring().prop_map(HandedCall::Netrom),
        any_ring().prop_map(HandedCall::Rose),
    ];
    (opaque(), any::<[u8; 16]>(), prop::option::of(handed)).prop_map(
        |(client, instance, handed)| Registered {
            client: Client::new(client).unwrap(),
            instance: Instance(instance),
            handed,
        },
    )
}

fn flexnet_addresses() -> impl Strategy<Value = flexnet::Addresses> {
    let one = any::<station::Id>().prop_map(|id| (id.callsign(), id.ssid()));
    (one, any::<station::Id>()).prop_map(|((callsign, one), other)| {
        let ssids = SsidRange::new(one, other.ssid()).or(SsidRange::new(other.ssid(), one));
        flexnet::Addresses { callsign, ssids: ssids.unwrap() }
    })
}

fn identity() -> impl Strategy<Value = Identity> {
    let addresses = few(any::<station::Id>()).prop_map(BTreeSet::from_iter);
    let netrom = (any::<station::Id>(), prop::option::of(node_alias()), addresses)
        .prop_map(|(id, alias, addresses)| netrom::wire::Node { id, alias, addresses });
    let far_ends = few(any_far_end())
        .prop_map(|listed| listed.into_iter().map(|end| (end.prefix, end.options)).collect());
    let rose = (any::<station::Id>(), rose_address(), few(rose_address()), far_ends).prop_map(
        |(ax25, address, coverage, far_ends)| rose::wire::Node {
            ax25,
            address,
            coverage,
            far_ends,
        },
    );
    let neighbor = (any::<station::Id>(), port_name(), any::<bool>(), any::<bool>()).prop_map(
        |(id, port, passive, relaxed)| (id, flexnet::wire::Neighbor { port, passive, relaxed }),
    );
    let flexnet = (flexnet_addresses(), few(neighbor)).prop_map(|(addresses, neighbors)| {
        let others = neighbors.into_iter().filter(|(id, _)| !addresses.contains(*id));
        flexnet::wire::Node { addresses, neighbors: others.collect() }
    });
    let port = (port_name(), few(any::<station::Id>()), prop::option::of(any::<station::Id>()))
        .prop_map(|(port, digipeat, address)| PortIdentity { port, digipeat, address });
    (
        prop::option::of(netrom),
        prop::option::of(rose),
        prop::option::of(flexnet),
        prop::option::of(ham_address()),
        few(port),
    )
        .prop_map(|(netrom, rose, flexnet, arngll, ports)| Identity {
            netrom,
            rose,
            flexnet,
            arngll,
            ports,
        })
}

pub(super) fn any_configure() -> impl Strategy<Value = Configure> {
    (identity(), any::<Option<u64>>())
        .prop_map(|(identity, expected_generation)| Configure { identity, expected_generation })
}

pub(super) fn any_configuration() -> impl Strategy<Value = Configuration> {
    (any::<u64>(), identity())
        .prop_map(|(generation, identity)| Configuration { generation, identity })
}

fn some_of<T: IntoEnumIterator + Clone + Ord + std::fmt::Debug + 'static>()
-> impl Strategy<Value = BTreeSet<T>> {
    prop::collection::btree_set(one_of::<T>(), 0..=T::iter().count())
}

pub(super) fn any_neighbor() -> impl Strategy<Value = Neighbor> {
    let limit = prop::option::of(length()).prop_map(|limit| {
        let negative_limit = limit.and_then(NegativeLimit::after).unwrap_or(NegativeLimit::NONE);
        Inp3Settings { negative_limit }
    });
    let settings = (any::<Option<std::num::NonZeroU8>>(), prop::option::of(limit));
    let settings = settings.prop_map(|(quality, inp3)| {
        let quality = quality.and_then(|worth| Quality::new(worth.get()));
        netrom::wire::NeighborSettings { quality, inp3 }
    });
    let options = (some_of(), some_of(), any::<[bool; 3]>()).prop_map(
        |(link, call, [no_diagnostics, dce_when_restarts_cross, calls_survive_link_reset])| {
            NeighborOptions {
                link,
                call,
                no_diagnostics,
                dce_when_restarts_cross,
                calls_survive_link_reset,
            }
        },
    );
    (
        port_name(),
        any::<station::Id>(),
        via(),
        prop::option::of(mode()),
        prop::option::of(settings),
        prop::option::of(max_calls()),
        options,
    )
        .prop_map(|(port, address, via, mode, netrom, max_calls, options)| Neighbor {
            port,
            address,
            via,
            mode,
            netrom,
            max_calls,
            options,
        })
}

pub(super) fn any_neighbor_remove() -> impl Strategy<Value = NeighborRemove> {
    (port_name(), any::<station::Id>()).prop_map(|(port, address)| NeighborRemove { port, address })
}

pub(super) fn any_neighbor_status() -> impl Strategy<Value = NeighborStatus> {
    let conditions = (length(), any::<(u64, u64, u64)>(), -120.0f32..40.0, -20.0f32..60.0)
        .prop_map(|(over, (frames, corrected, retransmissions), level, snr_db)| Conditions {
            over,
            frames,
            level,
            snr_db,
            corrected,
            retransmissions,
        });
    (
        any_neighbor(),
        any::<(bool, u64, u64, u64, u64, Option<u8>)>(),
        prop::option::of(mode()),
        prop::option::of(at()),
        prop::option::of(conditions),
        prop::option::of(rose_neighbor_state()),
        prop::option::of(one_of::<ax25::wire::Opening>()),
    )
        .prop_map(|(neighbor, counts, heard_in, last_heard, conditions, rose, opening)| {
            NeighborStatus {
                neighbor,
                configured: counts.0,
                heard_in,
                last_heard,
                frames_sent: counts.1,
                frames_received: counts.2,
                bytes_sent: counts.3,
                bytes_received: counts.4,
                conditions,
                quality: counts.5,
                rose,
                opening,
            }
        })
}

fn rose_neighbor_state() -> impl Strategy<Value = rose::wire::NeighborState> {
    (
        any::<(bool, u32)>(),
        one_of::<rose::wire::Role>(),
        prop::option::of(length()),
        prop::option::of(length()),
    )
        .prop_map(|((restarted, calls), role, restart_again_in, out_of_order_for)| {
            rose::wire::NeighborState { restarted, role, restart_again_in, out_of_order_for, calls }
        })
}

fn rose_route() -> impl Strategy<Value = rose::wire::Route> {
    (rose_address(), bounded(), any::<station::Id>(), port_name()).prop_map(
        |(prefix, digits, neighbor, port)| rose::wire::Route { prefix, digits, neighbor, port },
    )
}

fn rose_named_node() -> impl Strategy<Value = rose::wire::NamedNode> {
    (any::<station::Id>(), rose_address())
        .prop_map(|(ax25, address)| rose::wire::NamedNode { ax25, address })
}

pub(super) fn any_far_end() -> impl Strategy<Value = rose::wire::FarEnd> {
    (rose_address(), 0u32..=10, some_of()).prop_map(|(address, digits, options)| {
        rose::wire::FarEnd { prefix: address.prefix(digits), options }
    })
}

pub(super) fn any_route_add() -> impl Strategy<Value = RouteAdd> {
    prop_oneof![
        rose_route().prop_map(RouteAdd::Rose),
        rose_named_node().prop_map(RouteAdd::RoseNode)
    ]
}

pub(super) fn any_route_remove() -> impl Strategy<Value = RouteRemove> {
    prop_oneof![
        any::<station::Id>().prop_map(RouteRemove::Forget),
        rose_route().prop_map(RouteRemove::Rose),
        rose_named_node().prop_map(RouteRemove::RoseNode)
    ]
}

pub(super) fn any_routes() -> impl Strategy<Value = Routes> {
    let obsolescence = prop_oneof![
        Just(Obsolescence::Locked),
        any::<std::num::NonZeroU8>().prop_map(Obsolescence::Count),
    ];
    let word = prop_oneof![
        obsolescence.prop_map(|obsolescence| Word::Netrom { obsolescence }),
        (any::<u8>(), length()).prop_map(|(hops, rtt)| Word::Inp3 { hops, rtt }),
    ];
    let destination =
        (
            any::<station::Id>(),
            prop::collection::vec(node_alias(), 0..4),
            any::<station::Id>(),
            quality(),
            word,
            port_name(),
        )
            .prop_map(|(station, aliases, neighbor, quality, word, port)| {
                routing::Destination { station, aliases, neighbor, quality, word, port }
            });
    let loopback = prop_oneof![
        Ax25::name().prop_map(Loopback::Ax25),
        Netrom::name().prop_map(Loopback::Netrom),
        Rose::name().prop_map(Loopback::Rose),
    ];
    let flexnet = (
        flexnet_addresses(),
        any::<std::num::NonZeroU32>(),
        any::<station::Id>(),
        port_name(),
        any::<bool>(),
    );
    let flexnet = flexnet.prop_map(|(addresses, cost, neighbor, port, held_down)| {
        flexnet::wire::Destination { addresses, cost, neighbor, port, held_down }
    });
    (few(destination), few(rose_route()), few(rose_named_node()), few(flexnet), few(loopback))
        .prop_map(|(destinations, rose, rose_nodes, flexnet, loopback)| Routes {
            destinations,
            rose,
            rose_nodes,
            flexnet,
            loopback,
        })
}

pub(super) fn any_info() -> impl Strategy<Value = Info> {
    (
        any::<[u8; 16]>(),
        "[ -~]{0,20}",
        offered(),
        offered(),
        offered(),
        any::<(bool, u32, u32)>(),
        (length(), length()),
        any::<(bool, bool, bool)>(),
    )
        .prop_map(|(instance, software, ax25, netrom, rose, figures, times, steps)| Info {
            instance: Instance(instance),
            software,
            ax25,
            netrom,
            rose,
            arngll: figures.0,
            max_queued: figures.1,
            stream_window: figures.2,
            keepalive: times.0,
            brought_up: BroughtUp { serves_clients: steps.0, ports_started: steps.1 },
            flexnet: steps.2,
            disconnect_within: times.1,
        })
}

pub(super) fn any_objects() -> impl Strategy<Value = Objects> {
    let relay = (any::<u64>(), prop::option::of(opaque()), arngll_name()).prop_map(
        |(number, endpoint, name)| arngll::wire::EndpointStatus {
            number,
            endpoint: endpoint.map(Endpoint::new),
            name,
        },
    );
    (
        protocol_objects(),
        protocol_objects(),
        protocol_objects(),
        few(relay),
        any::<(u64, u64)>(),
        few(switched_call()),
        few(neighbor_link()),
    )
        .prop_map(|(ax25, netrom, rose, arngll, (count, bytes), switched, neighbor_links)| {
            Objects {
                ax25,
                netrom,
                rose,
                arngll,
                text_on_layer3_links: ax25::wire::Discarded { count, bytes },
                switched,
                neighbor_links,
            }
        })
}

fn neighbor_link() -> impl Strategy<Value = ax25::wire::NeighborLink> {
    let ends = (any::<station::Id>(), port_name(), any::<station::Id>(), via());
    let round_trip = prop::option::of(any::<u32>().prop_map(|ms| Duration::from_millis(ms.into())));
    let sequence = any::<(u8, u8, u8)>();
    let call = prop::option::of(<Ax25 as Sample>::call());
    (ends, prop::option::of(effective()), round_trip, sequence, call).prop_map(
        |(ends, effective, round_trip, (send, receive, acknowledged), call)| {
            let (neighbor, port, local, via) = ends;
            ax25::wire::NeighborLink {
                neighbor,
                port,
                local,
                via,
                effective,
                round_trip,
                sequence: SequenceNumbers { send, receive, acknowledged },
                call,
            }
        },
    )
}

fn switched_call() -> impl Strategy<Value = rose::wire::SwitchedCall> {
    let sides = prop_oneof![
        switched_side().prop_map(|calling| (Some(calling), None)),
        switched_side().prop_map(|called| (None, Some(called))),
        (switched_side(), switched_side())
            .prop_map(|(calling, called)| (Some(calling), Some(called))),
    ];
    (sides, at()).prop_map(|((calling, called), since)| rose::wire::SwitchedCall {
        calling,
        called,
        since,
    })
}

fn switched_side() -> impl Strategy<Value = rose::wire::SwitchedSide> {
    (any::<station::Id>(), port_name(), lci(), rose_party()).prop_map(
        |(neighbor, port, lci, station)| rose::wire::SwitchedSide { neighbor, port, lci, station },
    )
}

fn lci() -> impl Strategy<Value = Lci> {
    (0u16..=0x0FFF).prop_map(|lci| Lci::try_from(lci).expect("twelve bits"))
}
