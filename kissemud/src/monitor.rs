// SPDX-License-Identifier: ISC

use urf::types::station;
use urf_protocol::ax25::{ControlField, Modulus, UnnumberedKind};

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
    #[error("{0} digipeaters and {1} repeated bits")]
    Uneven(usize, usize),
    #[error("{0}")]
    Station(#[from] station::WireError),
    #[error("{0}")]
    Control(#[from] urf_protocol::wire::WireError),
    #[error("PID {0} is not a byte")]
    Pid(u32),
}

fn modulus_of(wire: i32) -> Modulus {
    match packet_api::Modulus::try_from(wire) {
        Ok(packet_api::Modulus::Mod128) => Modulus::Mod128,
        Ok(packet_api::Modulus::Mod8 | packet_api::Modulus::Unspecified) | Err(_) => Modulus::Mod8,
    }
}

fn station_of(
    station: Option<&packet_api::Station>,
    which: &'static str,
) -> Result<station::Id, Unread> {
    Ok(station::Id::try_from(station.ok_or(Unread::NoStation(which))?)?)
}

type Addresses = (station::Id, station::Id, Vec<(station::Id, bool)>);

fn addresses(heard: &packet_api::MonitoredFrame) -> Result<Addresses, Unread> {
    if heard.via.len() != heard.via_repeated.len() {
        return Err(Unread::Uneven(heard.via.len(), heard.via_repeated.len()));
    }
    let via = heard
        .via
        .iter()
        .zip(&heard.via_repeated)
        .map(|(hop, &repeated)| Ok((station::Id::try_from(hop)?, repeated)))
        .collect::<Result<_, Unread>>()?;
    Ok((
        station_of(heard.src.as_ref(), "source")?,
        station_of(heard.dst.as_ref(), "destination")?,
        via,
    ))
}

fn body(heard: &packet_api::MonitoredFrame) -> Result<(ControlField, Option<u8>), Unread> {
    let control = heard.control.as_ref().ok_or(Unread::NoControl)?;
    let control = urf_protocol::wire::control(control, modulus_of(heard.modulus))?;
    let pid = heard.pid.map(|pid| u8::try_from(pid).map_err(|_| Unread::Pid(pid))).transpose()?;
    Ok((control, pid))
}

impl Frame {
    pub(crate) fn heard(heard: &packet_api::MonitoredFrame) -> Result<Self, Unread> {
        let (src, dst, via) = addresses(heard)?;
        let (control, pid) = body(heard)?;
        Ok(Self { src, dst, via, control, pid, info: heard.info.clone() })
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
    use urf_protocol::ax25::{Modulus, Pid, Poll, PollFinal, Seq};

    pub(crate) fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    fn decoded(
        src: &str,
        dst: &str,
        via: &[(&str, bool)],
        control: ControlField,
        pid: Option<Pid>,
        info: &[u8],
    ) -> packet_api::MonitoredFrame {
        packet_api::MonitoredFrame {
            src: Some(packet_api::Station::from(id(src))),
            dst: Some(packet_api::Station::from(id(dst))),
            via: via.iter().map(|&(call, _)| packet_api::Station::from(id(call))).collect(),
            via_repeated: via.iter().map(|&(_, repeated)| repeated).collect(),
            control: Some(control.into()),
            pid: pid.map(|pid| u32::from(pid.to_byte())),
            info: info.to_vec(),
            ..Default::default()
        }
    }

    pub(crate) fn ui(
        src: &str,
        dst: &str,
        via: &[(&str, bool)],
        info: &[u8],
    ) -> packet_api::MonitoredFrame {
        let control =
            ControlField::U { kind: UnnumberedKind::Ui, poll_final: PollFinal::Poll(Poll::NoPoll) };
        decoded(src, dst, via, control, Some(Pid::NoLayer3), info)
    }

    pub(crate) fn heard(frame: packet_api::MonitoredFrame) -> Frame {
        Frame::heard(&frame).unwrap()
    }

    pub(crate) fn i(
        src: &str,
        dst: &str,
        ns: u8,
        nr: u8,
        info: &[u8],
    ) -> packet_api::MonitoredFrame {
        i_under(packet_api::Modulus::Mod8, src, dst, ns, nr, info)
    }

    pub(crate) fn i_under(
        wire: packet_api::Modulus,
        src: &str,
        dst: &str,
        ns: u8,
        nr: u8,
        info: &[u8],
    ) -> packet_api::MonitoredFrame {
        let modulus = modulus_of(wire as i32);
        let seq = |n| Seq::new(n, modulus).unwrap();
        let control = ControlField::I { ns: seq(ns), nr: seq(nr), poll: Poll::NoPoll };
        let mut frame = decoded(src, dst, &[], control, Some(Pid::NoLayer3), info);
        frame.modulus = wire as i32;
        frame
    }

    pub(crate) fn sabm(src: &str, dst: &str) -> packet_api::MonitoredFrame {
        let control =
            ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) };
        decoded(src, dst, &[], control, None, &[])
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
        let mut arngll = ui("W1AW", "APRS", &[], b"hi");
        arngll.control = None;
        assert_eq!(
            Frame::heard(&arngll).unwrap_err().to_string(),
            "a frame with no AX.25 control field"
        );
        let mut unaddressed = ui("W1AW", "APRS", &[], b"hi");
        unaddressed.src = None;
        assert_eq!(Frame::heard(&unaddressed).unwrap_err().to_string(), "a frame with no source");
        let mut uneven = ui("W1AW", "APRS", &[("RELAY", true)], b"hi");
        uneven.via_repeated.clear();
        assert_eq!(
            Frame::heard(&uneven).unwrap_err().to_string(),
            "1 digipeaters and 0 repeated bits"
        );
    }

    #[test]
    fn a_frame_is_numbered_under_the_modulus_the_engine_says_and_under_8_where_it_does_not_say() {
        let frame =
            heard(i_under(packet_api::Modulus::Mod128, "KZ2X", "W1AW", 100, 5, b"good morning"));
        let seq = |n| Seq::new(n, Modulus::Mod128).unwrap();
        assert_eq!(frame.control, ControlField::I { ns: seq(100), nr: seq(5), poll: Poll::NoPoll });
        assert_eq!((frame.pid, frame.info.as_slice()), (Some(0xF0), &b"good morning"[..]));

        let mut unsaid = i("KZ2X", "W1AW", 2, 5, b"good morning");
        unsaid.modulus = packet_api::Modulus::Unspecified as i32;
        let seq = |n| Seq::new(n, Modulus::Mod8).unwrap();
        assert_eq!(
            heard(unsaid).control,
            ControlField::I { ns: seq(2), nr: seq(5), poll: Poll::NoPoll }
        );
    }
}
