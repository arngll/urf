// SPDX-License-Identifier: ISC

use urf::types::station;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) src: station::Id,
    pub(crate) dst: station::Id,
    pub(crate) via: Vec<(station::Id, bool)>,
    pub(crate) control: ControlField,
    pub(crate) pid: Option<u8>,
    pub(crate) info: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Unread {
    #[error("a frame with no AX.25 control field")]
    NoControl,
    #[error("a frame with no {0}")]
    NoStation(&'static str),
    #[error("{0}")]
    Station(#[from] urf::packet::Malformed),
    #[error("sequence number {0} is out of range")]
    Sequence(u32),
    #[error("an AX.25 control field of no kind")]
    NoKind,
    #[error("PID {0} is not a byte")]
    Pid(u32),
}

use packet_api::v1::ax25 as wire;

fn modulus_of(modulus: i32) -> Modulus {
    match wire::Modulus::try_from(modulus) {
        Ok(wire::Modulus::Modulus128) => Modulus::Mod128,
        Ok(wire::Modulus::Modulus8 | wire::Modulus::Unspecified) | Err(_) => Modulus::Mod8,
    }
}

fn station_of(address: Option<&wire::Address>, which: &'static str) -> Result<station::Id, Unread> {
    Ok(station::Id::try_from(address.ok_or(Unread::NoStation(which))?)?)
}

fn seq(n: u32, modulus: Modulus) -> Result<Seq, Unread> {
    u8::try_from(n).ok().and_then(|n| Seq::new(n, modulus)).ok_or(Unread::Sequence(n))
}

fn poll_final(set: bool, command: bool) -> PollFinal {
    match (command, set) {
        (true, true) => PollFinal::Poll(Poll::Poll),
        (true, false) => PollFinal::Poll(Poll::NoPoll),
        (false, true) => PollFinal::Final(Final::Final),
        (false, false) => PollFinal::Final(Final::NotFinal),
    }
}

fn control_of(frame: &wire::Frame) -> Result<ControlField, Unread> {
    use wire::control::Kind;
    let modulus = modulus_of(frame.modulus);
    let control = frame.control.as_ref().and_then(|c| c.kind.as_ref()).ok_or(Unread::NoControl)?;
    Ok(match control {
        Kind::I(i) => ControlField::I {
            ns: seq(i.ns, modulus)?,
            nr: seq(i.nr, modulus)?,
            poll: if i.poll { Poll::Poll } else { Poll::NoPoll },
        },
        Kind::S(s) => ControlField::S {
            kind: match wire::supervisory::Kind::try_from(s.kind) {
                Ok(wire::supervisory::Kind::Rr) => SupervisoryKind::Rr,
                Ok(wire::supervisory::Kind::Rnr) => SupervisoryKind::Rnr,
                Ok(wire::supervisory::Kind::Rej) => SupervisoryKind::Rej,
                Ok(wire::supervisory::Kind::Srej) => SupervisoryKind::Srej,
                _ => return Err(Unread::NoKind),
            },
            nr: seq(s.nr, modulus)?,
            poll_final: poll_final(s.poll_final, frame.command),
        },
        Kind::U(u) => ControlField::U {
            kind: match wire::unnumbered::Kind::try_from(u.kind) {
                Ok(wire::unnumbered::Kind::Sabm) => UnnumberedKind::Sabm,
                Ok(wire::unnumbered::Kind::Sabme) => UnnumberedKind::Sabme,
                Ok(wire::unnumbered::Kind::Disc) => UnnumberedKind::Disc,
                Ok(wire::unnumbered::Kind::Dm) => UnnumberedKind::Dm,
                Ok(wire::unnumbered::Kind::Ua) => UnnumberedKind::Ua,
                Ok(wire::unnumbered::Kind::Frmr) => UnnumberedKind::Frmr,
                Ok(wire::unnumbered::Kind::Ui) => UnnumberedKind::Ui,
                Ok(wire::unnumbered::Kind::Xid) => UnnumberedKind::Xid,
                Ok(wire::unnumbered::Kind::Test) => UnnumberedKind::Test,
                _ => return Err(Unread::NoKind),
            },
            poll_final: poll_final(u.poll_final, frame.command),
        },
    })
}

impl Frame {
    pub(crate) fn heard(heard: &wire::Frame) -> Result<Self, Unread> {
        let via = heard
            .via
            .iter()
            .map(|hop| Ok((station_of(hop.address.as_ref(), "digipeater")?, hop.repeated)))
            .collect::<Result<_, Unread>>()?;
        let pid =
            heard.pid.map(|pid| u8::try_from(pid).map_err(|_| Unread::Pid(pid))).transpose()?;
        Ok(Self {
            src: station_of(heard.source.as_ref(), "source")?,
            dst: station_of(heard.destination.as_ref(), "destination")?,
            via,
            control: control_of(heard)?,
            pid,
            info: heard.info.clone(),
        })
    }

    pub(crate) fn carries_information(&self) -> bool {
        matches!(
            self.control,
            ControlField::I { .. } | ControlField::U { kind: UnnumberedKind::Ui, .. }
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    fn frame(src: &str, dst: &str, via: &[(&str, bool)], kind: wire::control::Kind) -> wire::Frame {
        wire::Frame {
            destination: Some(id(dst).into()),
            source: Some(id(src).into()),
            via: via
                .iter()
                .map(|&(call, repeated)| wire::Digipeater {
                    address: Some(id(call).into()),
                    repeated,
                })
                .collect(),
            command: true,
            control: Some(wire::Control { kind: Some(kind) }),
            modulus: wire::Modulus::Unspecified.into(),
            pid: None,
            info: Vec::new(),
        }
    }

    pub(crate) fn ui(src: &str, dst: &str, via: &[(&str, bool)], info: &[u8]) -> wire::Frame {
        let kind = wire::control::Kind::U(wire::Unnumbered {
            kind: wire::unnumbered::Kind::Ui.into(),
            poll_final: false,
        });
        wire::Frame { pid: Some(0xF0), info: info.to_vec(), ..frame(src, dst, via, kind) }
    }

    pub(crate) fn heard(frame: wire::Frame) -> Frame {
        Frame::heard(&frame).unwrap()
    }

    pub(crate) fn i(src: &str, dst: &str, ns: u8, nr: u8, info: &[u8]) -> wire::Frame {
        i_under(wire::Modulus::Modulus8, src, dst, ns, nr, info)
    }

    pub(crate) fn i_under(
        modulus: wire::Modulus,
        src: &str,
        dst: &str,
        ns: u8,
        nr: u8,
        info: &[u8],
    ) -> wire::Frame {
        let kind =
            wire::control::Kind::I(wire::Information { ns: ns.into(), nr: nr.into(), poll: false });
        wire::Frame {
            pid: Some(0xF0),
            info: info.to_vec(),
            modulus: modulus.into(),
            ..frame(src, dst, &[], kind)
        }
    }

    pub(crate) fn sabm(src: &str, dst: &str) -> wire::Frame {
        let kind = wire::control::Kind::U(wire::Unnumbered {
            kind: wire::unnumbered::Kind::Sabm.into(),
            poll_final: true,
        });
        frame(src, dst, &[], kind)
    }

    #[test]
    fn a_monitored_frame_is_what_the_engine_read_of_it() {
        let frame = heard(ui("W1AW", "APRS", &[("RELAY", true), ("WIDE2-1", false)], b"hi"));
        assert_eq!(frame.src, id("W1AW"));
        assert_eq!(frame.dst, id("APRS"));
        assert_eq!(frame.via, [(id("RELAY"), true), (id("WIDE2-1"), false)]);
        assert!(matches!(frame.control, ControlField::U { kind: UnnumberedKind::Ui, .. }));
        assert_eq!(frame.pid, Some(0xF0));
        assert_eq!(frame.info, b"hi");
        let frame = heard(sabm("KZ2X", "W1AW"));
        assert_eq!((frame.pid, frame.info), (None, vec![]));
    }

    #[test]
    fn a_frame_the_engine_did_not_read_as_ax25_is_not_monitored() {
        let mut uncontrolled = ui("W1AW", "APRS", &[], b"hi");
        uncontrolled.control = None;
        assert_eq!(
            Frame::heard(&uncontrolled).unwrap_err().to_string(),
            "a frame with no AX.25 control field"
        );
        let mut unaddressed = ui("W1AW", "APRS", &[], b"hi");
        unaddressed.source = None;
        assert_eq!(Frame::heard(&unaddressed).unwrap_err().to_string(), "a frame with no source");
    }

    #[test]
    fn a_frame_is_numbered_under_the_modulus_the_engine_says_and_under_8_where_it_does_not_say() {
        let frame =
            heard(i_under(wire::Modulus::Modulus128, "KZ2X", "W1AW", 100, 5, b"good morning"));
        let seq = |n| Seq::new(n, Modulus::Mod128).unwrap();
        assert_eq!(frame.control, ControlField::I { ns: seq(100), nr: seq(5), poll: Poll::NoPoll });
        let mut unsaid = i("KZ2X", "W1AW", 2, 5, b"good morning");
        unsaid.modulus = wire::Modulus::Unspecified.into();
        let seq = |n| Seq::new(n, Modulus::Mod8).unwrap();
        assert_eq!(
            heard(unsaid).control,
            ControlField::I { ns: seq(2), nr: seq(5), poll: Poll::NoPoll }
        );
    }
}
