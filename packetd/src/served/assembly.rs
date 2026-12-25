// SPDX-License-Identifier: ISC

use bytes::{Bytes, BytesMut};
use urf_protocol::ax25::Pid;

use crate::session::{Loss, Received};

pub(crate) use urf::packet::wire::LARGEST_PACKET;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Piece {
    pub(crate) data: Bytes,
    pub(crate) qualified: bool,
    pub(crate) more: bool,
}

impl Piece {
    fn whole(self) -> Received {
        if self.qualified {
            Received::Qualified(self.data)
        } else {
            Received::Data { pid: Pid::NoLayer3, data: self.data }
        }
    }
}

#[derive(Debug, Default)]
pub(super) enum Assembly {
    #[default]
    Between,
    Within {
        data: BytesMut,
        qualified: bool,
    },
    Overrun,
}

impl Assembly {
    pub(super) fn take(&mut self, piece: Piece) -> [Option<Received>; 2] {
        let cut_short = match self {
            Self::Within { qualified, .. } if *qualified != piece.qualified => self.cut_short(),
            _ => None,
        };
        [cut_short, self.put(piece)]
    }

    pub(super) fn cut_short(&mut self) -> Option<Received> {
        matches!(std::mem::take(self), Self::Within { .. })
            .then_some(Received::Lost(Loss::Reassembly))
    }

    fn put(&mut self, piece: Piece) -> Option<Received> {
        let Piece { data, qualified, more } = piece;
        let mut sofar = match std::mem::take(self) {
            Self::Between if !more => return Some(Piece { data, qualified, more }.whole()),
            Self::Between => BytesMut::new(),
            Self::Within { data, .. } => data,
            Self::Overrun => {
                if more {
                    *self = Self::Overrun;
                }
                return None;
            }
        };
        if sofar.len() + data.len() > LARGEST_PACKET as usize {
            if more {
                *self = Self::Overrun;
            }
            return Some(Received::Lost(Loss::Reassembly));
        }
        sofar.extend_from_slice(&data);
        if more {
            *self = Self::Within { data: sofar, qualified };
            return None;
        }
        Some(Piece { data: sofar.freeze(), qualified, more }.whole())
    }
}

#[cfg(test)]
mod tests;
