// SPDX-License-Identifier: ISC

use bytes::Bytes;
use proptest::prelude::*;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use super::{Frame, Hop};
use crate::types::station;

pub fn any_control() -> impl Strategy<Value = ControlField> {
    let modulus = prop_oneof![Just(Modulus::Mod8), Just(Modulus::Mod128)];
    let poll_final = prop_oneof![
        Just(PollFinal::Poll(Poll::Poll)),
        Just(PollFinal::Poll(Poll::NoPoll)),
        Just(PollFinal::Final(Final::Final)),
        Just(PollFinal::Final(Final::NotFinal)),
    ];
    let supervisory = prop_oneof![
        Just(SupervisoryKind::Rr),
        Just(SupervisoryKind::Rnr),
        Just(SupervisoryKind::Rej),
        Just(SupervisoryKind::Srej),
    ];
    let unnumbered = prop_oneof![
        Just(UnnumberedKind::Sabm),
        Just(UnnumberedKind::Sabme),
        Just(UnnumberedKind::Disc),
        Just(UnnumberedKind::Dm),
        Just(UnnumberedKind::Ua),
        Just(UnnumberedKind::Frmr),
        Just(UnnumberedKind::Ui),
        Just(UnnumberedKind::Xid),
        Just(UnnumberedKind::Test),
    ];
    prop_oneof![
        (modulus.clone(), any::<u8>(), any::<u8>(), any::<bool>()).prop_map(|(m, ns, nr, poll)| {
            ControlField::I {
                ns: Seq::wrapping(ns, m),
                nr: Seq::wrapping(nr, m),
                poll: Poll::from_bit(poll),
            }
        }),
        (modulus, supervisory, any::<u8>(), poll_final.clone()).prop_map(
            |(m, kind, nr, poll_final)| {
                ControlField::S { kind, nr: Seq::wrapping(nr, m), poll_final }
            }
        ),
        (unnumbered, poll_final)
            .prop_map(|(kind, poll_final)| ControlField::U { kind, poll_final }),
    ]
}

pub fn any_frame() -> impl Strategy<Value = Frame> {
    (
        any::<station::Id>(),
        any::<station::Id>(),
        prop::collection::vec((any::<station::Id>(), any::<bool>()), 0..8),
        any_control(),
        prop::option::of(any::<u8>().prop_map(Pid::from)),
        prop::collection::vec(any::<u8>(), 0..64),
    )
        .prop_map(|(src, dst, via, control, pid, info)| Frame {
            src,
            dst,
            via: via.into_iter().map(|(id, repeated)| Hop { id, repeated }).collect(),
            control,
            pid,
            info: Bytes::from(info),
        })
}
