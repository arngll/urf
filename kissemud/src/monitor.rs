// SPDX-License-Identifier: ISC

use protocol::ax25;
use urf::types::station;
use urf_protocol::ax25::{ControlField, UnnumberedKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) src: station::Id,
    pub(crate) dst: station::Id,
    pub(crate) via: Vec<(station::Id, bool)>,
    pub(crate) control: ControlField,
    pub(crate) pid: Option<u8>,
    pub(crate) info: Vec<u8>,
}

impl Frame {
    pub(crate) fn heard(heard: &packet_api::MonitoredFrame) -> Result<Self, ax25::Error> {
        let modulus = match packet_api::Modulus::try_from(heard.modulus) {
            Ok(packet_api::Modulus::Mod128) => urf_protocol::ax25::Modulus::Mod128,
            Ok(packet_api::Modulus::Mod8 | packet_api::Modulus::Unspecified) | Err(_) => {
                urf_protocol::ax25::Modulus::Mod8
            }
        };
        let frame = ax25::Frame::parse_with_modulus(&heard.frame, modulus)?;
        Ok(Self {
            src: *frame.src_id(),
            dst: *frame.dst_id(),
            via: frame.path().hops().collect(),
            control: frame.control(),
            pid: frame.pid().map(urf_protocol::ax25::Pid::to_byte),
            info: frame.info().to_vec(),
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
    use urf_protocol::ax25::{Pid, Poll, Seq};

    pub(crate) fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    pub(crate) fn ui(src: &str, dst: &str, via: &[(&str, bool)], info: &[u8]) -> Vec<u8> {
        let hops: Vec<_> = via.iter().map(|&(call, repeated)| (id(call), repeated)).collect();
        let mut frame = ax25::Frame::ui(id(dst), id(src), &[], Pid::NoLayer3, info);
        frame.along(&hops);
        frame.encode().to_vec()
    }

    pub(crate) fn monitored(
        raw: Vec<u8>,
        modulus: packet_api::Modulus,
    ) -> packet_api::MonitoredFrame {
        packet_api::MonitoredFrame { frame: raw, modulus: modulus as i32, ..Default::default() }
    }

    pub(crate) fn heard(raw: Vec<u8>) -> Frame {
        Frame::heard(&monitored(raw, packet_api::Modulus::Unspecified)).unwrap()
    }

    pub(crate) fn i(src: &str, dst: &str, ns: u8, nr: u8, info: &[u8]) -> Vec<u8> {
        i_under(urf_protocol::ax25::Modulus::Mod8, src, dst, ns, nr, info)
    }

    pub(crate) fn i_under(
        modulus: urf_protocol::ax25::Modulus,
        src: &str,
        dst: &str,
        ns: u8,
        nr: u8,
        info: &[u8],
    ) -> Vec<u8> {
        let seq = |n| Seq::new(n, modulus).unwrap();
        ax25::Frame::command_i(
            id(dst),
            id(src),
            seq(ns),
            seq(nr),
            Poll::NoPoll,
            Pid::NoLayer3,
            info.to_vec().into(),
        )
        .encode()
        .to_vec()
    }

    pub(crate) fn sabm(src: &str, dst: &str) -> Vec<u8> {
        ax25::Frame::command_u(id(dst), id(src), UnnumberedKind::Sabm, Poll::Poll).encode().to_vec()
    }

    #[test]
    fn a_monitored_frame_is_decoded_from_its_bytes() {
        let frame = heard(ui("W1AW", "APRS", &[("RELAY", true), ("WIDE2-1", false)], b"hi"));
        assert_eq!(frame.src, id("W1AW"));
        assert_eq!(frame.dst, id("APRS"));
        assert_eq!(frame.via, [(id("RELAY"), true), (id("WIDE2-1"), false)]);
        assert!(matches!(frame.control, ControlField::U { kind: UnnumberedKind::Ui, .. }));
        assert_eq!(frame.pid, Some(0xF0));
        assert_eq!(frame.info, b"hi");
        let frame = heard(sabm("KZ2X", "W1AW"));
        assert_eq!((frame.pid, frame.info), (None, vec![]));
        assert!(Frame::heard(&monitored(b"\x01\x02".to_vec(), packet_api::Modulus::Mod8)).is_err());
    }

    #[test]
    fn a_frame_is_read_under_the_modulus_the_engine_says_and_under_8_where_it_does_not_say() {
        let raw =
            i_under(urf_protocol::ax25::Modulus::Mod128, "KZ2X", "W1AW", 100, 5, b"good morning");
        let frame = Frame::heard(&monitored(raw.clone(), packet_api::Modulus::Mod128)).unwrap();
        let seq = |n| Seq::new(n, urf_protocol::ax25::Modulus::Mod128).unwrap();
        assert_eq!(frame.control, ControlField::I { ns: seq(100), nr: seq(5), poll: Poll::NoPoll });
        assert_eq!((frame.pid, frame.info.as_slice()), (Some(0xF0), &b"good morning"[..]));

        let raw = i("KZ2X", "W1AW", 2, 5, b"good morning");
        for modulus in [packet_api::Modulus::Mod8, packet_api::Modulus::Unspecified] {
            let frame = Frame::heard(&monitored(raw.clone(), modulus)).unwrap();
            let seq = |n| Seq::new(n, urf_protocol::ax25::Modulus::Mod8).unwrap();
            assert_eq!(
                frame.control,
                ControlField::I { ns: seq(2), nr: seq(5), poll: Poll::NoPoll }
            );
            assert_eq!(frame.info, b"good morning");
        }
    }
}
