// SPDX-License-Identifier: ISC

use super::packet::{Blocks, Packet};
use super::{Action, Actions, Ended, FileEvent, Next};

#[derive(Debug)]
pub(super) enum Receiving {
    Start,
    Header,
    Opening { answer: Blocks },
    Data,
    Closing,
}

impl Receiving {
    pub(super) fn packet(&self, packet: Packet, actions: &mut Actions) -> Option<Next> {
        Some(match (self, packet) {
            (Self::Start, Packet::SendInit) => {
                actions.send(&Packet::ReceiveReady, Blocks::Plain);
                Next::Receiving(Self::Header)
            }
            (Self::Start, Packet::NotReady(why)) => Next::Finished(Ended::FarEndNotReady { why }),
            (Self::Header, Packet::SendInit) => return None,
            (Self::Header, Packet::Header(file)) => {
                let extended = file.modified.is_some();
                actions.0.push(Action::Open { file });
                let answer = if extended { Blocks::Checked } else { Blocks::Plain };
                Next::Receiving(Self::Opening { answer })
            }
            (Self::Header, Packet::EndOfTransfer) => {
                actions.send(&Packet::AckEndOfTransfer, Blocks::Plain);
                Next::Finished(Ended::Complete)
            }
            (Self::Data, Packet::Data(block)) => {
                actions.0.push(Action::Write { block });
                return None;
            }
            (Self::Data, Packet::EndOfFile) => {
                actions.0.push(Action::Close);
                Next::Receiving(Self::Closing)
            }
            (_, packet) => Next::unexpected(&packet),
        })
    }

    pub(super) fn file(
        &self,
        event: FileEvent,
        blocks: &mut Blocks,
        actions: &mut Actions,
    ) -> Option<Next> {
        match (self, event) {
            (Self::Opening { answer }, FileEvent::Opened) => {
                *blocks = *answer;
                let ready = match answer {
                    Blocks::Plain => Packet::ReceiveFile,
                    Blocks::Checked => Packet::ReceiveChecked,
                };
                actions.send(&ready, *blocks);
                Some(Next::Receiving(Self::Data))
            }
            (Self::Opening { .. }, FileEvent::Refused { why }) => {
                actions.send(&Packet::NotReady(why.clone()), *blocks);
                Some(Next::Finished(Ended::NotReady { why }))
            }
            (Self::Closing, FileEvent::Closed) => {
                actions.send(&Packet::AckEndOfFile, *blocks);
                Some(Next::Receiving(Self::Header))
            }
            _ => None,
        }
    }

    pub(super) fn has_a_file_open(&self) -> bool {
        match self {
            Self::Data | Self::Closing => true,
            Self::Start | Self::Header | Self::Opening { .. } => false,
        }
    }
}
