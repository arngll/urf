// SPDX-License-Identifier: ISC

use protocol::LinkFrame;
use protocol::hops::{Hop, Next};
use urf::station::Pattern;
use urf_protocol::ax25::UnnumberedKind;

use super::routes::NotSent;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Broadcast {
    pub(crate) names: Vec<Pattern>,
    pub(crate) arngll: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum To {
    Next(Hop),
    Every,
    SenderOf(u16),
}

impl Broadcast {
    pub(crate) fn goes_to(&self, frame: &LinkFrame) -> Result<To, NotSent> {
        match frame.next_hop() {
            Next::Station(next) if self.lists(frame, next) => Ok(To::Every),
            Next::Station(next) => Ok(To::Next(next)),
            Next::Group(_) if self.arngll => Ok(To::Every),
            Next::Group(group) => Err(NotSent::Group(group)),
            Next::SenderOf(acknowledged) => Ok(To::SenderOf(acknowledged)),
        }
    }

    fn lists(&self, frame: &LinkFrame, next: Hop) -> bool {
        let (LinkFrame::Ax25(frame), Hop::Ax25(next)) = (frame, next) else {
            return false;
        };
        frame.unnumbered() == Some(UnnumberedKind::Ui)
            && self.names.iter().any(|name| name.matches(&next))
    }
}

#[cfg(test)]
#[path = "broadcast_line/tests.rs"]
mod tests;
