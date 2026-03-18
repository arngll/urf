//! IEEE 802.15.4 frame decoder and encoder: byte-stream to/from validated frames.
//!
//! Consumes bytes one at a time. The framing is length-delimited (not bit-stuffed):
//! preamble (4x 0x00) + SFD (0xA7) + length byte + payload + 2-byte FCS.
//! FCS is CRC-16/CCITT-FALSE over the payload, stored big-endian.

use bytes::Bytes;

use crate::fcs::crc16_ccitt_false;

/// SFD (Start Frame Delimiter) value for IEEE 802.15.4.
const SFD: u8 = 0xA7;

/// Maximum value of the length field (payload + FCS).
const MAX_PHY_LEN: u8 = 127;

/// Minimum value of the length field (1 byte payload + 2 bytes FCS).
const MIN_PHY_LEN: u8 = 3;

/// FCS length in bytes.
const FCS_LEN: usize = 2;

/// Preamble byte count in encoded frames.
const PREAMBLE_LEN: usize = 4;

/// Overhead bytes in an encoded frame: preamble + SFD + length byte + FCS.
const ENCODE_OVERHEAD: usize = PREAMBLE_LEN + 1 + 1 + FCS_LEN;

/// Errors produced by the IEEE 802.15.4 decoder and encoder.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Ieee802154Error {
    /// The length field is out of the valid range [3, 127].
    #[error("invalid 802.15.4 length field: {len}")]
    InvalidLength { len: u8 },

    /// FCS (CRC-16/CCITT-FALSE) check failed.
    #[error("802.15.4 FCS mismatch")]
    FcsError,

    /// The caller-provided buffer is too small.
    #[error("buffer too small: need {needed}, have {available}")]
    BufferTooSmall { needed: usize, available: usize },
}

/// Internal decoder state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Waiting for at least one preamble byte (0x00).
    Preamble,
    /// Saw at least one 0x00; waiting for SFD (0xA7) or more preamble bytes.
    Sfd,
    /// Reading the length byte.
    Length,
    /// Collecting payload + FCS bytes.
    Data { remaining: u8 },
}

/// Byte-level IEEE 802.15.4 frame decoder.
///
/// Feed bytes one at a time via [`push_byte`](Ieee802154Decoder::push_byte).
/// When a complete, FCS-valid frame is assembled, the method returns
/// `Ok(Some(bytes))` containing the payload with FCS stripped.
pub struct Ieee802154Decoder {
    state: State,
    /// Write position in the caller's buffer.
    pos: usize,
    /// Total expected bytes (payload + FCS) from the length field.
    total_len: u8,
}

impl Ieee802154Decoder {
    /// Create a new decoder waiting for preamble.
    pub fn new() -> Self {
        Self {
            state: State::Preamble,
            pos: 0,
            total_len: 0,
        }
    }

    /// Feed one byte into the decoder.
    ///
    /// # Arguments
    /// * `byte` -- the next byte from the wire.
    /// * `buf` -- caller-owned assembly buffer for frame data (payload + FCS).
    ///
    /// # Returns
    /// * `Ok(Some(bytes))` -- a complete, FCS-valid frame (payload only, FCS stripped).
    /// * `Ok(None)` -- no complete frame yet; keep feeding bytes.
    /// * `Err(Ieee802154Error)` -- invalid length or FCS failure.
    pub fn push_byte(
        &mut self,
        byte: u8,
        buf: &mut [u8],
    ) -> Result<Option<Bytes>, Ieee802154Error> {
        match self.state {
            State::Preamble => {
                if byte == 0x00 {
                    self.state = State::Sfd;
                }
                // Non-zero bytes are ignored while hunting for preamble.
                Ok(None)
            }
            State::Sfd => {
                if byte == 0x00 {
                    // More preamble bytes -- stay in SFD state.
                    Ok(None)
                } else if byte == SFD {
                    self.state = State::Length;
                    Ok(None)
                } else {
                    // Unexpected byte -- reset to preamble hunt.
                    self.state = State::Preamble;
                    Ok(None)
                }
            }
            State::Length => {
                if !(MIN_PHY_LEN..=MAX_PHY_LEN).contains(&byte) {
                    self.reset();
                    return Err(Ieee802154Error::InvalidLength { len: byte });
                }
                let needed = usize::from(byte);
                if buf.len() < needed {
                    self.reset();
                    return Err(Ieee802154Error::BufferTooSmall {
                        needed,
                        available: buf.len(),
                    });
                }
                self.total_len = byte;
                self.pos = 0;
                self.state = State::Data { remaining: byte };
                Ok(None)
            }
            State::Data { remaining } => {
                buf[self.pos] = byte;
                self.pos += 1;
                let remaining = remaining - 1;
                if remaining == 0 {
                    self.finish_frame(buf)
                } else {
                    self.state = State::Data { remaining };
                    Ok(None)
                }
            }
        }
    }

    /// Validate FCS and return the payload on success.
    fn finish_frame(&mut self, buf: &[u8]) -> Result<Option<Bytes>, Ieee802154Error> {
        let total = usize::from(self.total_len);
        let payload_len = total - FCS_LEN;
        let payload = &buf[..payload_len];
        let fcs_hi = buf[payload_len];
        let fcs_lo = buf[payload_len + 1];
        let wire_fcs = u16::from(fcs_hi) << 8 | u16::from(fcs_lo);

        let computed_fcs = crc16_ccitt_false(payload);

        self.reset();

        if wire_fcs != computed_fcs {
            return Err(Ieee802154Error::FcsError);
        }

        Ok(Some(Bytes::copy_from_slice(payload)))
    }

    /// Reset to the initial preamble-hunting state.
    fn reset(&mut self) {
        self.state = State::Preamble;
        self.pos = 0;
        self.total_len = 0;
    }
}

impl Default for Ieee802154Decoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Encode a payload into an IEEE 802.15.4 PHY frame.
///
/// Writes into `buf`: 4-byte preamble (0x00) + SFD (0xA7) + length byte +
/// payload + 2-byte FCS (CRC-16/CCITT-FALSE, big-endian). Returns the total
/// number of bytes written.
pub struct Ieee802154Encoder;

impl Ieee802154Encoder {
    /// Encode `payload` into `buf`.
    ///
    /// # Errors
    /// * [`Ieee802154Error::InvalidLength`] if payload is empty or exceeds 125 bytes.
    /// * [`Ieee802154Error::BufferTooSmall`] if `buf` cannot hold the encoded frame.
    pub fn encode(payload: &[u8], buf: &mut [u8]) -> Result<usize, Ieee802154Error> {
        let phy_len = payload.len() + FCS_LEN;
        if phy_len < usize::from(MIN_PHY_LEN) || phy_len > usize::from(MAX_PHY_LEN) {
            // Payload too large or empty (0 payload + 2 FCS = 2 < 3).
            return Err(Ieee802154Error::InvalidLength { len: phy_len as u8 });
        }

        let total = ENCODE_OVERHEAD + payload.len();
        if buf.len() < total {
            return Err(Ieee802154Error::BufferTooSmall {
                needed: total,
                available: buf.len(),
            });
        }

        // Preamble: 4 bytes of 0x00.
        buf[0] = 0x00;
        buf[1] = 0x00;
        buf[2] = 0x00;
        buf[3] = 0x00;

        // SFD.
        buf[4] = SFD;

        // Length (payload + FCS).
        buf[5] = phy_len as u8;

        // Payload.
        let payload_start = 6;
        buf[payload_start..payload_start + payload.len()].copy_from_slice(payload);

        // FCS: CRC-16/CCITT-FALSE over payload, big-endian.
        let fcs = crc16_ccitt_false(payload);
        buf[payload_start + payload.len()] = (fcs >> 8) as u8;
        buf[payload_start + payload.len() + 1] = (fcs & 0xFF) as u8;

        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed an encoded frame into the decoder byte-by-byte.
    fn decode_frame(wire: &[u8]) -> Result<Option<Bytes>, Ieee802154Error> {
        let mut decoder = Ieee802154Decoder::new();
        let mut buf = [0u8; 256];
        for &byte in wire {
            if let Some(frame) = decoder.push_byte(byte, &mut buf)? {
                return Ok(Some(frame));
            }
        }
        Ok(None)
    }

    // -- Round-trip tests --

    #[test]
    fn round_trip_single_byte_payload() {
        let payload = [0x42];
        let mut wire = [0u8; 64];
        let len = Ieee802154Encoder::encode(&payload, &mut wire).unwrap();

        let frame = decode_frame(&wire[..len])
            .unwrap()
            .expect("no frame decoded");
        assert_eq!(frame.as_ref(), &payload);
    }

    #[test]
    fn round_trip_max_payload() {
        // Max payload: 127 - 2 = 125 bytes.
        let payload: Vec<u8> = (0..125).map(|i| (i & 0xFF) as u8).collect();
        let mut wire = [0u8; 256];
        let len = Ieee802154Encoder::encode(&payload, &mut wire).unwrap();

        let frame = decode_frame(&wire[..len])
            .unwrap()
            .expect("no frame decoded");
        assert_eq!(frame.as_ref(), payload.as_slice());
    }

    #[test]
    fn round_trip_medium_payload() {
        let payload = b"Hello, 802.15.4!";
        let mut wire = [0u8; 64];
        let len = Ieee802154Encoder::encode(payload, &mut wire).unwrap();

        let frame = decode_frame(&wire[..len])
            .unwrap()
            .expect("no frame decoded");
        assert_eq!(frame.as_ref(), payload.as_slice());
    }

    #[test]
    fn round_trip_all_zeros() {
        let payload = [0x00; 50];
        let mut wire = [0u8; 128];
        let len = Ieee802154Encoder::encode(&payload, &mut wire).unwrap();

        let frame = decode_frame(&wire[..len])
            .unwrap()
            .expect("no frame decoded");
        assert_eq!(frame.as_ref(), &payload);
    }

    #[test]
    fn round_trip_all_ones() {
        let payload = [0xFF; 50];
        let mut wire = [0u8; 128];
        let len = Ieee802154Encoder::encode(&payload, &mut wire).unwrap();

        let frame = decode_frame(&wire[..len])
            .unwrap()
            .expect("no frame decoded");
        assert_eq!(frame.as_ref(), &payload);
    }

    // -- Empty payload (error) --

    #[test]
    fn encode_empty_payload_errors() {
        let mut wire = [0u8; 64];
        let result = Ieee802154Encoder::encode(&[], &mut wire);
        assert!(
            matches!(result, Err(Ieee802154Error::InvalidLength { len: 2 })),
            "expected InvalidLength for empty payload, got {result:?}"
        );
    }

    // -- Payload too large --

    #[test]
    fn encode_payload_too_large() {
        let payload = [0u8; 126]; // 126 + 2 = 128 > 127
        let mut wire = [0u8; 256];
        let result = Ieee802154Encoder::encode(&payload, &mut wire);
        assert!(
            matches!(result, Err(Ieee802154Error::InvalidLength { len: 128 })),
            "expected InvalidLength for oversized payload, got {result:?}"
        );
    }

    // -- Invalid length byte in decoder --

    #[test]
    fn decoder_invalid_length_too_large() {
        // Preamble + SFD + invalid length (128).
        let wire = [0x00, 0x00, 0x00, 0x00, 0xA7, 128];
        let result = decode_frame(&wire);
        assert!(
            matches!(result, Err(Ieee802154Error::InvalidLength { len: 128 })),
            "expected InvalidLength(128), got {result:?}"
        );
    }

    #[test]
    fn decoder_invalid_length_too_small() {
        // length = 2 (needs at least 3).
        let wire = [0x00, 0x00, 0x00, 0x00, 0xA7, 2];
        let result = decode_frame(&wire);
        assert!(
            matches!(result, Err(Ieee802154Error::InvalidLength { len: 2 })),
            "expected InvalidLength(2), got {result:?}"
        );
    }

    #[test]
    fn decoder_invalid_length_zero() {
        let wire = [0x00, 0x00, 0x00, 0x00, 0xA7, 0];
        let result = decode_frame(&wire);
        assert!(
            matches!(result, Err(Ieee802154Error::InvalidLength { len: 0 })),
            "expected InvalidLength(0), got {result:?}"
        );
    }

    // -- FCS corruption --

    #[test]
    fn fcs_corruption_detected() {
        let payload = b"test data";
        let mut wire = [0u8; 64];
        let len = Ieee802154Encoder::encode(payload, &mut wire).unwrap();

        // Flip a bit in the FCS (last two bytes of the encoded frame).
        wire[len - 1] ^= 0x01;

        let result = decode_frame(&wire[..len]);
        assert!(
            matches!(result, Err(Ieee802154Error::FcsError)),
            "expected FcsError, got {result:?}"
        );
    }

    #[test]
    fn payload_corruption_detected() {
        let payload = b"test data";
        let mut wire = [0u8; 64];
        let len = Ieee802154Encoder::encode(payload, &mut wire).unwrap();

        // Flip a bit in the payload area (after preamble+SFD+length = 6 bytes).
        wire[7] ^= 0x80;

        let result = decode_frame(&wire[..len]);
        assert!(
            matches!(result, Err(Ieee802154Error::FcsError)),
            "expected FcsError, got {result:?}"
        );
    }

    // -- Multiple frames in sequence --

    #[test]
    fn multiple_frames_in_sequence() {
        let payloads: &[&[u8]] = &[b"frame1", b"frame2", b"frame3"];
        let mut wire = Vec::new();

        for payload in payloads {
            let mut buf = [0u8; 64];
            let len = Ieee802154Encoder::encode(payload, &mut buf).unwrap();
            wire.extend_from_slice(&buf[..len]);
        }

        let mut decoder = Ieee802154Decoder::new();
        let mut buf = [0u8; 256];
        let mut decoded_frames = Vec::new();

        for &byte in &wire {
            if let Some(frame) = decoder.push_byte(byte, &mut buf).unwrap() {
                decoded_frames.push(frame);
            }
        }

        assert_eq!(decoded_frames.len(), 3, "expected 3 frames");
        for (i, payload) in payloads.iter().enumerate() {
            assert_eq!(decoded_frames[i].as_ref(), *payload, "frame {i} mismatch");
        }
    }

    // -- Preamble tolerance --

    #[test]
    fn single_preamble_byte_works() {
        // Only 1 preamble byte instead of 4.
        let payload = [0xAB];
        let fcs = crc16_ccitt_false(&payload);
        let wire = [
            0x00, // single preamble byte
            SFD,
            0x03, // length = 1 + 2
            0xAB, // payload
            (fcs >> 8) as u8,
            (fcs & 0xFF) as u8,
        ];

        let frame = decode_frame(&wire).unwrap().expect("no frame decoded");
        assert_eq!(frame.as_ref(), &[0xAB]);
    }

    #[test]
    fn ten_preamble_bytes_works() {
        let payload = [0xCD];
        let fcs = crc16_ccitt_false(&payload);
        let mut wire = vec![0x00; 10]; // 10 preamble bytes
        wire.push(SFD);
        wire.push(0x03); // length = 1 + 2
        wire.push(0xCD);
        wire.push((fcs >> 8) as u8);
        wire.push((fcs & 0xFF) as u8);

        let frame = decode_frame(&wire).unwrap().expect("no frame decoded");
        assert_eq!(frame.as_ref(), &[0xCD]);
    }

    // -- SFD rejection --

    #[test]
    fn non_sfd_after_preamble_resets() {
        // Preamble followed by a wrong SFD should reset, then a valid frame
        // should still decode.
        let payload = [0xEF];
        let fcs = crc16_ccitt_false(&payload);
        let wire = [
            0x00,
            0x00,
            0x00,
            0x00, // preamble
            0x55, // wrong SFD -- resets to Preamble state
            0x00,
            0x00,
            0x00,
            0x00, // new preamble
            SFD,  // correct SFD
            0x03, // length
            0xEF, // payload
            (fcs >> 8) as u8,
            (fcs & 0xFF) as u8,
        ];

        let frame = decode_frame(&wire).unwrap().expect("no frame decoded");
        assert_eq!(frame.as_ref(), &[0xEF]);
    }

    // -- Buffer too small --

    #[test]
    fn decode_buffer_too_small() {
        let payload = b"hello";
        let mut wire = [0u8; 64];
        let len = Ieee802154Encoder::encode(payload, &mut wire).unwrap();

        let mut decoder = Ieee802154Decoder::new();
        let mut tiny_buf = [0u8; 2]; // too small for 5 + 2 = 7 bytes
        let mut result = Ok(None);
        for &byte in &wire[..len] {
            match decoder.push_byte(byte, &mut tiny_buf) {
                Err(e) => {
                    result = Err(e);
                    break;
                }
                Ok(Some(f)) => {
                    result = Ok(Some(f));
                    break;
                }
                Ok(None) => {}
            }
        }
        assert!(
            matches!(
                result,
                Err(Ieee802154Error::BufferTooSmall {
                    needed: 7,
                    available: 2
                })
            ),
            "expected BufferTooSmall, got {result:?}"
        );
    }

    #[test]
    fn encode_buffer_too_small() {
        let payload = b"data";
        let mut tiny = [0u8; 4];
        let result = Ieee802154Encoder::encode(payload, &mut tiny);
        assert!(
            matches!(result, Err(Ieee802154Error::BufferTooSmall { .. })),
            "expected BufferTooSmall, got {result:?}"
        );
    }

    // -- Encoder output structure --

    #[test]
    fn encoded_frame_structure() {
        let payload = [0x01, 0x02, 0x03];
        let mut wire = [0u8; 64];
        let len = Ieee802154Encoder::encode(&payload, &mut wire).unwrap();

        // Total: 4 preamble + 1 SFD + 1 length + 3 payload + 2 FCS = 11.
        assert_eq!(len, 11);

        // Preamble.
        assert_eq!(&wire[0..4], &[0x00, 0x00, 0x00, 0x00]);

        // SFD.
        assert_eq!(wire[4], SFD);

        // Length = 3 payload + 2 FCS = 5.
        assert_eq!(wire[5], 5);

        // Payload.
        assert_eq!(&wire[6..9], &[0x01, 0x02, 0x03]);

        // FCS: CRC-16/CCITT-FALSE of [0x01, 0x02, 0x03], big-endian.
        let expected_fcs = crc16_ccitt_false(&[0x01, 0x02, 0x03]);
        assert_eq!(wire[9], (expected_fcs >> 8) as u8);
        assert_eq!(wire[10], (expected_fcs & 0xFF) as u8);
    }
}
