// SPDX-License-Identifier: ISC

pub mod packet;
mod receiving;
mod sending;

use std::time::{Duration, Instant};

use bytes::{Buf, Bytes, BytesMut};

use packet::{Block, BlockLength, Blocks, Header, Packet, Parsed, Text, Unreadable};
use receiving::Receiving;
use sending::Sending;

pub const SILENCE: Duration = Duration::from_secs(3 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Send { octets: Bytes },
    Show { text: Text },
    Read { from: u64, most: BlockLength },
    Open { file: Header },
    Write { block: Block },
    Close,
    Remove,
    Finish { ended: Ended },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileEvent {
    Block { block: Block },
    EndOfFile,
    Opened,
    Refused { why: Text },
    Closed,
    Failed { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Complete,
    FarEndNotReady { why: Text },
    NotReady { why: Text },
    FarEndCanceled { why: Text },
    Canceled { why: Canceled, confirmed: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Canceled {
    #[error("stopped by the operator")]
    Operator,
    #[error("nothing arrived for three minutes")]
    Silence,
    #[error("{0}")]
    Unreadable(#[from] Unreadable),
    #[error("{0} came where YAPP has no place for it")]
    Unexpected(String),
    #[error("the file has {size} octets, and the far end asked for it from {from}")]
    PastEnd { from: u64, size: u64 },
    #[error("{0}")]
    File(String),
}

#[derive(Debug)]
enum State {
    Sending(Sending),
    Receiving(Receiving),
    Canceling(Canceled),
    Finished,
}

#[derive(Debug)]
enum Next {
    Sending(Sending),
    Receiving(Receiving),
    Cancel(Canceled),
    Finished(Ended),
}

impl Next {
    fn unexpected(packet: &Packet) -> Self {
        Self::Cancel(Canceled::Unexpected(packet.to_string()))
    }
}

#[derive(Debug, Default)]
struct Actions(Vec<Action>);

impl Actions {
    fn send(&mut self, packet: &Packet, blocks: Blocks) {
        self.0.push(Action::Send { octets: packet.encode(blocks) });
    }
}

#[derive(Debug)]
pub struct Transfer {
    state: State,
    blocks: Blocks,
    incoming: BytesMut,
    quiet_since: Instant,
}

impl Transfer {
    pub fn send(file: Header, now: Instant) -> (Self, Vec<Action>) {
        let mut actions = Actions::default();
        let sending = Sending::start(file, now, &mut actions);
        (Self::new(State::Sending(sending), now), actions.0)
    }

    pub fn receive(now: Instant) -> Self {
        Self::new(State::Receiving(Receiving::Start), now)
    }

    fn new(state: State, now: Instant) -> Self {
        Self { state, blocks: Blocks::Plain, incoming: BytesMut::new(), quiet_since: now }
    }

    pub fn received(&mut self, octets: &[u8], now: Instant) -> Vec<Action> {
        self.incoming.extend_from_slice(octets);
        self.quiet_since = now;
        let mut actions = Actions::default();
        while !matches!(self.state, State::Finished)
            && let Some(Parsed { packet, length }) = Packet::parse(&self.incoming, self.blocks)
        {
            if packet.is_err() && self.has_sent_its_file() {
                self.go(Next::Finished(Ended::Complete), &mut actions);
                break;
            }
            self.incoming.advance(length);
            match packet {
                Ok(packet) => self.packet(packet, now, &mut actions),
                Err(_) if matches!(self.state, State::Canceling(_)) => {}
                Err(why) => self.cancel_with(why.into(), &mut actions),
            }
        }
        actions.0
    }

    pub fn file(&mut self, event: FileEvent, now: Instant) -> Vec<Action> {
        self.quiet_since = now;
        let mut actions = Actions::default();
        let next = match (&self.state, event) {
            (State::Sending(_) | State::Receiving(_), FileEvent::Failed { why }) => {
                Some(Next::Cancel(Canceled::File(why)))
            }
            (State::Sending(sending), event) => sending.file(event, self.blocks, &mut actions),
            (State::Receiving(receiving), event) => {
                receiving.file(event, &mut self.blocks, &mut actions)
            }
            (State::Canceling(_) | State::Finished, FileEvent::Opened) => {
                actions.0.push(Action::Remove);
                None
            }
            (State::Canceling(_) | State::Finished, _) => None,
        };
        if let Some(next) = next {
            self.go(next, &mut actions);
        }
        actions.0
    }

    pub fn cancel(&mut self, now: Instant) -> Vec<Action> {
        self.quiet_since = now;
        let mut actions = Actions::default();
        if matches!(self.state, State::Sending(_) | State::Receiving(_)) {
            self.cancel_with(Canceled::Operator, &mut actions);
        }
        actions.0
    }

    pub fn still_sending(&mut self, now: Instant) {
        self.quiet_since = now;
        if let State::Sending(sending) = &mut self.state {
            sending.still_sending(now);
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        let silence = self.quiet_since + SILENCE;
        match &self.state {
            State::Sending(sending) => sending.deadline(silence),
            State::Receiving(_) | State::Canceling(_) => Some(silence),
            State::Finished => None,
        }
    }

    pub fn expired(&mut self, now: Instant) -> Vec<Action> {
        let mut actions = Actions::default();
        if self.deadline().is_none_or(|deadline| now < deadline) {
            return actions.0;
        }
        let silent = now >= self.quiet_since + SILENCE;
        let next = match &mut self.state {
            State::Sending(sending) if silent => sending.silence(),
            State::Sending(sending) => {
                sending.ask_again(now, &mut actions);
                return actions.0;
            }
            State::Receiving(_) => Next::Cancel(Canceled::Silence),
            State::Canceling(why) => {
                Next::Finished(Ended::Canceled { why: why.clone(), confirmed: false })
            }
            State::Finished => return actions.0,
        };
        self.quiet_since = now;
        self.go(next, &mut actions);
        actions.0
    }

    pub fn abandon(self) -> Vec<Action> {
        let mut actions = Actions::default();
        self.remove_unfinished(&mut actions);
        actions.0
    }

    pub fn rest(self) -> Bytes {
        self.incoming.freeze()
    }

    fn has_sent_its_file(&self) -> bool {
        matches!(self.state, State::Sending(Sending::EndOfTransfer))
    }

    fn packet(&mut self, packet: Packet, now: Instant, actions: &mut Actions) {
        let next = match (&mut self.state, packet) {
            (_, Packet::Text(text)) => {
                actions.0.push(Action::Show { text });
                None
            }
            (State::Canceling(why), Packet::AckCancel) => {
                Some(Next::Finished(Ended::Canceled { why: why.clone(), confirmed: true }))
            }
            (State::Canceling(_), Packet::Cancel(_)) => {
                actions.send(&Packet::AckCancel, self.blocks);
                None
            }
            (_, Packet::Cancel(why)) => {
                actions.send(&Packet::AckCancel, self.blocks);
                Some(Next::Finished(Ended::FarEndCanceled { why }))
            }
            (State::Sending(sending), packet) => {
                sending.packet(packet, now, &mut self.blocks, actions)
            }
            (State::Receiving(receiving), packet) => receiving.packet(packet, actions),
            (State::Canceling(_) | State::Finished, _) => None,
        };
        if let Some(next) = next {
            self.go(next, actions);
        }
    }

    fn go(&mut self, next: Next, actions: &mut Actions) {
        match next {
            Next::Sending(sending) => self.state = State::Sending(sending),
            Next::Receiving(receiving) => self.state = State::Receiving(receiving),
            Next::Cancel(why) => self.cancel_with(why, actions),
            Next::Finished(ended) => {
                self.remove_unfinished(actions);
                self.state = State::Finished;
                actions.0.push(Action::Finish { ended });
            }
        }
    }

    fn cancel_with(&mut self, why: Canceled, actions: &mut Actions) {
        self.remove_unfinished(actions);
        actions.send(&Packet::Cancel(Text::new(why.to_string())), self.blocks);
        self.state = State::Canceling(why);
    }

    fn remove_unfinished(&self, actions: &mut Actions) {
        if let State::Receiving(receiving) = &self.state
            && receiving.has_a_file_open()
        {
            actions.0.push(Action::Remove);
        }
    }
}

#[cfg(test)]
mod tests;
