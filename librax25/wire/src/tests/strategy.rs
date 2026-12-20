// SPDX-License-Identifier: ISC

use proptest::collection::vec;
use proptest::prelude::*;

use crate::{Family, Kind, Name, Reply, Request};

pub(crate) const CASES: u32 = 1024;

fn any_family() -> impl Strategy<Value = Family> {
    prop_oneof![Just(Family::Ax25), Just(Family::Netrom), Just(Family::Rose), Just(Family::Packet),]
}

fn any_kind() -> impl Strategy<Value = Kind> {
    prop_oneof![Just(Kind::Seqpacket), Just(Kind::Dgram), Just(Kind::Raw), Just(Kind::Packet),]
}

pub(crate) fn any_name() -> impl Strategy<Value = Name> {
    (any_family(), any_kind(), any::<u64>()).prop_map(|(family, kind, number)| Name {
        family,
        kind,
        number,
    })
}

fn bytes() -> impl Strategy<Value = &'static [u8]> {
    vec(any::<u8>(), 0..48).prop_map(|bytes| &*bytes.leak())
}

fn any_fixed_request() -> impl Strategy<Value = Request<'static>> {
    prop_oneof![
        any::<(i32, i32, i32)>().prop_map(|(domain, kind, protocol)| Request::Socket {
            domain,
            kind,
            protocol
        }),
        any::<u32>().prop_map(|count| Request::Filled { count }),
        any::<i32>().prop_map(|backlog| Request::Listen { backlog }),
        Just(Request::GetSockName),
        Just(Request::GetPeerName),
        any::<(i32, i32, u32)>().prop_map(|(level, name, length)| Request::GetSockOpt {
            level,
            name,
            length
        }),
        any::<i32>().prop_map(|how| Request::Shutdown { how }),
    ]
}

fn any_carrying_request() -> impl Strategy<Value = Request<'static>> {
    prop_oneof![
        bytes().prop_map(|address| Request::Bind { address }),
        (any::<bool>(), bytes())
            .prop_map(|(nonblocking, address)| Request::Connect { nonblocking, address }),
        (any::<(i32, i32)>(), bytes()).prop_map(|((level, name), value)| Request::SetSockOpt {
            level,
            name,
            value
        }),
        (any::<u64>(), bytes())
            .prop_map(|(request, argument)| Request::Ioctl { request, argument }),
        (any::<i32>(), bytes(), bytes()).prop_map(|(flags, address, payload)| Request::SendTo {
            flags,
            address,
            payload
        }),
        bytes().prop_map(|path| Request::Open { path }),
    ]
}

pub(crate) fn any_request() -> impl Strategy<Value = Request<'static>> {
    prop_oneof![any_fixed_request(), any_carrying_request()]
}

pub(crate) fn any_reply() -> impl Strategy<Value = Reply<'static>> {
    prop_oneof![
        (any::<i64>(), bytes()).prop_map(|(result, data)| Reply::Done { result, data }),
        any::<i32>().prop_map(|errno| Reply::Failed { errno }),
        Just(Reply::Fill),
    ]
}
