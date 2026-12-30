// SPDX-License-Identifier: ISC

use proptest::collection::vec;
use proptest::prelude::*;

use crate::{Call, Family, Kind, Monotonic, Name, Reply, Request};

pub(crate) const CASES: u32 = 1024;

fn any_family() -> impl Strategy<Value = Family> {
    prop_oneof![Just(Family::Ax25), Just(Family::Netrom), Just(Family::Rose), Just(Family::Packet),]
}

fn any_kind() -> impl Strategy<Value = Kind> {
    prop_oneof![
        Just(Kind::Seqpacket),
        Just(Kind::Stream),
        Just(Kind::Dgram),
        Just(Kind::Raw),
        Just(Kind::Packet),
    ]
}

pub(crate) fn any_name() -> impl Strategy<Value = Name> {
    (any_family(), any_kind(), any::<u64>()).prop_map(|(family, kind, cookie)| Name {
        family,
        kind,
        cookie,
    })
}

fn bytes() -> impl Strategy<Value = Vec<u8>> {
    vec(any::<u8>(), 0..48)
}

fn any_fixed_call() -> impl Strategy<Value = Call> {
    prop_oneof![
        any::<u32>().prop_map(|count| Call::Filled { count }),
        any::<i32>().prop_map(|backlog| Call::Listen { backlog }),
        Just(Call::GetSockName),
        Just(Call::GetPeerName),
        any::<(i32, i32, u32)>().prop_map(|(level, name, length)| Call::GetSockOpt {
            level,
            name,
            length
        }),
        any::<i32>().prop_map(|how| Call::Shutdown { how }),
        any::<i32>().prop_map(|errno| Call::SetError { errno }),
    ]
}

fn any_carrying_call() -> impl Strategy<Value = Call> {
    prop_oneof![
        bytes().prop_map(|address| Call::Bind { address }),
        (any::<bool>(), bytes())
            .prop_map(|(nonblocking, address)| Call::Connect { nonblocking, address }),
        (any::<(i32, i32)>(), bytes()).prop_map(|((level, name), value)| Call::SetSockOpt {
            level,
            name,
            value
        }),
        (any::<u64>(), bytes()).prop_map(|(request, argument)| Call::Ioctl { request, argument }),
        (any::<i32>(), bytes(), bytes()).prop_map(|(flags, address, payload)| Call::SendTo {
            flags,
            address,
            payload
        }),
    ]
}

pub(crate) fn any_request() -> impl Strategy<Value = Request> {
    prop_oneof![
        any::<(i32, i32, i32)>().prop_map(|(domain, kind, protocol)| Request::Socket {
            domain,
            kind,
            protocol
        }),
        bytes().prop_map(|path| Request::Open { path }),
        (any::<u64>(), bytes())
            .prop_map(|(request, argument)| Request::Interface { request, argument }),
        any::<(bool, u64)>().prop_map(|(peeked, nanoseconds)| Request::EmptyRead {
            peeked,
            entered: Monotonic { nanoseconds }
        }),
        Just(Request::GiveBack),
        any_fixed_call().prop_map(Request::Call),
        any_carrying_call().prop_map(Request::Call),
    ]
}

pub(crate) fn any_reply() -> impl Strategy<Value = Reply> {
    prop_oneof![
        (any::<i64>(), bytes()).prop_map(|(result, data)| Reply::Done { result, data }),
        any::<i32>().prop_map(|errno| Reply::Failed { errno }),
        Just(Reply::Fill),
    ]
}
