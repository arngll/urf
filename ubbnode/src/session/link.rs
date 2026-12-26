// SPDX-License-Identifier: ISC

use urf::monitor::wire::{Frame, Observed};
use urf::port;
use urf::session::Info;
use urf::station;
use urf::transport::{Address, Protocol};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    port: port::Name,
    local: station::Id,
    remote: station::Id,
}

impl Link {
    pub(crate) fn of(call: &Info) -> Option<Self> {
        match call {
            Info {
                protocol: Protocol::Ax25,
                port: Some(port),
                local: Address::Station(local),
                remote: Address::Station(remote),
                ..
            } => Some(Self { port: port.clone(), local: *local, remote: *remote }),
            _ => None,
        }
    }

    pub(super) fn carried(&self, seen: &Observed) -> bool {
        let Frame::Ax25(heard) = &seen.frame else {
            return false;
        };
        let src = heard.frame.src;
        let dst = heard.frame.dst;
        let sent = src == self.local && dst == self.remote;
        let received = src == self.remote && dst == self.local;
        seen.port == self.port && (sent || received)
    }
}
