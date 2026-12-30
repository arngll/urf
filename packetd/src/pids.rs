// SPDX-License-Identifier: ISC

use urf::ax25::wire::ClientPid;
use urf::packet::wire::Kind;
use urf::station;
use urf_protocol::ax25::Pid;

use crate::listener::Listeners;
use crate::port;
use crate::switch::Taps;

#[derive(Clone, Default)]
pub(crate) enum Carries {
    #[default]
    OnePid,
    Stream,
    RoseUser {
        link_resets: bool,
    },
    Digipeated,
    Station(Unlisted),
}

#[derive(Clone)]
pub(crate) struct Unlisted {
    pub(crate) listeners: Listeners,
    pub(crate) taps: Taps,
    pub(crate) address: station::Id,
    pub(crate) port: port::Num,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotCarried {
    OnePid,
    Providers,
    Listed,
}

impl From<Kind> for Carries {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Packet => Self::OnePid,
            Kind::Stream => Self::Stream,
        }
    }
}

impl Carries {
    pub(crate) fn every_pid(&self) -> bool {
        !matches!(self, Self::OnePid | Self::Stream)
    }

    pub(crate) fn is_stream(&self) -> bool {
        matches!(self, Self::Stream)
    }

    pub(crate) fn resets_at_a_gap(&self) -> bool {
        matches!(self, Self::RoseUser { link_resets: true })
    }

    pub(crate) fn check(&self, pid: Pid) -> Result<(), NotCarried> {
        match self {
            Self::OnePid | Self::Stream => Err(NotCarried::OnePid),
            _ if pid == Pid::NoLayer3 => Ok(()),
            Self::RoseUser { .. } => Ok(()),
            Self::Digipeated if pid == Pid::SegmentationFragment => Err(NotCarried::Providers),
            Self::Digipeated => Ok(()),
            Self::Station(unlisted) => unlisted.check(pid),
        }
    }
}

impl Unlisted {
    fn check(&self, pid: Pid) -> Result<(), NotCarried> {
        if self.taps.owner_of(pid).is_some() {
            return Err(NotCarried::Providers);
        }
        let pid = ClientPid::try_from(u8::from(pid)).map_err(|_| NotCarried::Providers)?;
        if self.listeners.lists(self.address, self.port, pid) {
            return Err(NotCarried::Listed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
