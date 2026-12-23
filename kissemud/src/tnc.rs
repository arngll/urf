// SPDX-License-Identifier: ISC

use urf::types::station;

use crate::packetd::{self, Outstanding, Paclen};
use crate::path::Path;

/// Actions produced by a TNC's front end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// Send text to the PTY (back to the user/application).
    Output(Vec<u8>),
    /// Initiate a connection to a remote station.
    Connect {
        stream: u8,
        path: Path,
        user: station::Id,
    },
    /// Disconnect a stream.
    Disconnect {
        stream: u8,
    },
    /// Send data on a stream.
    SendData {
        stream: u8,
        data: Vec<u8>,
    },
    Outstanding {
        stream: u8,
    },
    Paclen(Paclen),
    Monitor(bool),
    Unproto {
        src: station::Id,
        path: Path,
        data: Vec<u8>,
    },
}

pub(crate) trait FrontEnd: Send + Sync {
    fn greeting(&self) -> Vec<Action>;
    fn process_input(&mut self, data: &[u8]) -> Vec<Action>;
    fn on_pause(&mut self) -> Vec<Action>;
    fn on_connected(&mut self, stream: u8) -> Vec<Action>;
    fn on_connect_failed(&mut self, stream: u8, failure: &packetd::Error) -> Vec<Action>;
    fn on_data_received(&mut self, stream: u8, data: &[u8]) -> Vec<Action>;
    fn on_outstanding(&mut self, stream: u8, outstanding: Outstanding) -> Vec<Action>;
    fn on_reset(&mut self, stream: u8) -> Vec<Action>;
    fn on_lost(&mut self, stream: u8) -> Vec<Action>;
    fn on_disconnected(&mut self, stream: u8) -> Vec<Action>;
    fn on_monitored(&mut self, frame: &urf::types::ax25::Frame) -> Vec<Action>;
    fn on_monitoring(&mut self) -> Vec<Action>;
    fn on_monitor_failed(&mut self, why: &str) -> Vec<Action>;
    fn on_unproto_sent(&mut self) -> Vec<Action>;
    fn on_unproto_failed(&mut self, why: &str) -> Vec<Action>;
}

#[cfg(test)]
pub(crate) mod fixtures {
    use bytes::Bytes;
    use urf::types::ax25::{Frame, Hop};
    use urf::types::station;
    use urf_protocol::ax25::{ControlField, Modulus, Pid, Poll, PollFinal, Seq, UnnumberedKind};

    pub(crate) fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    fn frame(src: &str, dst: &str, via: &[(&str, bool)], control: ControlField) -> Frame {
        Frame {
            src: id(src),
            dst: id(dst),
            via: via.iter().map(|&(call, repeated)| Hop { id: id(call), repeated }).collect(),
            control,
            pid: None,
            info: Bytes::new(),
        }
    }

    pub(crate) fn ui(src: &str, dst: &str, via: &[(&str, bool)], info: &[u8]) -> Frame {
        let control =
            ControlField::U { kind: UnnumberedKind::Ui, poll_final: PollFinal::Poll(Poll::NoPoll) };
        Frame {
            pid: Some(Pid::NoLayer3),
            info: Bytes::copy_from_slice(info),
            ..frame(src, dst, via, control)
        }
    }

    pub(crate) fn i(src: &str, dst: &str, ns: u8, nr: u8, info: &[u8]) -> Frame {
        let control = ControlField::I {
            ns: Seq::new(ns, Modulus::Mod8).unwrap(),
            nr: Seq::new(nr, Modulus::Mod8).unwrap(),
            poll: Poll::NoPoll,
        };
        Frame {
            pid: Some(Pid::NoLayer3),
            info: Bytes::copy_from_slice(info),
            ..frame(src, dst, &[], control)
        }
    }

    pub(crate) fn sabm(src: &str, dst: &str) -> Frame {
        let control =
            ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) };
        frame(src, dst, &[], control)
    }
}
