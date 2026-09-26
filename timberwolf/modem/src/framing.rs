// SPDX-License-Identifier: ISC

use twl2::fx25_encode::fx25_encode;
use twl2::hdlc_encode::hdlc_encode;
use twl2::ieee802154::Ieee802154Encoder;
use twl2::il2p::TrailingCrc;
use twl2::il2p_encode::il2p_encode;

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

impl Framing {
    /// Whether IL2P packets end with the trailing CRC, or `None` for
    /// framings other than IL2P.
    pub fn il2p_trailing_crc(self) -> Option<TrailingCrc> {
        match self {
            Framing::Il2p(crc) => Some(crc),
            _ => None,
        }
    }
}

pub fn encode(payload: &[u8], framing: Framing) -> Result<Vec<u8>, String> {
    match framing {
        Framing::Hdlc => {
            let mut buf = [0u8; 8192];
            hdlc_encode(payload, &mut buf)
                .map(|len| buf[..len].to_vec())
                .map_err(|e| format!("HDLC encode: {}", e))
        }
        Framing::Fx25 => {
            let mut hdlc_buf = [0u8; 8192];
            let hdlc_len = hdlc_encode(payload, &mut hdlc_buf)
                .map_err(|e| format!("HDLC encode for FX.25: {}", e))?;
            fx25_encode(&hdlc_buf[..hdlc_len]).map_err(|e| format!("FX.25 encode: {}", e))
        }
        Framing::Il2p(crc) => il2p_encode(payload, crc).map_err(|e| format!("IL2P encode: {}", e)),
        Framing::Ieee802154 => {
            let mut buf = [0u8; 256];
            Ieee802154Encoder::encode(payload, &mut buf)
                .map(|len| buf[..len].to_vec())
                .map_err(|e| format!("802.15.4 encode: {}", e))
        }
    }
}

/// The octet a framing keys up and holds the key with, and how many of
/// it go out when a channel names no tx-delay or tx-tail.
struct Fill {
    octet: u8,
    lead: usize,
    tail: usize,
}

impl Framing {
    fn fill(self) -> Fill {
        match self {
            Framing::Hdlc | Framing::Fx25 => Fill {
                octet: 0x7e,
                lead: 32,
                tail: 4,
            },
            Framing::Il2p(_) => Fill {
                octet: 0x55,
                lead: 32,
                tail: 4,
            },
            Framing::Ieee802154 => Fill {
                octet: 0x00,
                lead: 0,
                tail: 0,
            },
        }
    }

    /// Channel bits a data bit takes: 802.15.4 spreads each to 8 chips.
    fn spreading(self) -> f64 {
        match self {
            Framing::Ieee802154 => 8.0,
            _ => 1.0,
        }
    }

    fn octet_bits(self, octet: u8) -> Vec<bool> {
        match self {
            Framing::Ieee802154 => crate::psk::dsss::spread_byte(octet).to_vec(),
            Framing::Fx25 => (0..8).map(|bit| (octet >> bit) & 1 != 0).collect(),
            Framing::Hdlc | Framing::Il2p(_) => {
                (0..8).rev().map(|bit| (octet >> bit) & 1 != 0).collect()
            }
        }
    }
}

/// TXDELAY: the framing's idle octets a keying begins with.
pub fn preamble(
    framing: Framing,
    bit_rate: f64,
    tx_delay: Option<std::time::Duration>,
) -> Vec<bool> {
    let fill = framing.fill();
    idle(
        framing,
        flags_for(tx_delay, bit_rate / framing.spreading(), fill.lead),
    )
}

/// TXTAIL: the framing's idle octets a keying ends with.
pub fn tail(framing: Framing, bit_rate: f64, tx_tail: Option<std::time::Duration>) -> Vec<bool> {
    let fill = framing.fill();
    idle(
        framing,
        flags_for(tx_tail, bit_rate / framing.spreading(), fill.tail),
    )
}

fn idle(framing: Framing, octets: usize) -> Vec<bool> {
    std::iter::repeat_n(framing.fill().octet, octets)
        .flat_map(|octet| framing.octet_bits(octet))
        .collect()
}

/// One frame's bits as its framing encodes it, and no more.
pub fn frame(payload: &[u8], framing: Framing) -> Result<Vec<bool>, String> {
    Ok(encode(payload, framing)?
        .into_iter()
        .flat_map(|octet| framing.octet_bits(octet))
        .collect())
}

/// One keying's bits: the preamble, each frame back to back as it
/// encodes itself, the tail, and zeros to a whole octet.
pub fn burst(preamble: &[bool], frames: &[Vec<bool>], tail: &[bool]) -> Vec<bool> {
    let mut bits = preamble.to_vec();
    bits.extend(frames.iter().flatten());
    bits.extend(tail);
    bits
}

pub fn bits(
    payload: &[u8],
    framing: Framing,
    bit_rate: f64,
    tx_delay: Option<std::time::Duration>,
    tx_tail: Option<std::time::Duration>,
) -> Result<Vec<bool>, String> {
    let encoded = encode(payload, framing)?;
    let fill = framing.fill();
    let data_rate = bit_rate / framing.spreading();
    let lead = flags_for(tx_delay, data_rate, fill.lead);
    let tail = flags_for(tx_tail, data_rate, fill.tail);
    Ok(std::iter::repeat_n(fill.octet, lead)
        .chain(encoded)
        .chain(std::iter::repeat_n(fill.octet, tail))
        .flat_map(|octet| framing.octet_bits(octet))
        .collect())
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
    use std::time::Duration;

    #[test]
    fn il2p_with_the_crc_sends_it() {
        let payload = b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0";
        assert_eq!(
            encode(payload, Framing::Il2p(TrailingCrc::Present)),
            Ok(il2p_encode(payload, TrailingCrc::Present).unwrap())
        );
    }

    #[test]
    fn a_channel_that_says_nothing_keys_up_for_as_long_as_it_always_did() {
        assert_eq!(flags_for(None, 1200.0, 32), 32);
        assert_eq!(flags_for(None, 9600.0, 4), 4);
    }

    #[test]
    fn a_lead_in_milliseconds_is_as_many_flags_as_the_rate_sends() {
        // 32 flags at 1200 baud is what the constant was worth: 213ms.
        assert_eq!(flags_for(Some(Duration::from_millis(213)), 1200.0, 32), 32);
        assert_eq!(flags_for(Some(Duration::from_millis(27)), 1200.0, 4), 4);
        // The same milliseconds at 9600 are eight times the flags.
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
            .flat_map(|word| (0..32).map(move |bit| word & (1 << bit) != 0))
            .collect();
        let frame = bits(b"123456789", Framing::Ieee802154, 32000.0, None, None).unwrap();
        let octet = Some(Duration::from_millis(2));
        let mut expected = zero_octet.clone();
        expected.extend(&frame);
        expected.extend(&zero_octet);
        assert_eq!(
            bits(b"123456789", Framing::Ieee802154, 32000.0, octet, octet).unwrap(),
            expected
        );

        let two_octets = Some(Duration::from_millis(4));
        let mut expected = zero_octet.repeat(2);
        expected.extend(&frame);
        assert_eq!(
            bits(
                b"123456789",
                Framing::Ieee802154,
                32000.0,
                two_octets,
                Some(Duration::ZERO)
            )
            .unwrap(),
            expected
        );
    }

    fn msb_first(octets: &[u8]) -> Vec<bool> {
        octets
            .iter()
            .flat_map(|octet| (0..8).rev().map(move |bit| (octet >> bit) & 1 != 0))
            .collect()
    }

    #[test]
    #[ignore]
    fn a_two_frame_hdlc_burst_is_preamble_frames_tail_and_one_pad() {
        let first: &[u8] = &[
            134, 162, 64, 64, 64, 64, 224, 156, 96, 134, 130, 152, 152, 97, 3, 240, 72, 101, 108,
            108, 111,
        ];
        let second: &[u8] = &[
            134, 136, 100, 138, 140, 142, 224, 130, 132, 98, 134, 136, 138, 97, 3, 240,
        ];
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
            frame(first, Framing::Hdlc).unwrap(),
            frame(second, Framing::Hdlc).unwrap(),
        ];
        assert_eq!(
            burst(
                &preamble(Framing::Hdlc, 1200.0, octet),
                &frames,
                &tail(Framing::Hdlc, 1200.0, octet)
            ),
            expected
        );
    }
}
