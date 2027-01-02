// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use super::packet::{Block, BlockLength, Blocks, Header, Packet, Resume};
use super::{Action, Actions, Canceled, Ended, FileEvent, Next};

pub(super) const ASK_AGAIN: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(super) enum Sending {
    Init { file: Header, ask_again: Instant },
    Header { size: u64 },
    Data { at: u64 },
    EndOfFile,
    EndOfTransfer,
}

impl Sending {
    pub(super) fn start(file: Header, now: Instant, actions: &mut Actions) -> Self {
        actions.send(&Packet::SendInit, Blocks::Plain);
        Self::Init { file, ask_again: now + ASK_AGAIN }
    }

    pub(super) fn packet(
        &mut self,
        packet: Packet,
        now: Instant,
        blocks: &mut Blocks,
        actions: &mut Actions,
    ) -> Option<Next> {
        Some(match (self, packet) {
            (Self::Init { file, .. }, Packet::ReceiveReady) => {
                let size = file.size;
                actions.send(&Packet::Header(file.clone()), *blocks);
                Next::Sending(Self::Header { size })
            }
            (sending @ Self::Init { .. }, Packet::ReceiveInit(_)) => {
                sending.ask_again(now, actions);
                return None;
            }
            (Self::Init { .. } | Self::Header { .. }, Packet::ReceiveFile) => {
                Self::data(0, Blocks::Plain, blocks, actions)
            }
            (Self::Header { .. }, Packet::ReceiveChecked) => {
                Self::data(0, Blocks::Checked, blocks, actions)
            }
            (Self::Header { size }, Packet::Resume(Resume { from, .. })) if from > *size => {
                Next::Cancel(Canceled::PastEnd { from, size: *size })
            }
            (Self::Header { .. }, Packet::Resume(Resume { from, blocks: asked })) => {
                Self::data(from, asked, blocks, actions)
            }
            (Self::Init { .. } | Self::Header { .. }, Packet::NotReady(why)) => {
                Next::Finished(Ended::FarEndNotReady { why })
            }
            (Self::EndOfFile, Packet::AckEndOfFile) => {
                actions.send(&Packet::EndOfTransfer, *blocks);
                Next::Sending(Self::EndOfTransfer)
            }
            (Self::EndOfTransfer, _) => Next::Finished(Ended::Complete),
            (_, packet) => Next::unexpected(&packet),
        })
    }

    fn data(from: u64, asked: Blocks, blocks: &mut Blocks, actions: &mut Actions) -> Next {
        *blocks = asked;
        actions.0.push(Action::Read { from, most: BlockLength::MOST });
        Next::Sending(Self::Data { at: from })
    }

    pub(super) fn file(
        &self,
        event: FileEvent,
        blocks: Blocks,
        actions: &mut Actions,
    ) -> Option<Next> {
        match (self, event) {
            (Self::Data { at }, FileEvent::Block { block }) => {
                let at = at + octets_in(&block);
                actions.send(&Packet::Data(block), blocks);
                actions.0.push(Action::Read { from: at, most: BlockLength::MOST });
                Some(Next::Sending(Self::Data { at }))
            }
            (Self::Data { .. }, FileEvent::EndOfFile) => {
                actions.send(&Packet::EndOfFile, blocks);
                Some(Next::Sending(Self::EndOfFile))
            }
            _ => None,
        }
    }

    pub(super) fn ask_again(&mut self, now: Instant, actions: &mut Actions) {
        if let Self::Init { ask_again, .. } = self {
            *ask_again = now + ASK_AGAIN;
            actions.send(&Packet::SendInit, Blocks::Plain);
        }
    }

    pub(super) fn still_sending(&mut self, now: Instant) {
        if let Self::Init { ask_again, .. } = self {
            *ask_again = now + ASK_AGAIN;
        }
    }

    pub(super) fn deadline(&self, silence: Instant) -> Option<Instant> {
        match self {
            Self::Init { ask_again, .. } => Some(silence.min(*ask_again)),
            Self::Data { .. } => None,
            Self::Header { .. } | Self::EndOfFile | Self::EndOfTransfer => Some(silence),
        }
    }

    pub(super) fn silence(&self) -> Next {
        match self {
            Self::EndOfTransfer => Next::Finished(Ended::Complete),
            _ => Next::Cancel(Canceled::Silence),
        }
    }
}

fn octets_in(block: &Block) -> u64 {
    block.octets().len() as u64
}
