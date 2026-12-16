// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use urf::wire::calls::{Attach, AttachEvent, Cause, Event, Protocol};
use urf::wire::{Local, Malformed};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Crossed {
    pub(crate) packets: u64,
    pub(crate) bytes: u64,
}

impl Crossed {
    fn add(&mut self, bytes: usize) {
        self.packets += 1;
        self.bytes += bytes as u64;
    }
}

pub(crate) struct Ledger<P: Protocol> {
    accepted: Crossed,
    delivered: Crossed,
    missed: u64,
    read: u64,
    unread: VecDeque<Event<P>>,
    closed: Option<Cause<P::Ended>>,
    closed_said: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Resumed<P: Protocol> {
    Open(Vec<AttachEvent<P>>),
    Over,
}

impl<P: Protocol> Ledger<P> {
    pub(crate) fn new() -> Self {
        Self {
            accepted: Crossed::default(),
            delivered: Crossed::default(),
            missed: 0,
            read: 0,
            unread: VecDeque::new(),
            closed: None,
            closed_said: false,
        }
    }

    pub(crate) fn accept(&mut self, bytes: usize) {
        self.accepted.add(bytes);
    }

    pub(crate) fn accepted(&self) -> Crossed {
        self.accepted
    }

    pub(crate) fn delivered(&self) -> Crossed {
        self.delivered
    }

    pub(crate) fn attached(&self) -> AttachEvent<P> {
        AttachEvent::Attached { accepted: self.accepted.bytes }
    }

    pub(crate) fn deliver(&mut self, bytes: usize) {
        self.delivered.add(bytes);
    }

    fn last(&self) -> u64 {
        self.read + self.unread.len() as u64
    }

    pub(crate) fn event(&mut self, event: Event<P>) -> AttachEvent<P> {
        self.unread.push_back(event.clone());
        AttachEvent::Event(self.last(), event)
    }

    pub(crate) fn close(&mut self, why: Cause<P::Ended>) {
        self.closed.get_or_insert(why);
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.is_some()
    }

    pub(crate) fn say_closed(&mut self) -> Option<AttachEvent<P>> {
        let why = self.closed.clone()?;
        self.closed_said = true;
        Some(AttachEvent::Event(self.last() + 1, Event::Closed(why)))
    }

    pub(crate) fn resume(&mut self, attach: &Attach<P>) -> Result<Resumed<P>, Malformed> {
        let most = self.delivered.bytes - self.missed;
        let missed = most.checked_sub(attach.read).ok_or_else(|| {
            Malformed::new("attach.read", format!("{} is more than the {most} sent", attach.read))
        })?;
        let issued = self.last() + u64::from(self.closed_said);
        if !(self.read..=issued).contains(&attach.last_event) {
            let why = format!("{} is not {} to {issued}", attach.last_event, self.read);
            return Err(Malformed::new("attach.last_event", why));
        }
        if attach.last_event > self.last() {
            return Ok(Resumed::Over);
        }
        while self.read < attach.last_event {
            self.unread.pop_front();
            self.read += 1;
        }
        self.closed_said = false;
        if missed > 0 {
            self.missed += missed;
            let cause = Cause::Local(Local::Detached);
            self.unread.push_back(Event::Loss { cause, bytes: Some(missed) });
        }
        let again = (self.read + 1..).zip(&self.unread);
        Ok(Resumed::Open(again.map(|(n, e)| AttachEvent::Event(n, e.clone())).collect()))
    }
}

#[cfg(test)]
mod tests;
