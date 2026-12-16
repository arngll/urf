// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use bytes::Bytes;
use tokio::sync::oneshot;

use super::Calls;
use crate::wire::OptionRefused;
use crate::wire::calls::{AttachRequest, Control, Response};

pub(super) const MARKED_EVERY: usize = 4 * 1024;
pub(super) const MOST_KEPT: usize = 64 * 1024;

pub(super) type Asker<P> =
    oneshot::Sender<Result<<P as crate::wire::calls::Protocol>::Setting, OptionRefused>>;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Packet<P: Calls> {
    Data(Bytes),
    Qualified(P::Qualified),
}

impl<P: Calls> Packet<P> {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Data(data) => data.len(),
            Self::Qualified(data) => P::qualified(data).len(),
        }
    }
}

impl<P: Calls> From<Packet<P>> for AttachRequest<P> {
    fn from(packet: Packet<P>) -> Self {
        match packet {
            Packet::Data(data) => Self::Data(data),
            Packet::Qualified(data) => Self::Qualified(data),
        }
    }
}

enum Entry<P: Calls> {
    Packet(Packet<P>),
    Asked(Control<P>, Option<Asker<P>>),
}

impl<P: Calls> Entry<P> {
    fn request(&self) -> AttachRequest<P> {
        match self {
            Self::Packet(packet) => packet.clone().into(),
            Self::Asked(control, _) => AttachRequest::Control(control.clone()),
        }
    }
}

pub(super) struct Log<P: Calls> {
    entries: VecDeque<Entry<P>>,
    accepted: u64,
    kept: usize,
    unmarked: usize,
}

impl<P: Calls> Default for Log<P> {
    fn default() -> Self {
        Self { entries: VecDeque::new(), accepted: 0, kept: 0, unmarked: 0 }
    }
}

impl<P: Calls> Log<P> {
    pub(super) fn has_room(&self) -> bool {
        self.kept < MOST_KEPT
    }

    pub(super) fn wrote(&mut self, packet: Packet<P>) -> Vec<AttachRequest<P>> {
        self.kept += packet.len();
        self.unmarked += packet.len();
        let mut requests = vec![packet.clone().into()];
        self.entries.push_back(Entry::Packet(packet));
        if self.unmarked >= MARKED_EVERY {
            requests.push(self.asked(Control::Get(P::PACLEN), None));
        }
        requests
    }

    pub(super) fn asked(
        &mut self,
        control: Control<P>,
        asker: Option<Asker<P>>,
    ) -> AttachRequest<P> {
        self.unmarked = 0;
        self.entries.push_back(Entry::Asked(control.clone(), asker));
        AttachRequest::Control(control)
    }

    pub(super) fn answered(&mut self, response: Response<P>) {
        while let Some(entry) = self.entries.pop_front() {
            match entry {
                Entry::Packet(packet) => self.accept(&packet),
                Entry::Asked(_, asker) => {
                    let answer = match response {
                        Response::Option(setting) => Some(Ok(setting)),
                        Response::Refused(refused) => Some(Err(refused)),
                        Response::Disconnecting | Response::Aborted => None,
                    };
                    if let (Some(asker), Some(answer)) = (asker, answer) {
                        let _ = asker.send(answer);
                    }
                    return;
                }
            }
        }
    }

    pub(super) fn resume(&mut self, accepted: u64) -> VecDeque<AttachRequest<P>> {
        for entry in std::mem::take(&mut self.entries) {
            match entry {
                Entry::Packet(packet) if self.accepted + packet.len() as u64 <= accepted => {
                    self.accept(&packet);
                }
                entry => self.entries.push_back(entry),
            }
        }
        self.entries.iter().map(Entry::request).collect()
    }

    pub(super) fn abandon(&mut self, end: Control<P>) {
        self.entries.clear();
        (self.kept, self.unmarked) = (0, 0);
        self.entries.push_back(Entry::Asked(end, None));
    }

    fn accept(&mut self, packet: &Packet<P>) {
        self.accepted += packet.len() as u64;
        self.kept -= packet.len();
    }
}

#[cfg(test)]
mod tests;
