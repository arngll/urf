// SPDX-License-Identifier: ISC

use twl2::fx25_encode::{Fx25EncodeError, fx25_encode};
use twl2::hdlc_encode::{hdlc_encode, hdlc_encode_bits};
use twl2::ieee802154::Ieee802154Encoder;
use twl2::il2p::{FecLevelBit, TrailingCrc};
use twl2::il2p_encode::il2p_encode;
use urf_protocol::framing::HDLC_ENCODED;

use crate::channel::Modulation;
use crate::psk::Mode;
use crate::psk::coding::Code;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Framing {
    Hdlc,
    Fx25,
    Il2p(TrailingCrc),
    Ieee802154,
}

impl From<Framing> for modem_api::Framing {
    fn from(f: Framing) -> Self {
        match f {
            Framing::Hdlc => Self::Hdlc,
            Framing::Fx25 => Self::Fx25,
            Framing::Il2p(TrailingCrc::Absent) => Self::Il2p,
            Framing::Il2p(TrailingCrc::Present) => Self::Il2pc,
            Framing::Ieee802154 => Self::Ieee802154,
        }
    }
}

impl std::fmt::Display for Framing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Framing::Hdlc => "hdlc",
            Framing::Fx25 => "fx25",
            Framing::Il2p(TrailingCrc::Absent) => "il2p",
            Framing::Il2p(TrailingCrc::Present) => "il2pc",
            Framing::Ieee802154 => "ieee802154",
        })
    }
}

impl std::str::FromStr for Framing {
    type Err = strum::ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "hdlc" => Ok(Framing::Hdlc),
            "fx25" => Ok(Framing::Fx25),
            "il2p" => Ok(Framing::Il2p(TrailingCrc::Absent)),
            "il2pc" => Ok(Framing::Il2p(TrailingCrc::Present)),
            "ieee802154" => Ok(Framing::Ieee802154),
            _ => Err(strum::ParseError::VariantNotFound),
        }
    }
}

impl Framing {
    /// Returns whether IL2P packets end with the trailing CRC, or `None`
    /// for framings other than IL2P.
    pub fn il2p_trailing_crc(self) -> Option<TrailingCrc> {
        match self {
            Framing::Il2p(crc) => Some(crc),
            _ => None,
        }
    }
}

/// The octet that a framing sends in its preamble and tail on a given
/// modulation, and how many of them are sent when a channel sets no
/// tx_delay or tx_tail.
struct Fill {
    octet: u8,
    lead: usize,
    tail: usize,
}

impl Framing {
    fn fill(self, modulation: Modulation) -> Fill {
        let il2p = |octet| Fill { octet, lead: 32, tail: 4 };
        match (self, modulation) {
            (Framing::Hdlc | Framing::Fx25, _) => Fill { octet: 0x7e, lead: 32, tail: 4 },
            // IL2P v0.6's preamble for PSK is zeros.  Its differential maps
            // send a zero as a reversal of the carrier at every symbol.
            (Framing::Il2p(_), Modulation::Differential { .. }) => il2p(0x00),
            // The K=7 code turns 0x55 into symbols that alternate between
            // (1,1) and (0,0).  With O-QPSK's stagger that is a tone, which
            // gives only the difference between the carrier's phase and the
            // timing, and not either one alone.  0xdd is encoded as a
            // four-symbol pattern that is not a tone.
            (Framing::Il2p(_), Modulation::Psk { coding: Code::ViterbiK7, .. }) => il2p(0xdd),
            (Framing::Il2p(_), Modulation::Psk { mode: Mode::Qpsk | Mode::Oqpsk, .. }) => {
                il2p(0x1b)
            }
            (
                Framing::Il2p(_),
                Modulation::Afsk1200 | Modulation::G3ruh9600 | Modulation::Psk { .. },
            ) => il2p(0x55),
            (Framing::Ieee802154, _) => Fill { octet: 0x00, lead: 0, tail: 0 },
        }
    }

    /// Returns the number of channel bits per data bit.  802.15.4 spreads
    /// each data bit to 8 chips.
    fn spreading(self) -> f64 {
        match self {
            Framing::Ieee802154 => 8.0,
            _ => 1.0,
        }
    }

    fn octet_bits(self, octet: u8) -> Vec<bool> {
        match self {
            Framing::Ieee802154 => crate::psk::dsss::spread_byte(octet).to_vec(),
            Framing::Fx25 => twl2::bits::lsb_first_of(octet).collect(),
            Framing::Hdlc | Framing::Il2p(_) => twl2::bits::msb_first_of(octet).collect(),
        }
    }
}

/// Returns the preamble (TXDELAY), which is the idle octets sent before the
/// first frame of a burst.
pub fn preamble(
    framing: Framing,
    modulation: Modulation,
    tx_delay: Option<std::time::Duration>,
) -> Vec<bool> {
    let fill = framing.fill(modulation);
    let bit_rate = modulation.bit_rate() / framing.spreading();
    idle(framing, &fill, flags_for(tx_delay, bit_rate, fill.lead))
}

/// Returns the tail (TXTAIL), which is the idle octets sent after the last
/// frame of a burst.
pub fn tail(
    framing: Framing,
    modulation: Modulation,
    tx_tail: Option<std::time::Duration>,
) -> Vec<bool> {
    let fill = framing.fill(modulation);
    let bit_rate = modulation.bit_rate() / framing.spreading();
    idle(framing, &fill, flags_for(tx_tail, bit_rate, fill.tail))
}

fn idle(framing: Framing, fill: &Fill, octets: usize) -> Vec<bool> {
    std::iter::repeat_n(fill.octet, octets).flat_map(|octet| framing.octet_bits(octet)).collect()
}

/// Returns the bits of one frame as encoded by its framing, without a
/// preamble or tail.
pub fn frame(
    payload: &[u8],
    framing: Framing,
    il2p_fec_level_bit: FecLevelBit,
) -> Result<Vec<bool>, String> {
    let octets = match framing {
        Framing::Hdlc => {
            let mut buf = [0u8; HDLC_ENCODED];
            let len =
                hdlc_encode_bits(payload, &mut buf).map_err(|e| format!("HDLC encode: {}", e))?;
            return Ok(buf.iter().flat_map(|&octet| framing.octet_bits(octet)).take(len).collect());
        }
        Framing::Fx25 => {
            let mut buf = [0u8; HDLC_ENCODED];
            let len = hdlc_encode(payload, &mut buf)
                .map_err(|e| format!("HDLC encode for FX.25: {}", e))?;
            match fx25_encode(&buf[..len]) {
                Ok(block) => block,
                Err(Fx25EncodeError::FrameTooLarge(_)) => {
                    return frame(payload, Framing::Hdlc, il2p_fec_level_bit);
                }
            }
        }
        Framing::Il2p(crc) => il2p_encode(payload, crc, il2p_fec_level_bit)
            .map_err(|e| format!("IL2P encode: {}", e))?,
        Framing::Ieee802154 => {
            let mut buf = [0u8; 256];
            let len = Ieee802154Encoder::encode(payload, &mut buf)
                .map_err(|e| format!("802.15.4 encode: {}", e))?;
            buf[..len].to_vec()
        }
    };
    Ok(octets.into_iter().flat_map(|octet| framing.octet_bits(octet)).collect())
}

/// Returns the bits of one burst: the preamble, the frames back to back,
/// the tail, and zeros up to a whole octet.
pub fn burst(preamble: &[bool], frames: &[Vec<bool>], tail: &[bool]) -> Vec<bool> {
    let mut bits = preamble.to_vec();
    bits.extend(frames.iter().flatten());
    bits.extend(tail);
    bits.resize(bits.len().next_multiple_of(8), false);
    bits
}

fn flags_for(lead: Option<std::time::Duration>, bit_rate: f64, whole_flags: usize) -> usize {
    let Some(lead) = lead else { return whole_flags };
    if lead.is_zero() {
        return 0;
    }
    let flags = (lead.as_secs_f64() * bit_rate / 8.0).round() as usize;
    flags.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O-QPSK as used by 802.15.4, at 32000 chips a second.
    const DSSS: Modulation = Modulation::Psk {
        mode: crate::psk::Mode::Oqpsk,
        symbol_rate: 16000.0,
        rrc_alpha: 0.25,
        coding: Code::None,
    };
    use std::time::Duration;

    #[test]
    fn il2p_with_the_crc_sends_it() {
        let payload = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0";
        assert_eq!(
            frame(payload, Framing::Il2p(TrailingCrc::Present), FecLevelBit::Clear),
            Ok(msb_first(&il2p_encode(payload, TrailingCrc::Present, FecLevelBit::Clear).unwrap()))
        );
    }

    #[test]
    fn il2p_sends_the_fec_level_bit_it_is_given() {
        let payload = b"\x86\xa2\x40\x40\x40\x40\x60\x96\x96\x68\x90\x8a\x94\xff\x03\xf0";
        assert_eq!(
            frame(payload, Framing::Il2p(TrailingCrc::Present), FecLevelBit::Set),
            Ok(msb_first(&[
                0xf1, 0x5e, 0x48, 0xe2, 0x22, 0x76, 0x1a, 0xe3, 0x45, 0x90, 0xed, 0xfd, 0x06, 0xca,
                0xe1, 0x69, 0x84, 0x4a, 0x47, 0x6c, 0x54, 0x54,
            ]))
        );
    }

    fn packet(information: usize) -> Vec<u8> {
        let header = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0";
        [&header[..], &vec![b'x'; information]].concat()
    }

    fn unstuffed_hdlc(payload: &[u8], fcs: [u8; 2]) -> Vec<bool> {
        let octets = [&[0x7e][..], payload, &fcs, &[0x7e]].concat();
        twl2::bits::lsb_first(&octets).collect()
    }

    #[test]
    fn a_frame_of_239_hdlc_octets_fills_the_largest_fx25_block() {
        let payload = packet(219);
        let block = frame(&payload, Framing::Fx25, FecLevelBit::Clear).unwrap();
        assert_eq!(block.len(), 8 * (8 + 255));
        let tag: Vec<bool> =
            twl2::bits::lsb_first(&0xb74d_b7df_8a53_2f3e_u64.to_le_bytes()).collect();
        assert_eq!(block[..64], tag);
        assert_eq!(block[64..64 + 8 * 239], unstuffed_hdlc(&payload, [0x14, 0xab]));
    }

    #[test]
    fn a_frame_too_long_for_il2p_or_802154_is_refused_with_its_length_and_the_most_they_carry() {
        let refused =
            |octets: usize, framing| frame(&vec![0xff; octets], framing, FecLevelBit::Clear);
        assert!(refused(1023, Framing::Il2p(TrailingCrc::Present)).is_ok());
        assert_eq!(
            refused(1024, Framing::Il2p(TrailingCrc::Present)),
            Err("IL2P encode: payload too large: 1024 bytes (max 1023)".to_owned())
        );
        assert!(refused(125, Framing::Ieee802154).is_ok());
        assert_eq!(
            refused(126, Framing::Ieee802154),
            Err("802.15.4 encode: payload too large: 126 bytes (max 125)".to_owned())
        );
    }

    #[test]
    fn a_frame_one_octet_too_long_for_the_largest_fx25_block_is_sent_as_hdlc() {
        let payload = packet(220);
        let sent = frame(&payload, Framing::Fx25, FecLevelBit::Clear).unwrap();
        assert_eq!(sent, unstuffed_hdlc(&payload, [0xb9, 0x59]));
        assert_eq!(Ok(sent), frame(&payload, Framing::Hdlc, FecLevelBit::Clear));
    }

    #[test]
    fn a_channel_that_says_nothing_keys_up_for_as_long_as_it_always_did() {
        assert_eq!(flags_for(None, 1200.0, 32), 32);
        assert_eq!(flags_for(None, 9600.0, 4), 4);
    }

    #[test]
    fn a_lead_in_milliseconds_is_as_many_flags_as_the_rate_sends() {
        // 32 flags take 213 ms at 1200 baud.
        assert_eq!(flags_for(Some(Duration::from_millis(213)), 1200.0, 32), 32);
        assert_eq!(flags_for(Some(Duration::from_millis(27)), 1200.0, 4), 4);
        // 9600 baud sends eight times as many flags in the same time.
        assert_eq!(flags_for(Some(Duration::from_millis(213)), 9600.0, 32), 256);
        assert_eq!(flags_for(Some(Duration::from_millis(100)), 1200.0, 32), 15);
    }

    #[test]
    fn a_lead_of_nothing_sends_no_flags_and_any_lead_at_all_sends_one() {
        assert_eq!(flags_for(Some(Duration::ZERO), 1200.0, 32), 0);
        assert_eq!(flags_for(Some(Duration::from_millis(1)), 1200.0, 32), 1);
    }

    #[test]
    fn an_ieee802154_frame_keys_up_and_holds_with_zero_octets() {
        let zero_octet: Vec<bool> = [0xd9c3522e_u32; 2]
            .iter()
            .flat_map(|word| (0..32).rev().map(move |bit| word & (1 << bit) != 0))
            .collect();
        let octet = Some(Duration::from_millis(2));
        let framing = Framing::Ieee802154;
        assert_eq!(preamble(framing, DSSS, octet), zero_octet);
        assert_eq!(tail(framing, DSSS, octet), zero_octet);
        assert_eq!(preamble(framing, DSSS, Some(Duration::from_millis(4))), zero_octet.repeat(2));
        assert_eq!(tail(framing, DSSS, Some(Duration::ZERO)), Vec::<bool>::new());
        assert_eq!(preamble(framing, DSSS, None), Vec::<bool>::new());
        assert_eq!(tail(framing, DSSS, None), Vec::<bool>::new());
    }

    fn msb_first(octets: &[u8]) -> Vec<bool> {
        twl2::bits::msb_first(octets).collect()
    }

    #[test]
    fn il2p_keys_up_coherent_qpsk_with_0x1b_or_0xdd_under_the_k7_code_and_0x55_otherwise() {
        let il2p = Framing::Il2p(TrailingCrc::Absent);
        let psk =
            |mode, coding| Modulation::Psk { mode, symbol_rate: 1600.0, rrc_alpha: 0.25, coding };
        for mode in [crate::psk::Mode::Qpsk, crate::psk::Mode::Oqpsk] {
            for coding in [Code::None, Code::LdpcTc512] {
                assert_eq!(preamble(il2p, psk(mode, coding), None), msb_first(&[0x1b; 32]));
                assert_eq!(tail(il2p, psk(mode, coding), None), msb_first(&[0x1b; 4]));
            }
        }
        for mode in [crate::psk::Mode::Bpsk, crate::psk::Mode::Qpsk, crate::psk::Mode::Oqpsk] {
            assert_eq!(preamble(il2p, psk(mode, Code::ViterbiK7), None), msb_first(&[0xdd; 32]));
            assert_eq!(tail(il2p, psk(mode, Code::ViterbiK7), None), msb_first(&[0xdd; 4]));
        }
        for modulation in [
            psk(crate::psk::Mode::Bpsk, Code::None),
            psk(crate::psk::Mode::Bpsk, Code::LdpcTc512),
            Modulation::Afsk1200,
            Modulation::G3ruh9600,
        ] {
            assert_eq!(preamble(il2p, modulation, None), msb_first(&[0x55; 32]));
        }
    }

    #[test]
    fn il2p_on_its_v0_6_differential_psk_keys_up_with_zeros() {
        let il2p = Framing::Il2p(TrailingCrc::Present);
        let bpsk = Modulation::Differential {
            map: crate::psk::differential::Map::Bpsk,
            symbol_rate: 1200.0,
            rrc_alpha: 0.9,
        };
        // 50 ms at 1200 bits a second is 60 bits, which rounds up to 8
        // octets.
        let lead = Some(Duration::from_millis(50));
        assert_eq!(preamble(il2p, bpsk, lead), [false; 64]);
        assert_eq!(tail(il2p, bpsk, None), [false; 32]);
    }

    #[test]
    fn a_two_frame_hdlc_burst_is_preamble_frames_tail_and_one_pad() {
        let first: &[u8] = &[
            134, 162, 64, 64, 64, 64, 224, 156, 96, 134, 130, 152, 152, 97, 3, 240, 72, 101, 108,
            108, 111,
        ];
        let second: &[u8] =
            &[134, 136, 100, 138, 140, 142, 224, 130, 132, 98, 134, 136, 138, 97, 3, 240];
        let flag = msb_first(&[0x7e]);
        let mut expected = flag.clone();
        expected.extend(&msb_first(&[
            126, 97, 69, 2, 2, 2, 2, 7, 57, 6, 97, 65, 25, 25, 134, 192, 15, 18, 166, 54, 54, 246,
            76, 6, 126,
        ]));
        expected.extend(&msb_first(&[
            126, 97, 17, 38, 81, 49, 113, 7, 65, 33, 70, 97, 17, 81, 134, 192, 15, 128, 50, 191,
        ]));
        expected.push(false);
        expected.extend(&flag);
        expected.extend([false; 7]);

        let octet = Some(Duration::from_millis(1));
        let frames = [
            frame(first, Framing::Hdlc, FecLevelBit::Clear).unwrap(),
            frame(second, Framing::Hdlc, FecLevelBit::Clear).unwrap(),
        ];
        assert_eq!(
            burst(
                &preamble(Framing::Hdlc, Modulation::Afsk1200, octet),
                &frames,
                &tail(Framing::Hdlc, Modulation::Afsk1200, octet)
            ),
            expected
        );
    }

    const FRAMINGS: [Framing; 5] = [
        Framing::Hdlc,
        Framing::Fx25,
        Framing::Il2p(TrailingCrc::Absent),
        Framing::Il2p(TrailingCrc::Present),
        Framing::Ieee802154,
    ];

    #[test]
    fn each_framing_is_named_as_the_configuration_spells_it() {
        assert_eq!(
            FRAMINGS.map(|framing| framing.to_string()),
            ["hdlc", "fx25", "il2p", "il2pc", "ieee802154"]
        );
    }

    #[test]
    fn each_framing_parses_from_its_name_and_nothing_else_parses() {
        for framing in FRAMINGS {
            assert_eq!(framing.to_string().parse(), Ok(framing));
        }
        assert!("802.15.4".parse::<Framing>().is_err());
        assert!("Hdlc".parse::<Framing>().is_err());
        assert!("".parse::<Framing>().is_err());
    }
}
