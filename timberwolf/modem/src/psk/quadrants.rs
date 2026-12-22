// SPDX-License-Identifier: ISC

use super::{
    Mode, OqpskDemod, OqpskDemodBuilder,
    coding::Code,
    constellation::{Constellation, SoftSymbol, demap},
};
use crate::iq::{Iq, iq};

const QUADRANTS: usize = 4;

/// A demodulator for each of the constellation's rotations onto itself:
/// four quarter turns for QPSK and O-QPSK, two half turns for BPSK.
pub struct Quadrants {
    demods: Vec<OqpskDemod>,
    rotated: Vec<Iq>,
    restaggers: Restaggers,
}

impl Quadrants {
    pub fn new(mode: Mode, symbol_rate: f32, sample_rate: f32, rrc_alpha: f32, code: Code) -> Self {
        Self::of(mode, || {
            OqpskDemodBuilder::new(symbol_rate, sample_rate)
                .mode(mode)
                .rrc_alpha(rrc_alpha)
                .code(code)
        })
    }

    pub fn spread(mode: Mode, symbol_rate: f32, sample_rate: f32, rrc_alpha: f32) -> Self {
        Self::of(mode, || {
            OqpskDemodBuilder::new(symbol_rate, sample_rate)
                .mode(mode)
                .rrc_alpha(rrc_alpha)
                .preamble_period(super::dsss::SPREAD_QPSK_SYMBOLS)
        })
    }

    fn of(mode: Mode, builder: impl Fn() -> OqpskDemodBuilder) -> Self {
        Self {
            demods: {
                let tables = builder().preamble_tables();
                (0..mode.constellation().order())
                    .map(|_| builder().sharing(tables.clone()).build())
                    .collect()
            },
            rotated: Vec::new(),
            restaggers: Restaggers::new(mode),
        }
    }

    /// Returns the number of hypotheses for which `process` passes symbols
    /// to its consumer.
    pub fn hypotheses(&self) -> usize {
        self.demods.len() + self.restaggers.count()
    }

    pub fn process(&mut self, samples: &[Iq], mut consume: impl FnMut(usize, &[SoftSymbol])) {
        let quarters = QUADRANTS / self.demods.len();
        for (rotation, demod) in self.demods.iter_mut().enumerate() {
            self.rotated.clear();
            self.rotated.extend(samples.iter().map(|sample| match rotation * quarters {
                0 => *sample,
                1 => iq(-sample.im, sample.re),
                2 => -*sample,
                _ => iq(sample.im, -sample.re),
            }));
            self.restaggers.emit(rotation, demod.process(&self.rotated), &mut consume);
        }
    }
}

/// The quarter-turn hypotheses for O-QPSK.  A quarter turn exchanges the I
/// and Q rails, so the loops lock with the Q rail of each symbol paired
/// with the I rail of the next.  Rotating the input does not undo that, so
/// the rails have to be paired again.
struct Restaggers(Option<[Restagger; QUADRANTS]>);

impl Restaggers {
    fn new(mode: Mode) -> Self {
        Self((mode == Mode::Oqpsk).then(Default::default))
    }

    fn count(&self) -> usize {
        self.0.as_ref().map_or(0, |restaggers| restaggers.len())
    }

    /// Passes the quadrant's symbols to `consume`.  For O-QPSK, also passes
    /// the same symbols with their rails paired again, as hypothesis
    /// `QUADRANTS + quadrant`.
    fn emit(
        &mut self,
        quadrant: usize,
        symbols: &[SoftSymbol],
        consume: &mut impl FnMut(usize, &[SoftSymbol]),
    ) {
        consume(quadrant, symbols);
        if let Some(restaggers) = &mut self.0 {
            consume(QUADRANTS + quadrant, restaggers[quadrant].repair(symbols));
        }
    }
}

/// Pairs the rails of O-QPSK symbols again, one rail earlier.  After a
/// quarter turn the symbols are `(-Q[k-1], I[k])`.  Each output symbol
/// combines the Q rail of the previous symbol with the negated I rail of
/// this one, which gives `(I[k-1], Q[k-1])`.
#[derive(Default)]
struct Restagger {
    previous_q: f32,
    symbols: Vec<SoftSymbol>,
}

impl Restagger {
    fn repair(&mut self, symbols: &[SoftSymbol]) -> &[SoftSymbol] {
        self.symbols.clear();
        for symbol in symbols {
            let [i, q, _] = symbol.llr;
            self.symbols.push(demap(Constellation::Qpsk, iq(self.previous_q, -i)));
            self.previous_q = q;
        }
        &self.symbols
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(i: f32, q: f32) -> SoftSymbol {
        demap(Constellation::Qpsk, iq(i, q))
    }

    fn rails(symbols: &[SoftSymbol]) -> Vec<(f32, f32)> {
        symbols.iter().map(|s| (s.llr[0], s.llr[1])).collect()
    }

    #[test]
    fn a_quarter_turn_is_re_paired_one_rail_back() {
        let turned = [symbol(-0.5, 1.0), symbol(-2.0, 3.0), symbol(4.0, -5.0)];
        let mut restagger = Restagger::default();
        assert_eq!(rails(restagger.repair(&turned[..2])), [(0.0, 0.5), (1.0, 2.0)]);
        assert_eq!(rails(restagger.repair(&turned[2..])), [(3.0, -4.0)]);
        assert_eq!(restagger.symbols.iter().map(|s| s.bits).collect::<Vec<_>>(), [0b01]);
    }

    #[test]
    fn o_qpsk_adds_a_re_paired_hypothesis_to_each_quadrant() {
        assert_eq!(Quadrants::new(Mode::Qpsk, 1600.0, 48000.0, 0.25, Code::None).hypotheses(), 4);
        assert_eq!(Quadrants::new(Mode::Oqpsk, 1600.0, 48000.0, 0.25, Code::None).hypotheses(), 8);
    }
}
