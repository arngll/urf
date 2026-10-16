// SPDX-License-Identifier: ISC

use std::num::NonZeroU16;

use packet_api::v1;
use tonic::Status;
use tonic_types::{ErrorDetails, StatusExt};
use urf::types::station;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Poll, PollFinal, SupervisoryKind, UnnumberedKind,
};

use crate::listener::{Address, Kind, Taken};

pub(crate) fn malformed(field: &str, why: &str) -> Status {
    let mut details = ErrorDetails::with_bad_request_violation(field, why);
    details.set_error_info("MALFORMED", super::DOMAIN, std::collections::HashMap::new());
    Status::with_error_details(tonic::Code::InvalidArgument, format!("{field}: {why}"), details)
}

pub(crate) fn station(
    address: Option<&v1::ax25::Address>,
    field: &str,
) -> Result<station::Id, Status> {
    let address = address.ok_or_else(|| malformed(field, "not set"))?;
    station::Id::try_from(address)
        .map_err(|e| malformed(&format!("{field}.{}", e.field()), &e.to_string()))
}

pub(crate) fn stations(
    addresses: &[v1::ax25::Address],
    field: &str,
) -> Result<Vec<station::Id>, Status> {
    addresses
        .iter()
        .enumerate()
        .map(|(at, a)| station(Some(a), &format!("{field}[{at}]")))
        .collect()
}

pub(crate) fn ax25(id: station::Id) -> v1::ax25::Address {
    v1::ax25::Address::from(id)
}

pub(crate) fn paclen(options: Option<&v1::ax25::Options>) -> Result<Option<NonZeroU16>, Status> {
    options
        .and_then(|o| o.paclen)
        .map(|n| {
            u16::try_from(n)
                .ok()
                .and_then(NonZeroU16::new)
                .ok_or_else(|| malformed("options.paclen", "not 1 to 65535"))
        })
        .transpose()
}

pub(crate) fn x121(
    address: Option<&v1::rose::Address>,
    field: &str,
) -> Result<urf::types::rose::Address, Status> {
    let address = address.ok_or_else(|| malformed(field, "not set"))?;
    urf::types::rose::Address::try_from(address)
        .map_err(|e| malformed(&format!("{field}.{}", e.field()), &e.to_string()))
}

pub(crate) fn rose(address: urf::types::rose::Address) -> v1::rose::Address {
    v1::rose::Address::from(address)
}

pub(crate) fn netrom(node: station::Id, user: Option<station::Id>) -> v1::netrom::Address {
    v1::netrom::Address { node: Some(ax25(node)), user: user.map(ax25) }
}

pub(crate) fn rose_placed(
    dst: urf::types::rose::Address,
    called: station::Id,
    here: urf::types::rose::Address,
    user: station::Id,
) -> v1::established::Protocol {
    v1::established::Protocol::Rose(v1::rose::Established {
        remote: Some(v1::rose::Station { address: Some(rose(dst)), callsign: Some(ax25(called)) }),
        local: Some(v1::rose::Station { address: Some(rose(here)), callsign: Some(ax25(user)) }),
        lci: 0,
    })
}

fn station_of(address: Address) -> Option<station::Id> {
    match address {
        Address::Station(id) => Some(id),
        _ => None,
    }
}

fn x121_of(address: Address) -> Option<urf::types::rose::Address> {
    match address {
        Address::X121(x) => Some(x),
        _ => None,
    }
}

pub(crate) fn caller(taken: &Taken, port: String) -> v1::Caller {
    let protocol = match taken.protocol {
        Kind::Ax25 => v1::caller::Protocol::Ax25(v1::ax25::Caller {
            remote: station_of(taken.remote).map(ax25),
            local: station_of(taken.local).map(ax25),
            via: Vec::new(),
            port,
            version: v1::ax25::Version::Unspecified.into(),
            on_layer3_link: taken.on_layer3_link,
        }),
        Kind::Netrom | Kind::Inp3 => v1::caller::Protocol::Netrom(v1::netrom::Caller {
            remote: station_of(taken.remote).map(|node| netrom(node, taken.user)),
            local: station_of(taken.local).map(ax25),
            window: 0,
        }),
        Kind::Rose => v1::caller::Protocol::Rose(v1::rose::Caller {
            remote: Some(v1::rose::Station {
                address: x121_of(taken.remote).map(rose),
                callsign: taken.user.map(ax25),
            }),
            local: Some(v1::rose::Station {
                address: x121_of(taken.local).map(rose),
                callsign: taken.called.map(ax25),
            }),
            via: Vec::new(),
        }),
    };
    v1::Caller { protocol: Some(protocol) }
}

pub(crate) fn established_inbound(number: u64, taken: &Taken, port: String) -> v1::Established {
    let protocol = match taken.protocol {
        Kind::Ax25 => v1::established::Protocol::Ax25(v1::ax25::Established {
            remote: station_of(taken.remote).map(ax25),
            local: station_of(taken.local).map(ax25),
            via: Vec::new(),
            port,
            effective: None,
        }),
        Kind::Netrom | Kind::Inp3 => v1::established::Protocol::Netrom(v1::netrom::Established {
            remote: station_of(taken.remote).map(|node| netrom(node, taken.user)),
            local: station_of(taken.local).map(|node| netrom(node, None)),
            window: 0,
        }),
        Kind::Rose => v1::established::Protocol::Rose(v1::rose::Established {
            remote: Some(v1::rose::Station {
                address: x121_of(taken.remote).map(rose),
                callsign: taken.user.map(ax25),
            }),
            local: Some(v1::rose::Station {
                address: x121_of(taken.local).map(rose),
                callsign: taken.called.map(ax25),
            }),
            lci: 0,
        }),
    };
    v1::Established { number, protocol: Some(protocol) }
}

fn poll(p: Poll) -> bool {
    p == Poll::Poll
}

fn poll_final(pf: PollFinal) -> bool {
    match pf {
        PollFinal::Poll(p) => poll(p),
        PollFinal::Final(f) => f == Final::Final,
    }
}

pub(crate) fn control(control: ControlField) -> v1::ax25::Control {
    use v1::ax25::control::Kind as K;
    let kind = match control {
        ControlField::I { ns, nr, poll: p } => K::I(v1::ax25::Information {
            ns: u32::from(ns.value()),
            nr: u32::from(nr.value()),
            poll: poll(p),
        }),
        ControlField::S { kind, nr, poll_final: pf } => {
            use v1::ax25::supervisory::Kind as S;
            let kind = match kind {
                SupervisoryKind::Rr => S::Rr,
                SupervisoryKind::Rnr => S::Rnr,
                SupervisoryKind::Rej => S::Rej,
                SupervisoryKind::Srej => S::Srej,
            };
            K::S(v1::ax25::Supervisory {
                kind: kind.into(),
                nr: u32::from(nr.value()),
                poll_final: poll_final(pf),
            })
        }
        ControlField::U { kind, poll_final: pf } => {
            use v1::ax25::unnumbered::Kind as U;
            let kind = match kind {
                UnnumberedKind::Sabm => U::Sabm,
                UnnumberedKind::Sabme => U::Sabme,
                UnnumberedKind::Disc => U::Disc,
                UnnumberedKind::Dm => U::Dm,
                UnnumberedKind::Ua => U::Ua,
                UnnumberedKind::Frmr => U::Frmr,
                UnnumberedKind::Ui => U::Ui,
                UnnumberedKind::Xid => U::Xid,
                UnnumberedKind::Test => U::Test,
            };
            K::U(v1::ax25::Unnumbered { kind: kind.into(), poll_final: poll_final(pf) })
        }
    };
    v1::ax25::Control { kind: Some(kind) }
}

pub(crate) fn modulus(modulus: Option<Modulus>) -> v1::ax25::Modulus {
    match modulus {
        None => v1::ax25::Modulus::Unspecified,
        Some(Modulus::Mod8) => v1::ax25::Modulus::Modulus8,
        Some(Modulus::Mod128) => v1::ax25::Modulus::Modulus128,
    }
}

pub(crate) fn timestamp(unix_ms: i64) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: unix_ms.div_euclid(1000),
        nanos: i32::try_from(unix_ms.rem_euclid(1000) * 1_000_000).unwrap_or(0),
    }
}
