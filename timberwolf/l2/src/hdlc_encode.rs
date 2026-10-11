//! HDLC encoder: raw frame bytes to bit-stuffed HDLC byte sequence.
//!
//! Computes the CRC-16/ISO-HDLC FCS, bit-reverses each byte (matching the
//! MSB-first over-the-air convention used by the JS reference encoder),
//! applies bit stuffing, and wraps the result in opening and closing flags.

use crate::fcs::{crc16_hdlc, reverse_bits};
use crate::hdlc::{HdlcError, Stuffer};

/// Encode a raw frame into an HDLC bit sequence, as [`hdlc_encode`]
/// does, and return how many bits it is: the closing flag's last bit
/// ends it, before the zeros that pad `buf`'s last byte.
///
/// # Errors
/// Returns [`HdlcError::EncodeBufTooSmall`] if `buf` is too small for the
/// encoded output.
pub fn hdlc_encode_bits(frame: &[u8], buf: &mut [u8]) -> Result<usize, HdlcError> {
    let len = hdlc_encode(frame, buf)?;
    let last = buf[..len]
        .iter()
        .rposition(|&octet| octet != 0)
        .expect("an HDLC frame ends with a closing flag");
    Ok(last * 8 + 8 - buf[last].trailing_zeros() as usize + 1)
}

/// Encode a raw frame into an HDLC byte sequence.
///
/// The output is written into `buf` and includes opening flag, bit-stuffed
/// and bit-reversed frame data with appended FCS, and closing flag. Returns
/// the number of bytes written.
///
/// # Errors
/// Returns [`HdlcError::EncodeBufTooSmall`] if `buf` is too small for the
/// encoded output.
pub fn hdlc_encode(frame: &[u8], buf: &mut [u8]) -> Result<usize, HdlcError> {
    let mut writer = BitWriter::new(buf);

    // Opening flag (written as a literal byte, no bit stuffing).
    writer.write_byte(0x7E)?;

    // Compute FCS on the original (unreversed) frame bytes.
    let fcs = crc16_hdlc(frame);

    // Build the payload: bit-reversed frame bytes + FCS bytes (also bit-reversed).
    // The FCS is little-endian in the standard, so low byte first.
    let fcs_lo = (fcs & 0xFF) as u8;
    let fcs_hi = (fcs >> 8) as u8;

    // Bit-reverse each frame byte and each FCS byte, then bit-stuff MSB-first.
    let mut stuffer = Stuffer::default();
    for &orig_byte in frame.iter().chain(&[fcs_lo, fcs_hi]) {
        let reversed = reverse_bits(orig_byte);
        for bit_idx in (0..8).rev() {
            let bit = (reversed >> bit_idx) & 1 != 0;
            writer.write_bit(bit)?;
            if stuffer.zero_after(bit) {
                writer.write_bit(false)?;
            }
        }
    }

    // Closing flag: 0 + 6 ones + 0 = 0x7E.
    // We need to emit the closing flag bit by bit so it merges with
    // the partial byte in the writer.
    writer.write_bit(false)?;
    for _ in 0..6 {
        writer.write_bit(true)?;
    }
    writer.write_bit(false)?;

    // Flush any partial byte (pad with zeros on the right).
    writer.flush()
}

/// MSB-first bit writer into a byte buffer.
struct BitWriter<'a> {
    buf: &'a mut [u8],
    byte_pos: usize,
    current_byte: u8,
    bit_pos: u8, // 0..8, number of bits written into current_byte
}

impl<'a> BitWriter<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buf,
            byte_pos: 0,
            current_byte: 0,
            bit_pos: 0,
        }
    }

    /// Write a single bit (MSB-first within each byte).
    fn write_bit(&mut self, bit: bool) -> Result<(), HdlcError> {
        self.current_byte = (self.current_byte << 1) | u8::from(bit);
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.emit_byte()?;
        }
        Ok(())
    }

    /// Write a literal byte (used for the opening flag, bypasses bit stuffing).
    fn write_byte(&mut self, byte: u8) -> Result<(), HdlcError> {
        // The opening flag is always byte-aligned.
        debug_assert_eq!(self.bit_pos, 0, "write_byte called mid-bit");
        if self.byte_pos >= self.buf.len() {
            return Err(HdlcError::EncodeBufTooSmall {
                needed: self.byte_pos + 1,
                available: self.buf.len(),
            });
        }
        self.buf[self.byte_pos] = byte;
        self.byte_pos += 1;
        Ok(())
    }

    /// Flush any partial byte and return the total number of bytes written.
    fn flush(mut self) -> Result<usize, HdlcError> {
        if self.bit_pos > 0 {
            // Pad remaining bits with zeros (shift left to fill the byte).
            self.current_byte <<= 8 - self.bit_pos;
            self.emit_byte()?;
        }
        Ok(self.byte_pos)
    }

    fn emit_byte(&mut self) -> Result<(), HdlcError> {
        if self.byte_pos >= self.buf.len() {
            return Err(HdlcError::EncodeBufTooSmall {
                needed: self.byte_pos + 1,
                available: self.buf.len(),
            });
        }
        self.buf[self.byte_pos] = self.current_byte;
        self.byte_pos += 1;
        self.current_byte = 0;
        self.bit_pos = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::hdlc::HdlcDecoder;

    fn written(bits: &[bool], buf: &mut [u8]) -> Result<usize, HdlcError> {
        let mut writer = BitWriter::new(buf);
        bits.iter()
            .try_for_each(|&bit| writer.write_bit(bit))
            .and_then(|()| writer.flush())
    }

    fn packed(bits: &[bool]) -> Vec<u8> {
        bits.chunks(8)
            .map(|byte| {
                (0..8).fold(0, |packed, index| {
                    packed << 1 | u8::from(byte.get(index) == Some(&true))
                })
            })
            .collect()
    }

    fn packs_most_significant_first_into_a_buffer_that_holds_them(bits: &[bool], room: usize) {
        let mut buf = vec![0u8; room];
        let needed = bits.len().div_ceil(8);
        match written(bits, &mut buf) {
            Ok(len) => {
                assert_eq!(len, needed, "{bits:?} into {room}");
                assert_eq!(buf[..len], packed(bits), "{bits:?} into {room}");
            }
            Err(HdlcError::EncodeBufTooSmall { needed, available }) => {
                assert!(room < bits.len().div_ceil(8), "{bits:?} into {room}");
                assert_eq!(
                    (needed, available),
                    (room + 1, room),
                    "{bits:?} into {room}"
                );
            }
            Err(error) => panic!("{error} for {bits:?} into {room}"),
        }
    }

    #[test]
    fn every_run_of_up_to_sixteen_bits_packs_into_a_buffer_that_holds_them() {
        for count in 0..=16 {
            for run in 0..1u32 << count {
                let bits: Vec<bool> = (0..count).map(|bit| run >> bit & 1 == 1).collect();
                for room in 0..=2 {
                    packs_most_significant_first_into_a_buffer_that_holds_them(&bits, room);
                }
            }
        }
    }

    #[test]
    fn nine_bits_pack_into_two_bytes_padded_with_zeros() {
        let bits = [true, false, true, true, false, false, true, false, true];
        let mut buf = [0xFF; 3];
        assert_eq!(written(&bits, &mut buf).unwrap(), 2);
        assert_eq!(buf, [0xB2, 0x80, 0xFF]);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn bits_pack_most_significant_first_into_a_buffer_that_holds_them(
            bits in prop::collection::vec(any::<bool>(), 0..=2048),
            room in 0..=260usize,
        ) {
            packs_most_significant_first_into_a_buffer_that_holds_them(&bits, room);
        }
    }

    /// Encode then decode, assert round-trip equality.
    fn round_trip(payload: &[u8]) {
        let mut encode_buf = [0u8; 8192];
        let encoded_len = hdlc_encode(payload, &mut encode_buf).expect("encode failed");

        let mut decoder = HdlcDecoder::new();
        let mut decode_buf = [0u8; 4096];

        let mut result = None;
        for &byte in &encode_buf[..encoded_len] {
            for bit_idx in (0..8).rev() {
                let bit = (byte >> bit_idx) & 1 != 0;
                if let Some(frame) = decoder
                    .push_bit(bit, &mut decode_buf)
                    .expect("decode error")
                {
                    result = Some(frame);
                }
            }
        }

        let frame = result.expect("no frame decoded after round-trip");
        assert_eq!(frame.as_ref(), payload, "round-trip mismatch");
    }

    #[test]
    fn an_encoded_frame_is_as_many_bits_as_up_to_its_closing_flag() {
        let mut buf = [0u8; 64];
        let aligned: &[u8] = &[
            134, 162, 64, 64, 64, 64, 224, 156, 96, 134, 130, 152, 152, 97, 3, 240, 72, 101, 108,
            108, 111,
        ];
        assert_eq!(hdlc_encode_bits(aligned, &mut buf).unwrap(), 200);
        let padded: &[u8] = &[
            134, 136, 100, 138, 140, 142, 224, 130, 132, 98, 134, 136, 138, 97, 3, 240,
        ];
        assert_eq!(hdlc_encode_bits(padded, &mut buf).unwrap(), 161);
    }

    #[test]
    fn round_trip_hello() {
        // Use the first test vector's ax25_bytes.
        let ax25: &[u8] = &[
            134, 162, 64, 64, 64, 64, 224, 156, 96, 134, 130, 152, 152, 97, 3, 240, 72, 101, 108,
            108, 111,
        ];
        round_trip(ax25);
    }

    #[test]
    fn round_trip_all_test_vectors() {
        let json_str = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../testdata/hdlc-vectors.json"
        ))
        .expect("failed to read test vectors");
        let vectors: Vec<serde_json::Value> =
            serde_json::from_str(&json_str).expect("failed to parse test vectors");

        for (i, v) in vectors.iter().enumerate() {
            let description = v["description"].as_str().unwrap();
            let ax25_bytes: Vec<u8> = v["ax25_bytes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_u64().unwrap() as u8)
                .collect();

            let mut encode_buf = [0u8; 8192];
            let encoded_len = hdlc_encode(&ax25_bytes, &mut encode_buf).unwrap();

            let expected_hdlc: Vec<u8> = v["hdlc_bytes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_u64().unwrap() as u8)
                .collect();

            assert_eq!(
                &encode_buf[..encoded_len],
                expected_hdlc.as_slice(),
                "vector {i} ({description}): encoded HDLC mismatch"
            );
        }
    }

    #[test]
    fn round_trip_all_zeros() {
        // 32 zero bytes payload — no bit stuffing needed.
        let payload = [0u8; 32];
        // Build a minimal AX.25-like frame (at least MIN_FRAME_LEN = 15 bytes).
        let mut frame = vec![0u8; 14];
        frame[13] |= 0x01; // end-of-address marker
        frame.extend_from_slice(&payload);
        round_trip(&frame);
    }

    #[test]
    fn round_trip_all_ones() {
        // Maximum bit stuffing.
        let mut frame = vec![0xFFu8; 48];
        frame[13] |= 0x01;
        round_trip(&frame);
    }

    #[test]
    fn encode_buf_too_small() {
        let payload = [0u8; 100];
        let mut tiny_buf = [0u8; 4];
        let result = hdlc_encode(&payload, &mut tiny_buf);
        assert!(matches!(
            result,
            Err(HdlcError::EncodeBufTooSmall {
                needed: 5,
                available: 4
            })
        ));
    }

    #[test]
    fn an_empty_buffer_has_no_room_for_the_opening_flag() {
        assert!(matches!(
            hdlc_encode(&[0u8; 20], &mut []),
            Err(HdlcError::EncodeBufTooSmall {
                needed: 1,
                available: 0
            })
        ));
    }

    #[test]
    fn no_room_for_the_opening_flag_is_too_small() {
        assert!(matches!(
            hdlc_encode(&[0u8; 15], &mut []),
            Err(HdlcError::EncodeBufTooSmall {
                needed: 1,
                available: 0
            })
        ));
    }
}
