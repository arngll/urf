// SPDX-License-Identifier: ISC

use packet_api::v1;
use urf_protocol::ax25::{
    ControlField, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use crate::ax25::wire::{modulus, wire_modulus};
use crate::monitor::Frame;
use crate::packet::wire::{Malformed, each, octet, required, wires};

fn seq(field: &str, n: u32, modulus: Modulus) -> Result<Seq, Malformed> {
    u8::try_from(n).ok().and_then(|n| Seq::new(n, modulus)).ok_or_else(|| {
        Malformed::new(field, format!("{n} is not under modulus {}", modulus.value()))
    })
}

fn supervisory(kind: v1::ax25::supervisory::Kind) -> Result<SupervisoryKind, Malformed> {
    use v1::ax25::supervisory::Kind;
    Ok(match kind {
        Kind::Rr => SupervisoryKind::Rr,
        Kind::Rnr => SupervisoryKind::Rnr,
        Kind::Rej => SupervisoryKind::Rej,
        Kind::Srej => SupervisoryKind::Srej,
        Kind::Unspecified => return Err(Malformed::absent("control.s.kind")),
    })
}

fn wire_supervisory(kind: SupervisoryKind) -> v1::ax25::supervisory::Kind {
    use v1::ax25::supervisory::Kind;
    match kind {
        SupervisoryKind::Rr => Kind::Rr,
        SupervisoryKind::Rnr => Kind::Rnr,
        SupervisoryKind::Rej => Kind::Rej,
        SupervisoryKind::Srej => Kind::Srej,
    }
}

fn unnumbered(kind: v1::ax25::unnumbered::Kind) -> Result<UnnumberedKind, Malformed> {
    use v1::ax25::unnumbered::Kind;
    Ok(match kind {
        Kind::Sabm => UnnumberedKind::Sabm,
        Kind::Sabme => UnnumberedKind::Sabme,
        Kind::Disc => UnnumberedKind::Disc,
        Kind::Dm => UnnumberedKind::Dm,
        Kind::Ua => UnnumberedKind::Ua,
        Kind::Frmr => UnnumberedKind::Frmr,
        Kind::Ui => UnnumberedKind::Ui,
        Kind::Xid => UnnumberedKind::Xid,
        Kind::Test => UnnumberedKind::Test,
        Kind::Unspecified => return Err(Malformed::absent("control.u.kind")),
    })
}

fn wire_unnumbered(kind: UnnumberedKind) -> v1::ax25::unnumbered::Kind {
    use v1::ax25::unnumbered::Kind;
    match kind {
        UnnumberedKind::Sabm => Kind::Sabm,
        UnnumberedKind::Sabme => Kind::Sabme,
        UnnumberedKind::Disc => Kind::Disc,
        UnnumberedKind::Dm => Kind::Dm,
        UnnumberedKind::Ua => Kind::Ua,
        UnnumberedKind::Frmr => Kind::Frmr,
        UnnumberedKind::Ui => Kind::Ui,
        UnnumberedKind::Xid => Kind::Xid,
        UnnumberedKind::Test => Kind::Test,
    }
}

fn control(
    control: Option<v1::ax25::FrameControl>,
    command: bool,
    modulus: Result<Modulus, Malformed>,
) -> Result<ControlField, Malformed> {
    use v1::ax25::frame_control::Kind;
    Ok(match control.and_then(|c| c.kind).ok_or_else(|| Malformed::absent("control"))? {
        Kind::I(i) => {
            let modulus = modulus?;
            ControlField::I {
                ns: seq("control.i.ns", i.ns, modulus)?,
                nr: seq("control.i.nr", i.nr, modulus)?,
                poll: Poll::from_bit(i.poll),
            }
        }
        Kind::S(s) => ControlField::S {
            kind: supervisory(s.kind())?,
            nr: seq("control.s.nr", s.nr, modulus?)?,
            poll_final: PollFinal::from_bit(s.poll_final, command),
        },
        Kind::U(u) => ControlField::U {
            kind: unnumbered(u.kind())?,
            poll_final: PollFinal::from_bit(u.poll_final, command),
        },
    })
}

fn is_command(control: ControlField) -> bool {
    match control {
        ControlField::I { .. } => true,
        ControlField::S { poll_final, .. } | ControlField::U { poll_final, .. } => {
            matches!(poll_final, PollFinal::Poll(_))
        }
    }
}

fn has_pid(control: ControlField) -> bool {
    matches!(control, ControlField::I { .. } | ControlField::U { kind: UnnumberedKind::Ui, .. })
}

fn numbering(control: ControlField) -> Option<Modulus> {
    match control {
        ControlField::I { ns, .. } => Some(ns.modulus()),
        ControlField::S { nr, .. } => Some(nr.modulus()),
        ControlField::U { .. } => None,
    }
}

fn wire_control(control: ControlField) -> v1::ax25::FrameControl {
    use v1::ax25::frame_control::Kind;
    let kind = match control {
        ControlField::I { ns, nr, poll } => Kind::I(v1::ax25::Information {
            ns: u32::from(ns.value()),
            nr: u32::from(nr.value()),
            poll: poll.is_set(),
        }),
        ControlField::S { kind, nr, poll_final } => Kind::S(v1::ax25::Supervisory {
            kind: wire_supervisory(kind).into(),
            nr: u32::from(nr.value()),
            poll_final: poll_final.is_set(),
        }),
        ControlField::U { kind, poll_final } => Kind::U(v1::ax25::Unnumbered {
            kind: wire_unnumbered(kind).into(),
            poll_final: poll_final.is_set(),
        }),
    };
    v1::ax25::FrameControl { kind: Some(kind) }
}

fn frame(frame: v1::ax25::Frame, modulus: Result<Modulus, Malformed>) -> Result<Frame, Malformed> {
    Ok(Frame {
        src: required(frame.source, "source")?,
        dst: required(frame.destination, "destination")?,
        via: each(frame.via, "via")?,
        control: control(frame.control, frame.command, modulus)?,
        pid: frame.pid.map(|pid| octet("pid", pid)).transpose()?.map(Pid::from),
        info: frame.info,
    })
}

fn given_modulus(frame: &v1::ax25::Frame) -> Result<Modulus, Malformed> {
    modulus("modulus", frame.modulus.unwrap_or_default())
}

impl TryFrom<v1::ax25::Frame> for Frame {
    type Error = Malformed;

    fn try_from(raw: v1::ax25::Frame) -> Result<Self, Malformed> {
        let modulus = given_modulus(&raw);
        let command = raw.command;
        let frame = frame(raw, modulus)?;
        if has_pid(frame.control) && frame.pid.is_none() {
            return Err(Malformed::absent("pid"));
        }
        if !has_pid(frame.control) && frame.pid.is_some() {
            return Err(Malformed::new("pid", "only an I or UI frame has one"));
        }
        if command == is_command(frame.control) {
            Ok(frame)
        } else {
            Err(Malformed::new("command", "an I frame is a command"))
        }
    }
}

impl From<Frame> for v1::ax25::Frame {
    fn from(frame: Frame) -> Self {
        Self {
            destination: Some(frame.dst.into()),
            source: Some(frame.src.into()),
            via: wires(frame.via),
            command: is_command(frame.control),
            control: Some(wire_control(frame.control)),
            modulus: numbering(frame.control).map(wire_modulus),
            pid: frame.pid.map(|pid| u32::from(u8::from(pid))),
            info: frame.info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub frame: Frame,
    pub modulus_known: bool,
}

impl TryFrom<v1::ax25::Frame> for Seen {
    type Error = Malformed;

    fn try_from(seen: v1::ax25::Frame) -> Result<Self, Malformed> {
        let given = given_modulus(&seen);
        let modulus_known = given.is_ok();
        let frame = frame(seen, Ok(given.unwrap_or(Modulus::Mod8)))?;
        let numbered = numbering(frame.control).is_some();
        Ok(Self { frame, modulus_known: modulus_known && numbered })
    }
}

impl From<Seen> for v1::ax25::Frame {
    fn from(seen: Seen) -> Self {
        let frame = Self::from(seen.frame);
        Self { modulus: frame.modulus.filter(|_| seen.modulus_known), ..frame }
    }
}
