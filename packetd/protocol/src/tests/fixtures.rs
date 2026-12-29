// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;
use std::time::Duration;

use bytes::Bytes;
use urf::ax25::codec::{Frame, Path, Unnumbered};
use urf::station;
use urf::station::testing::id;
use urf_protocol::ax25::{Final, Modulus, Pid, Poll, Seq, SupervisoryKind};

use crate::ax25::state::{DamaSlave, LinkContext, NegotiatedParams};

pub(crate) const SLAVE: DamaSlave = DamaSlave { master_silence: Duration::from_secs(180) };

pub(crate) fn local() -> station::Id {
    id("NJ7P")
}

pub(crate) fn remote() -> station::Id {
    id("N7LEM")
}

pub(crate) fn mod8(n: u8) -> Seq {
    Seq::new(n, Modulus::Mod8).unwrap()
}

pub(crate) fn link_context() -> LinkContext {
    LinkContext::new(
        local(),
        remote(),
        NegotiatedParams::v2_0_defaults(),
        NonZeroU32::new(1200).unwrap(),
    )
}

pub(crate) fn path(hops: &[(station::Id, bool)]) -> Path {
    let mut frame = Frame::ui(id("NJ7P"), id("N7LEM"), &[], Pid::NoLayer3, b"");
    frame.along(hops);
    frame.path().clone()
}

pub(crate) fn heard(via: &str) -> Path {
    let hops: Vec<_> = via
        .split(',')
        .filter(|hop| !hop.is_empty())
        .map(|hop| match hop.strip_suffix('*') {
            Some(hop) => (id(hop), true),
            None => (id(hop), false),
        })
        .collect();
    path(&hops)
}

pub(crate) fn shown(path: &Path) -> String {
    path.hops()
        .map(|(id, repeated)| format!("{id}{}", if repeated { "*" } else { "" }))
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) mod remote_to_local {
    use super::*;

    pub(crate) fn u_command(kind: Unnumbered, poll: Poll) -> Frame {
        Frame::command_u(local(), remote(), kind, poll)
    }

    pub(crate) fn u_response(kind: Unnumbered, f: Final) -> Frame {
        Frame::response_u(local(), remote(), kind, f)
    }

    pub(crate) fn s_command(kind: SupervisoryKind, nr: u8, poll: Poll) -> Frame {
        Frame::command_s(local(), remote(), kind, mod8(nr), poll)
    }

    pub(crate) fn s_response(kind: SupervisoryKind, nr: u8, f: Final) -> Frame {
        Frame::response_s(local(), remote(), kind, mod8(nr), f)
    }

    pub(crate) fn i_command(ns: u8, nr: u8, info: &'static [u8]) -> Frame {
        Frame::command_i(
            local(),
            remote(),
            mod8(ns),
            mod8(nr),
            Poll::NoPoll,
            Pid::NoLayer3,
            Bytes::from_static(info),
        )
    }
}

pub(crate) mod local_to_remote {
    use super::*;

    pub(crate) fn s_response(kind: SupervisoryKind, nr: u8, f: Final) -> Frame {
        Frame::response_s(remote(), local(), kind, mod8(nr), f)
    }
}
