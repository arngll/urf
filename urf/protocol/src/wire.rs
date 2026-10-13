// SPDX-License-Identifier: ISC

use packet_api::ax25_control::Frame;

use crate::ax25::{
    ControlField, Final, Modulus, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum WireError {
    #[error("a control field with no frame")]
    Empty,
    #[error("sequence number {0} is out of range for the modulus")]
    Seq(u32),
    #[error("{0} is not a supervisory kind")]
    SupervisoryKind(i32),
    #[error("{0} is not an unnumbered kind")]
    UnnumberedKind(i32),
    #[error("{0} is not a poll or final bit")]
    PollFinal(i32),
}

impl From<ControlField> for packet_api::Ax25Control {
    fn from(field: ControlField) -> Self {
        let frame = match field {
            ControlField::I { ns, nr, poll } => {
                Frame::Information(packet_api::InformationControl {
                    ns: u32::from(ns.value()),
                    nr: u32::from(nr.value()),
                    poll: poll.is_set(),
                })
            }
            ControlField::S { kind, nr, poll_final } => {
                Frame::Supervisory(packet_api::SupervisoryControl {
                    kind: supervisory_kind(kind) as i32,
                    nr: u32::from(nr.value()),
                    poll_final: wire_poll_final(poll_final) as i32,
                })
            }
            ControlField::U { kind, poll_final } => {
                Frame::Unnumbered(packet_api::UnnumberedControl {
                    kind: unnumbered_kind(kind) as i32,
                    poll_final: wire_poll_final(poll_final) as i32,
                })
            }
        };
        Self { frame: Some(frame) }
    }
}

pub fn control(
    control: &packet_api::Ax25Control,
    modulus: Modulus,
) -> Result<ControlField, WireError> {
    match control.frame.as_ref().ok_or(WireError::Empty)? {
        Frame::Information(i) => information(i, modulus),
        Frame::Supervisory(s) => supervisory(s, modulus),
        Frame::Unnumbered(u) => Ok(ControlField::U {
            kind: unnumbered_kind_of(u.kind)?,
            poll_final: poll_final_of(u.poll_final)?,
        }),
    }
}

fn seq(n: u32, modulus: Modulus) -> Result<Seq, WireError> {
    u8::try_from(n).ok().and_then(|n| Seq::new(n, modulus)).ok_or(WireError::Seq(n))
}

fn information(
    i: &packet_api::InformationControl,
    modulus: Modulus,
) -> Result<ControlField, WireError> {
    Ok(ControlField::I {
        ns: seq(i.ns, modulus)?,
        nr: seq(i.nr, modulus)?,
        poll: if i.poll { Poll::Poll } else { Poll::NoPoll },
    })
}

fn supervisory(
    s: &packet_api::SupervisoryControl,
    modulus: Modulus,
) -> Result<ControlField, WireError> {
    Ok(ControlField::S {
        kind: supervisory_kind_of(s.kind)?,
        nr: seq(s.nr, modulus)?,
        poll_final: poll_final_of(s.poll_final)?,
    })
}

const fn supervisory_kind(kind: SupervisoryKind) -> packet_api::SupervisoryKind {
    match kind {
        SupervisoryKind::Rr => packet_api::SupervisoryKind::Rr,
        SupervisoryKind::Rnr => packet_api::SupervisoryKind::Rnr,
        SupervisoryKind::Rej => packet_api::SupervisoryKind::Rej,
        SupervisoryKind::Srej => packet_api::SupervisoryKind::Srej,
    }
}

fn supervisory_kind_of(kind: i32) -> Result<SupervisoryKind, WireError> {
    match packet_api::SupervisoryKind::try_from(kind) {
        Ok(packet_api::SupervisoryKind::Rr) => Ok(SupervisoryKind::Rr),
        Ok(packet_api::SupervisoryKind::Rnr) => Ok(SupervisoryKind::Rnr),
        Ok(packet_api::SupervisoryKind::Rej) => Ok(SupervisoryKind::Rej),
        Ok(packet_api::SupervisoryKind::Srej) => Ok(SupervisoryKind::Srej),
        Ok(packet_api::SupervisoryKind::Unspecified) | Err(_) => {
            Err(WireError::SupervisoryKind(kind))
        }
    }
}

const fn unnumbered_kind(kind: UnnumberedKind) -> packet_api::UnnumberedKind {
    match kind {
        UnnumberedKind::Sabm => packet_api::UnnumberedKind::Sabm,
        UnnumberedKind::Sabme => packet_api::UnnumberedKind::Sabme,
        UnnumberedKind::Disc => packet_api::UnnumberedKind::Disc,
        UnnumberedKind::Dm => packet_api::UnnumberedKind::Dm,
        UnnumberedKind::Ua => packet_api::UnnumberedKind::Ua,
        UnnumberedKind::Frmr => packet_api::UnnumberedKind::Frmr,
        UnnumberedKind::Ui => packet_api::UnnumberedKind::Ui,
        UnnumberedKind::Xid => packet_api::UnnumberedKind::Xid,
        UnnumberedKind::Test => packet_api::UnnumberedKind::Test,
    }
}

fn unnumbered_kind_of(kind: i32) -> Result<UnnumberedKind, WireError> {
    match packet_api::UnnumberedKind::try_from(kind) {
        Ok(packet_api::UnnumberedKind::Sabm) => Ok(UnnumberedKind::Sabm),
        Ok(packet_api::UnnumberedKind::Sabme) => Ok(UnnumberedKind::Sabme),
        Ok(packet_api::UnnumberedKind::Disc) => Ok(UnnumberedKind::Disc),
        Ok(packet_api::UnnumberedKind::Dm) => Ok(UnnumberedKind::Dm),
        Ok(packet_api::UnnumberedKind::Ua) => Ok(UnnumberedKind::Ua),
        Ok(packet_api::UnnumberedKind::Frmr) => Ok(UnnumberedKind::Frmr),
        Ok(packet_api::UnnumberedKind::Ui) => Ok(UnnumberedKind::Ui),
        Ok(packet_api::UnnumberedKind::Xid) => Ok(UnnumberedKind::Xid),
        Ok(packet_api::UnnumberedKind::Test) => Ok(UnnumberedKind::Test),
        Ok(packet_api::UnnumberedKind::Unspecified) | Err(_) => {
            Err(WireError::UnnumberedKind(kind))
        }
    }
}

const fn wire_poll_final(poll_final: PollFinal) -> packet_api::PollFinal {
    match poll_final {
        PollFinal::Poll(Poll::Poll) => packet_api::PollFinal::Poll,
        PollFinal::Poll(Poll::NoPoll) => packet_api::PollFinal::NoPoll,
        PollFinal::Final(Final::Final) => packet_api::PollFinal::Final,
        PollFinal::Final(Final::NotFinal) => packet_api::PollFinal::NotFinal,
    }
}

fn poll_final_of(poll_final: i32) -> Result<PollFinal, WireError> {
    match packet_api::PollFinal::try_from(poll_final) {
        Ok(packet_api::PollFinal::Poll) => Ok(PollFinal::Poll(Poll::Poll)),
        Ok(packet_api::PollFinal::NoPoll) => Ok(PollFinal::Poll(Poll::NoPoll)),
        Ok(packet_api::PollFinal::Final) => Ok(PollFinal::Final(Final::Final)),
        Ok(packet_api::PollFinal::NotFinal) => Ok(PollFinal::Final(Final::NotFinal)),
        Ok(packet_api::PollFinal::Unspecified) | Err(_) => Err(WireError::PollFinal(poll_final)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(n: u8, modulus: Modulus) -> Seq {
        Seq::new(n, modulus).unwrap()
    }

    fn crosses(field: ControlField, modulus: Modulus) {
        let wire = packet_api::Ax25Control::from(field);
        assert_eq!(control(&wire, modulus), Ok(field));
    }

    #[test]
    fn an_information_frame_crosses_as_its_numbers_and_poll() {
        let field = ControlField::I {
            ns: number(100, Modulus::Mod128),
            nr: number(5, Modulus::Mod128),
            poll: Poll::NoPoll,
        };
        assert_eq!(
            packet_api::Ax25Control::from(field),
            packet_api::Ax25Control {
                frame: Some(packet_api::ax25_control::Frame::Information(
                    packet_api::InformationControl { ns: 100, nr: 5, poll: false }
                )),
            }
        );
        crosses(field, Modulus::Mod128);
        crosses(
            ControlField::I {
                ns: number(7, Modulus::Mod8),
                nr: number(0, Modulus::Mod8),
                poll: Poll::Poll,
            },
            Modulus::Mod8,
        );
    }

    #[test]
    fn a_supervisory_frame_crosses_as_its_kind_number_and_poll_or_final() {
        let field = ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: number(3, Modulus::Mod8),
            poll_final: PollFinal::Final(Final::Final),
        };
        assert_eq!(
            packet_api::Ax25Control::from(field),
            packet_api::Ax25Control {
                frame: Some(packet_api::ax25_control::Frame::Supervisory(
                    packet_api::SupervisoryControl {
                        kind: packet_api::SupervisoryKind::Rej as i32,
                        nr: 3,
                        poll_final: packet_api::PollFinal::Final as i32,
                    }
                )),
            }
        );
        for kind in
            [SupervisoryKind::Rr, SupervisoryKind::Rnr, SupervisoryKind::Rej, SupervisoryKind::Srej]
        {
            for poll_final in [
                PollFinal::Poll(Poll::Poll),
                PollFinal::Poll(Poll::NoPoll),
                PollFinal::Final(Final::Final),
                PollFinal::Final(Final::NotFinal),
            ] {
                crosses(
                    ControlField::S { kind, nr: number(127, Modulus::Mod128), poll_final },
                    Modulus::Mod128,
                );
            }
        }
    }

    #[test]
    fn an_unnumbered_frame_crosses_as_its_kind_and_poll_or_final() {
        let field =
            ControlField::U { kind: UnnumberedKind::Ui, poll_final: PollFinal::Poll(Poll::NoPoll) };
        assert_eq!(
            packet_api::Ax25Control::from(field),
            packet_api::Ax25Control {
                frame: Some(packet_api::ax25_control::Frame::Unnumbered(
                    packet_api::UnnumberedControl {
                        kind: packet_api::UnnumberedKind::Ui as i32,
                        poll_final: packet_api::PollFinal::NoPoll as i32,
                    }
                )),
            }
        );
        for kind in [
            UnnumberedKind::Sabm,
            UnnumberedKind::Sabme,
            UnnumberedKind::Disc,
            UnnumberedKind::Dm,
            UnnumberedKind::Ua,
            UnnumberedKind::Frmr,
            UnnumberedKind::Ui,
            UnnumberedKind::Xid,
            UnnumberedKind::Test,
        ] {
            crosses(
                ControlField::U { kind, poll_final: PollFinal::Final(Final::NotFinal) },
                Modulus::Mod8,
            );
        }
    }

    #[test]
    fn a_control_field_that_is_not_one_is_refused() {
        let information = |ns| packet_api::Ax25Control {
            frame: Some(packet_api::ax25_control::Frame::Information(
                packet_api::InformationControl { ns, nr: 0, poll: false },
            )),
        };
        assert_eq!(control(&information(8), Modulus::Mod8), Err(WireError::Seq(8)));
        assert_eq!(control(&information(128), Modulus::Mod128), Err(WireError::Seq(128)));
        assert_eq!(
            control(&packet_api::Ax25Control { frame: None }, Modulus::Mod8),
            Err(WireError::Empty)
        );
        let unnumbered = |kind, poll_final| packet_api::Ax25Control {
            frame: Some(packet_api::ax25_control::Frame::Unnumbered(
                packet_api::UnnumberedControl { kind, poll_final },
            )),
        };
        assert_eq!(
            control(&unnumbered(0, packet_api::PollFinal::Poll as i32), Modulus::Mod8),
            Err(WireError::UnnumberedKind(0))
        );
        assert_eq!(
            control(&unnumbered(packet_api::UnnumberedKind::Ua as i32, 0), Modulus::Mod8),
            Err(WireError::PollFinal(0))
        );
        let supervisory = packet_api::Ax25Control {
            frame: Some(packet_api::ax25_control::Frame::Supervisory(
                packet_api::SupervisoryControl {
                    kind: 9,
                    nr: 0,
                    poll_final: packet_api::PollFinal::Poll as i32,
                },
            )),
        };
        assert_eq!(control(&supervisory, Modulus::Mod8), Err(WireError::SupervisoryKind(9)));
    }
}
