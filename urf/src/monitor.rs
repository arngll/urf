// SPDX-License-Identifier: ISC

use std::fmt;

use bytes::Bytes;
use urf_protocol::ax25::{ControlField, Pid, UnnumberedKind};

use crate::monitor::layer3::Layer3;
use crate::station;

pub mod layer3;
#[cfg(feature = "full")]
mod log;
#[cfg(feature = "packet-api")]
mod text;
#[cfg(feature = "packet-api")]
pub mod wire;

#[cfg(feature = "full")]
pub use log::{
    MONITOR_BROADCAST_CAPACITY, MONITOR_LOG_CAPACITY, MonitorLog, Sink, spawn_monitor_log,
    subscribe,
};
#[cfg(feature = "packet-api")]
pub use text::DecodedFrame;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub src: station::Id,
    pub dst: station::Id,
    pub via: Vec<Hop>,
    pub control: ControlField,
    pub pid: Option<Pid>,
    pub info: Bytes,
}

impl Frame {
    pub fn carries_information(&self) -> bool {
        matches!(
            self.control,
            ControlField::I { .. } | ControlField::U { kind: UnnumberedKind::Ui, .. }
        )
    }

    pub fn layer3(&self) -> Option<Layer3> {
        self.pid.and_then(|pid| Layer3::read(pid, &self.info))
    }

    pub fn frame_type(&self) -> String {
        match self.pid {
            Some(pid) => {
                format!("{} pid={:02X} len={}", self.control, u8::from(pid), self.info.len())
            }
            None => self.control.to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hop {
    pub id: station::Id,
    pub repeated: bool,
}

impl fmt::Display for Hop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.id, if self.repeated { "*" } else { "" })
    }
}

#[cfg(any(test, feature = "test-util"))]
pub mod testing;
