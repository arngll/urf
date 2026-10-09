// SPDX-License-Identifier: ISC

use super::{Event, Frames};
use crate::framing::Framing;
use crate::iq::Iq;
use crate::psk::{Mode, coding, constellation::SoftSymbol, dsss, quadrants::Quadrants};
use twl2::ieee802154::Ieee802154Decoder;

pub struct Psk {
    demod: Quadrants,
    /// Each hypothesis's paths, one for each way of splitting its bits
    /// into code symbols.
    paths: Vec<Vec<Path>>,
}

impl Psk {
    pub fn new(
        mode: Mode,
        symbol_rate: f32,
        sample_rate: f32,
        rrc_alpha: f32,
        coding: coding::Code,
        framings: &[Framing],
    ) -> Self {
        let demod = Quadrants::new(mode, symbol_rate, sample_rate, rrc_alpha, coding);
        let paths = (0..demod.hypotheses())
            .map(|_| Path::each(&coding, mode, framings))
            .collect();
        Self { demod, paths }
    }

    pub fn process(&mut self, samples: &[Iq]) -> Vec<Event> {
        let mut events = Vec::new();
        let paths = &mut self.paths;
        self.demod.process(samples, |hypothesis, soft| {
            Path::process_each(&mut paths[hypothesis], soft, &mut events);
        });
        events
    }
}

struct Path {
    fec: coding::Decoder,
    frames: Frames,
    ieee: Option<Ieee>,
}

impl Path {
    fn each(coding: &coding::Code, mode: Mode, framings: &[Framing]) -> Vec<Self> {
        coding
            .decoders(mode.constellation())
            .into_iter()
            .map(|fec| Self::new(fec, framings))
            .collect()
    }

    fn process_each(paths: &mut [Self], soft: &[SoftSymbol], events: &mut Vec<Event>) {
        for path in paths {
            path.process(soft, events);
        }
    }

    fn new(fec: coding::Decoder, framings: &[Framing]) -> Self {
        Self {
            fec,
            frames: Frames::new(framings),
            ieee: framings.contains(&Framing::Ieee802154).then(Ieee::new),
        }
    }

    fn process(&mut self, soft: &[SoftSymbol], events: &mut Vec<Event>) {
        for bit in self.fec.decode(soft) {
            self.frames.push(bit, bit, events);
        }
        if let Some(ieee) = &mut self.ieee {
            ieee.process(soft, events);
        }
    }
}

struct Ieee {
    decoder: Ieee802154Decoder,
    dsss: dsss::receiver::Receiver,
    buffer: [u8; 256],
}

impl Ieee {
    fn new() -> Self {
        Self {
            decoder: Ieee802154Decoder::new(),
            dsss: dsss::receiver::Receiver::default(),
            buffer: [0; 256],
        }
    }

    fn process(&mut self, soft: &[SoftSymbol], events: &mut Vec<Event>) {
        for chip in soft.iter().flat_map(|symbol| {
            symbol.llr[..usize::from(symbol.num_bits)]
                .iter()
                .map(|llr| -llr)
        }) {
            let Some(event) = self.dsss.push(chip) else {
                continue;
            };
            let byte = match event {
                dsss::receiver::Event::Start => {
                    self.decoder = Ieee802154Decoder::new();
                    let _ = self.decoder.push_byte(0, &mut self.buffer);
                    0xa7
                }
                dsss::receiver::Event::Byte(byte) => byte,
            };
            self.push(byte, events);
        }
    }

    fn push(&mut self, byte: u8, events: &mut Vec<Event>) {
        match self.decoder.push_byte(byte, &mut self.buffer) {
            Ok(Some(payload)) => {
                self.dsss.reset();
                events.push(Event::Decoded {
                    framing: Framing::Ieee802154,
                    payload,
                    corrections: 0,
                });
            }
            Ok(None) => {}
            Err(_) => {
                self.dsss.reset();
                events.push(Event::Rejected(Framing::Ieee802154));
            }
        }
    }
}
