// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::codec::ax25::{Body, Frame};
use urf_protocol::ax25::{Modulus, Seq, SupervisoryKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Selected {
    Frames(Vec<Seq>),
    Unreadable(Bytes),
}

impl Selected {
    pub(crate) fn of(frame: &Frame) -> Self {
        match frame.body() {
            Body::S { kind: SupervisoryKind::Srej, nr, info, .. } => Self::read(*nr, info),
            _ => Self::Frames(vec![]),
        }
    }

    fn read(nr: Seq, info: &Bytes) -> Self {
        let mut frames = vec![nr];
        for &octet in info {
            let Some(ns) = listed(octet, nr.modulus()) else {
                return Self::Unreadable(info.clone());
            };
            if !frames.contains(&ns) {
                frames.push(ns);
            }
        }
        Self::Frames(frames)
    }

    pub(crate) fn without(self, sent: impl Fn(Seq) -> bool) -> Self {
        match self {
            Self::Frames(frames) => {
                Self::Frames(frames.into_iter().filter(|&ns| !sent(ns)).collect())
            }
            Self::Unreadable(list) => Self::Unreadable(list),
        }
    }

    pub(crate) fn list(frames: impl Iterator<Item = Seq>) -> Bytes {
        frames.map(|ns| ns.value() << list_shift(ns.modulus())).collect()
    }
}

const fn list_shift(modulus: Modulus) -> u32 {
    match modulus {
        Modulus::Mod8 => 5,
        Modulus::Mod128 => 1,
    }
}

fn listed(octet: u8, modulus: Modulus) -> Option<Seq> {
    let shift = list_shift(modulus);
    let number = octet >> shift;
    (number << shift == octet).then(|| Seq::wrapping(number, modulus))
}

#[cfg(test)]
mod tests;
