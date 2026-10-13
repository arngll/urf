// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax25::{
        ControlField, Final, Modulus, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
    };

    fn seq(n: u8, modulus: Modulus) -> Seq {
        Seq::new(n, modulus).unwrap()
    }

    fn crosses(field: ControlField, modulus: Modulus) {
        let wire = packet_api::Ax25Control::from(field);
        assert_eq!(control(&wire, modulus), Ok(field));
    }

    #[test]
    fn an_information_frame_crosses_as_its_numbers_and_poll() {
        let field = ControlField::I {
            ns: seq(100, Modulus::Mod128),
            nr: seq(5, Modulus::Mod128),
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
                ns: seq(7, Modulus::Mod8),
                nr: seq(0, Modulus::Mod8),
                poll: Poll::Poll,
            },
            Modulus::Mod8,
        );
    }

    #[test]
    fn a_supervisory_frame_crosses_as_its_kind_number_and_poll_or_final() {
        let field = ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: seq(3, Modulus::Mod8),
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
                    ControlField::S { kind, nr: seq(127, Modulus::Mod128), poll_final },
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
