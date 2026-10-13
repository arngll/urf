// SPDX-License-Identifier: ISC

use urf::types::station;

use crate::engine::{self, Paclen};
use crate::monitor;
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
    /// Disconnect the current stream.
    Disconnect {
        stream: u8,
    },
    /// Send data on the current stream.
    SendData {
        stream: u8,
        data: Vec<u8>,
    },
    AnswerAs(station::Id),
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
    fn on_incoming(&mut self, remote: station::Id) -> Option<(u8, Vec<Action>)>;
    fn on_connected(&mut self, stream: u8) -> Vec<Action>;
    fn on_connect_failed(&mut self, stream: u8, failure: &engine::Error) -> Vec<Action>;
    fn on_data_received(&mut self, stream: u8, data: &[u8]) -> Vec<Action>;
    fn on_outstanding(&mut self, stream: u8, outstanding: engine::Outstanding) -> Vec<Action>;
    fn on_reset(&mut self, stream: u8) -> Vec<Action>;
    fn on_lost(&mut self, stream: u8) -> Vec<Action>;
    fn on_disconnected(&mut self, stream: u8) -> Vec<Action>;
    fn on_monitored(&mut self, frame: &monitor::Frame) -> Vec<Action>;
    fn on_monitoring(&mut self) -> Vec<Action>;
    fn on_monitor_failed(&mut self, why: &str) -> Vec<Action>;
    fn on_unproto_sent(&mut self) -> Vec<Action>;
    fn on_unproto_failed(&mut self, why: &str) -> Vec<Action>;
}
