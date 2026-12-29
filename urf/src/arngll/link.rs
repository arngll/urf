// SPDX-License-Identifier: ISC

use packet_api::v1;

use crate::packet::link::{self, Modulation};
use crate::packet::wire::Malformed;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::EnumIter)]
pub enum Framing {
    Hdlc,
}

impl From<Framing> for link::Framing {
    fn from(framing: Framing) -> Self {
        match framing {
            Framing::Hdlc => Self::Hdlc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mode {
    pub modulation: Modulation,
    pub framing: Framing,
}

impl From<Mode> for link::Mode {
    fn from(Mode { modulation, framing }: Mode) -> Self {
        Self { modulation, framing: framing.into() }
    }
}

impl TryFrom<v1::LinkMode> for Mode {
    type Error = Malformed;

    fn try_from(mode: v1::LinkMode) -> Result<Self, Malformed> {
        let link::Mode { modulation, framing } = link::Mode::try_from(mode)?;
        let framing = match framing {
            link::Framing::Hdlc => Framing::Hdlc,
            link::Framing::Fx25
            | link::Framing::Il2p
            | link::Framing::Il2pc
            | link::Framing::Ieee802154 => {
                let why = format!("an ARNGLL frame cannot be sent in {framing}");
                return Err(Malformed::new("framing", why));
            }
        };
        Ok(Self { modulation, framing })
    }
}

impl From<Mode> for v1::LinkMode {
    fn from(mode: Mode) -> Self {
        link::Mode::from(mode).into()
    }
}
