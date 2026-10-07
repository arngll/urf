// SPDX-License-Identifier: ISC

//! The receiver for IL2P v0.6's differential PSK.  Not yet implemented
//! (timberwolf-z1r.38.1).

use super::Event;
use crate::framing::Framing;
use crate::iq::Iq;
use crate::psk::differential;

pub struct Differential;

impl Differential {
    pub fn new(
        _map: differential::Map,
        _symbol_rate: f32,
        _sample_rate: f32,
        _rrc_alpha: f32,
        _framings: &[Framing],
    ) -> Self {
        Self
    }

    /// The events of `samples`: none yet.
    pub fn process(&mut self, _samples: &[Iq]) -> Vec<Event> {
        Vec::new()
    }
}
