// SPDX-License-Identifier: ISC

//! IL2P v0.6's differential PSK symbol maps, NinoTNC's PSK modes: data
//! rides on the change of carrier phase from one symbol to the next, not
//! on the phase itself.  Not yet implemented (timberwolf-z1r.38.1).
//!
//! Design: [QPSK/I/Q Modem](../../../docs/design/qpsk-iq-modem.md)

/// A differential symbol map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Map {
    /// One bit a symbol: 1 is no change, 0 half a turn.
    Bpsk,
}

impl Map {
    /// Bits each symbol carries.
    pub fn bits_per_symbol(self) -> usize {
        match self {
            Self::Bpsk => 1,
        }
    }
}

/// Turns data bits into constellation symbols, each the last turned by
/// its bits' change of phase.
#[derive(Debug, Clone)]
pub struct Encoder;

impl Encoder {
    pub fn new(_map: Map) -> Self {
        Self
    }

    /// The constellation symbols of `bits`: none yet.
    pub fn encode(&mut self, _bits: &[bool]) -> Vec<u8> {
        Vec::new()
    }
}

/// Recovers data bits from the changes between successive constellation
/// symbols.
#[derive(Debug, Clone)]
pub struct Decoder;

impl Decoder {
    pub fn new(_map: Map) -> Self {
        Self
    }

    /// The bits the change from the previous symbol to `symbol` carries:
    /// none yet.
    pub fn decode(&mut self, _symbol: u8) -> impl Iterator<Item = bool> + use<> {
        std::iter::empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(text: &str) -> Vec<bool> {
        text.chars().map(|c| c == '1').collect()
    }

    #[test]
    #[ignore = "timberwolf-z1r.38.1: no differential encoder"]
    fn bpsk_keeps_the_phase_for_a_1_and_reverses_it_for_a_0() {
        assert_eq!(
            Encoder::new(Map::Bpsk).encode(&bits("1100101")),
            [0, 0, 1, 0, 0, 1, 1]
        );
    }

    #[test]
    #[ignore = "timberwolf-z1r.38.1: no differential encoder"]
    fn il2p_v0_6s_psk_preamble_of_zeros_reverses_the_carrier_every_symbol() {
        assert_eq!(Encoder::new(Map::Bpsk).encode(&[false; 4]), [1, 0, 1, 0]);
    }

    #[test]
    #[ignore = "timberwolf-z1r.38.1: no differential decoder"]
    fn decoding_the_changes_recovers_the_bits_from_either_starting_rotation() {
        let sent = bits("11100001001011");
        // +1, then the symbols of `sent` from it.
        let symbols = [0, 0, 0, 0, 1, 0, 1, 0, 0, 1, 0, 0, 1, 1, 1];
        for turns in 0..2u8 {
            let mut decoder = Decoder::new(Map::Bpsk);
            let received: Vec<bool> = symbols
                .iter()
                .flat_map(|&symbol| decoder.decode(symbol ^ turns))
                .collect();
            assert_eq!(received, sent, "turned {turns}");
        }
    }
}
