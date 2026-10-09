// SPDX-License-Identifier: ISC

//! IL2P v0.6's differential PSK symbol maps, NinoTNC's BPSK and QPSK
//! modes: data rides on the change of carrier phase from one symbol to
//! the next, not on the phase itself, so the receiver needs no
//! reference for the carrier's absolute phase.
//!
//! BPSK: a 1 bit is no change, a 0 bit half a turn.  QPSK: each dibit,
//! its first bit the more significant, turns the carrier 11 = 0, 10 =
//! +90, 01 = +270 and 00 = +180 degrees.  The phases here are counted
//! in steps of the constellation's ambiguity (half a turn for BPSK, a
//! quarter for QPSK), counterclockwise, and a step count is a point of
//! timberwolf's constellation (`Constellation::map`): BPSK's 0 is +1,
//! QPSK's 0 the point at 45 degrees, each next one a step further on.
//!
//! Design: [QPSK/I/Q Modem](../../../docs/design/qpsk-iq-modem.md)

use super::Mode;
use super::constellation::SoftSymbol;

/// A differential symbol map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Map {
    /// One bit a symbol: 1 is no change, 0 half a turn.
    Bpsk,
    /// Two bits a symbol: 11 no change, 10 a quarter turn, 00 half a
    /// turn, 01 three quarters.
    Qpsk,
}

/// QPSK's Gray symbols, by the step from 45 degrees they lie at.
const QPSK_SYMBOLS: [u8; 4] = [0b00, 0b10, 0b11, 0b01];

/// The steps from 45 degrees QPSK's Gray symbols lie at, by symbol.
const QPSK_STEPS_TO: [u8; 4] = [0, 3, 1, 2];

/// QPSK's steps, by the dibit that turns the carrier through them.
const QPSK_STEPS: [u8; 4] = [2, 3, 1, 0];

/// QPSK's dibits, by the steps they turn the carrier through.
const QPSK_DIBITS: [u8; 4] = [0b11, 0b10, 0b00, 0b01];

impl Map {
    /// The coherent mode that carries the map's symbols.
    pub fn mode(self) -> Mode {
        match self {
            Self::Bpsk => Mode::Bpsk,
            Self::Qpsk => Mode::Qpsk,
        }
    }

    /// Bits each symbol carries.
    pub fn bits_per_symbol(self) -> usize {
        match self {
            Self::Bpsk => 1,
            Self::Qpsk => 2,
        }
    }

    fn steps(self) -> u8 {
        match self {
            Self::Bpsk => 2,
            Self::Qpsk => 4,
        }
    }

    /// The steps `bits` (one symbol's, the first the most significant)
    /// turn the carrier through.
    fn step(self, bits: u8) -> u8 {
        match self {
            Self::Bpsk => u8::from(bits & 1 == 0),
            Self::Qpsk => QPSK_STEPS[usize::from(bits & 0b11)],
        }
    }

    /// The bits a turn through `steps` carries.
    fn bits(self, steps: u8) -> u8 {
        match self {
            Self::Bpsk => u8::from(steps == 0),
            Self::Qpsk => QPSK_DIBITS[usize::from(steps)],
        }
    }

    /// The constellation's symbol at `steps` from its first point.
    fn symbol(self, steps: u8) -> u8 {
        match self {
            Self::Bpsk => steps,
            Self::Qpsk => QPSK_SYMBOLS[usize::from(steps)],
        }
    }

    /// The steps the constellation's `symbol` lies from its first point.
    fn steps_to(self, symbol: u8) -> u8 {
        match self {
            Self::Bpsk => symbol & 1,
            Self::Qpsk => QPSK_STEPS_TO[usize::from(symbol & 0b11)],
        }
    }
}

/// Turns data bits into constellation symbols, each the last turned by
/// its bits' change of phase.  The first symbol turns from the
/// constellation's first point.
#[derive(Debug, Clone)]
pub struct Encoder {
    map: Map,
    steps: u8,
}

impl Encoder {
    pub fn new(map: Map) -> Self {
        Self { map, steps: 0 }
    }

    /// The constellation symbols of `bits`, `bits_per_symbol` a symbol;
    /// a final partial symbol is padded with 1 bits, no change.
    pub fn encode(&mut self, bits: &[bool]) -> Vec<u8> {
        bits.chunks(self.map.bits_per_symbol())
            .map(|chunk| {
                let symbol_bits = (0..self.map.bits_per_symbol()).fold(0, |symbol, at| {
                    symbol << 1 | u8::from(chunk.get(at).copied().unwrap_or(true))
                });
                self.steps = (self.steps + self.map.step(symbol_bits)) % self.map.steps();
                self.map.symbol(self.steps)
            })
            .collect()
    }
}

/// Recovers data bits from the changes between successive constellation
/// symbols as a coherent demodulator decides them.
#[derive(Debug, Clone)]
pub struct Decoder {
    map: Map,
    previous: Option<SoftSymbol>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bit {
    pub value: bool,
    pub reliability: f32,
}

impl Decoder {
    pub fn new(map: Map) -> Self {
        Self {
            map,
            previous: None,
        }
    }

    /// The bits the change from the previous symbol to `symbol` carries,
    /// the first the most significant; none for the first symbol.
    pub fn decode(&mut self, symbol: &SoftSymbol) -> impl Iterator<Item = Bit> + use<> {
        let bits = self.previous.replace(*symbol).map(|previous| {
            let bits = self.turn(previous.bits, symbol.bits);
            (bits, self.reliabilities(&previous, symbol, bits))
        });
        let width = self.map.bits_per_symbol();
        bits.into_iter().flat_map(move |(bits, reliabilities)| {
            (0..width).map(move |at| Bit {
                value: bits >> (width - 1 - at) & 1 != 0,
                reliability: reliabilities[at],
            })
        })
    }

    fn turn(&self, previous: u8, symbol: u8) -> u8 {
        let steps = self.map.steps();
        self.map
            .bits((self.map.steps_to(symbol) + steps - self.map.steps_to(previous)) % steps)
    }

    fn reliabilities(&self, previous: &SoftSymbol, symbol: &SoftSymbol, bits: u8) -> [f32; 2] {
        let width = self.map.bits_per_symbol();
        let mut reliabilities = [f32::INFINITY; 2];
        for component in 0..width {
            let flip = 1 << (width - 1 - component);
            for (changed, magnitude) in [
                (
                    self.turn(previous.bits ^ flip, symbol.bits),
                    previous.llr[component].abs(),
                ),
                (
                    self.turn(previous.bits, symbol.bits ^ flip),
                    symbol.llr[component].abs(),
                ),
            ] {
                for (at, reliability) in reliabilities[..width].iter_mut().enumerate() {
                    if (changed ^ bits) >> (width - 1 - at) & 1 == 1 {
                        *reliability = reliability.min(magnitude);
                    }
                }
            }
        }
        reliabilities
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iq::iq;
    use crate::psk::constellation::{Constellation, demap};

    fn bits(text: &str) -> Vec<bool> {
        text.chars().map(|c| c == '1').collect()
    }

    fn decided(map: Map, symbol: u8) -> SoftSymbol {
        let constellation = map.mode().constellation();
        demap(constellation, constellation.map(symbol))
    }

    fn values(decoder: &mut Decoder, symbol: u8) -> impl Iterator<Item = bool> + use<> {
        decoder
            .decode(&decided(decoder.map, symbol))
            .map(|bit| bit.value)
    }

    #[test]
    fn a_bpsk_bit_is_as_reliable_as_the_weaker_of_its_two_symbols() {
        let mut decoder = Decoder::new(Map::Bpsk);
        let received: Vec<Bit> = [0.9, -0.2, -0.7, 0.5]
            .into_iter()
            .flat_map(|re| decoder.decode(&demap(Constellation::Bpsk, iq(re, 0.0))))
            .collect();
        assert_eq!(
            received,
            [
                Bit {
                    value: false,
                    reliability: 0.2
                },
                Bit {
                    value: true,
                    reliability: 0.2
                },
                Bit {
                    value: false,
                    reliability: 0.5
                },
            ]
        );
    }

    #[test]
    fn a_qpsk_bit_is_as_reliable_as_the_weakest_rail_whose_sign_would_flip_it() {
        let mut decoder = Decoder::new(Map::Qpsk);
        let received: Vec<Bit> = [iq(0.7, 0.8), iq(-0.6, 0.1)]
            .into_iter()
            .flat_map(|point| decoder.decode(&demap(Constellation::Qpsk, point)))
            .collect();
        assert_eq!(
            received,
            [
                Bit {
                    value: true,
                    reliability: 0.1
                },
                Bit {
                    value: false,
                    reliability: 0.6
                },
            ]
        );
    }

    #[test]
    fn bpsk_keeps_the_phase_for_a_1_and_reverses_it_for_a_0() {
        assert_eq!(
            Encoder::new(Map::Bpsk).encode(&bits("1100101")),
            [0, 0, 1, 0, 0, 1, 1]
        );
    }

    #[test]
    fn il2p_v0_6s_psk_preamble_of_zeros_reverses_the_carrier_every_symbol() {
        assert_eq!(Encoder::new(Map::Bpsk).encode(&[false; 4]), [1, 0, 1, 0]);
    }

    #[test]
    fn qpsk_turns_each_dibit_through_il2p_v0_6s_phase_change() {
        // From 45 degrees (00): 11 stays, 10 to 135 (10), 00 to 315 (01),
        // 01 to 225 (11), 00 to 45 (00).
        assert_eq!(
            Encoder::new(Map::Qpsk).encode(&bits("1110000100")),
            [0b00, 0b10, 0b01, 0b11, 0b00]
        );
    }

    #[test]
    fn il2p_v0_6s_qpsk_preamble_of_zeros_reverses_the_carrier_every_symbol() {
        assert_eq!(
            Encoder::new(Map::Qpsk).encode(&[false; 8]),
            [0b11, 0b00, 0b11, 0b00]
        );
    }

    #[test]
    fn decoding_the_changes_recovers_the_bits_from_either_starting_rotation() {
        let sent = bits("11100001001011");
        // +1, then the symbols of `sent` from it.
        let symbols = [0, 0, 0, 0, 1, 0, 1, 0, 0, 1, 0, 0, 1, 1, 1];
        for turns in 0..2u8 {
            let mut decoder = Decoder::new(Map::Bpsk);
            let received: Vec<bool> = symbols
                .iter()
                .flat_map(|&symbol| values(&mut decoder, symbol ^ turns))
                .collect();
            assert_eq!(received, sent, "turned {turns}");
        }
    }

    #[test]
    fn decoding_the_dibits_recovers_them_from_any_starting_rotation() {
        let sent = bits("11100001001011");
        // 45 degrees, then the symbols of `sent` from it.
        let symbols = [0b00, 0b00, 0b10, 0b01, 0b11, 0b00, 0b10, 0b10];
        // Each Gray symbol's neighbour a quarter turn counterclockwise.
        let quarter = |symbol: u8| [0b10, 0b00, 0b11, 0b01][usize::from(symbol)];
        for turns in 0..4 {
            let mut decoder = Decoder::new(Map::Qpsk);
            let received: Vec<bool> = symbols
                .iter()
                .flat_map(|&symbol| {
                    values(&mut decoder, (0..turns).fold(symbol, |s, _| quarter(s)))
                })
                .collect();
            assert_eq!(received, sent, "turned {turns} quarters");
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1024))]

        #[test]
        fn the_changes_decode_to_the_bits_sent_from_any_starting_rotation(
            qpsk in proptest::prelude::any::<bool>(),
            sent in proptest::collection::vec(proptest::prelude::any::<bool>(), 0..=600),
            turns in 0..4u8,
        ) {
            let map = if qpsk { Map::Qpsk } else { Map::Bpsk };
            let turned = |symbol: u8| map.symbol((map.steps_to(symbol) + turns) % map.steps());
            let symbols = std::iter::once(map.symbol(0)).chain(Encoder::new(map).encode(&sent));
            let mut decoder = Decoder::new(map);
            let received: Vec<bool> =
                symbols.flat_map(|symbol| values(&mut decoder, turned(symbol))).collect();
            let mut padded = sent.clone();
            padded.resize(sent.len().next_multiple_of(map.bits_per_symbol()), true);
            proptest::prop_assert_eq!(received, padded);
        }

        #[test]
        fn any_symbols_decode_to_a_symbols_bits_for_each_change(
            qpsk in proptest::prelude::any::<bool>(),
            symbols in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..=600),
        ) {
            let map = if qpsk { Map::Qpsk } else { Map::Bpsk };
            let mut decoder = Decoder::new(map);
            let received = symbols.iter().flat_map(|&symbol| values(&mut decoder, symbol)).count();
            proptest::prop_assert_eq!(
                received,
                symbols.len().saturating_sub(1) * map.bits_per_symbol()
            );
        }
    }
}
