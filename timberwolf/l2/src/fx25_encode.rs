//! FX.25 encoder.
//!
//! Wraps an HDLC frame in a Reed-Solomon coded FX.25 block:
//! [Correlation Tag (8 bytes)] [HDLC frame padded to k_radio] [RS check bytes]
//!
//! The caller provides the raw HDLC frame, already bit-stuffed and with its
//! flags and FCS.

use crate::fx25::{TAGS, TagDef};
use crate::rs::RsCodec;

/// Select the FX.25 tag for an HDLC frame of `frame_len` bytes.
///
/// Of the tags whose data capacity (k_radio) is at least `frame_len`, this
/// returns the one with the fewest check bytes, and of those the one with
/// the smallest block.  Returns `None` if no tag is large enough.
pub fn select_tag(frame_len: usize) -> Option<&'static TagDef> {
    TAGS.iter().filter(|t| t.k_radio >= frame_len).min_by_key(|t| (t.check_bytes, t.n_radio))
}

/// Encode an HDLC frame into an FX.25 block.
///
/// Returns the complete FX.25 block: 8-byte correlation tag + RS-encoded
/// data (padded HDLC frame + check bytes).
///
/// The input `hdlc_frame` should be the raw HDLC bytes (flag + bit-stuffed
/// data + FCS + flag), as produced by `hdlc_encode()`.
pub fn fx25_encode(hdlc_frame: &[u8]) -> Result<Vec<u8>, Fx25EncodeError> {
    let tag =
        select_tag(hdlc_frame.len()).ok_or(Fx25EncodeError::FrameTooLarge(hdlc_frame.len()))?;

    // Pad the HDLC frame with zeros to k_radio bytes.  FX.25 packs bits LSB
    // first and `hdlc_encode` packs them MSB first, so each byte is
    // reversed.
    let mut data = vec![0u8; tag.k_radio];
    for (radio, packed) in data.iter_mut().zip(hdlc_frame) {
        *radio = packed.reverse_bits();
    }

    let rs = RsCodec::fx25(tag.check_bytes);
    let check = rs.encode(&data);

    let mut output = Vec::with_capacity(8 + tag.n_radio);
    output.extend_from_slice(&tag.value.to_le_bytes());
    output.extend_from_slice(&data);
    output.extend_from_slice(&check);

    debug_assert_eq!(output.len(), 8 + tag.n_radio);

    Ok(output)
}

/// FX.25 encoding errors.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Fx25EncodeError {
    #[error("HDLC frame too large ({0} bytes) for any FX.25 tag")]
    FrameTooLarge(usize),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_tag_small_frame() {
        // A 20-byte HDLC frame should fit in the smallest tags.
        let tag = select_tag(20).unwrap();
        assert!(tag.k_radio >= 20);
        assert_eq!(tag.check_bytes, 16); // the tags with the fewest check bytes
    }

    #[test]
    fn select_tag_large_frame() {
        // A 200-byte frame should use a 239-byte tag.
        let tag = select_tag(200).unwrap();
        assert!(tag.k_radio >= 200);
    }

    #[test]
    fn select_tag_too_large() {
        // The largest k_radio is 239 (tag 0x01).
        assert!(select_tag(240).is_none());
    }

    #[test]
    fn encode_round_trip() {
        let hdlc_frame = vec![0x7E, 0xAA, 0xBB, 0xCC, 0xDD, 0x7E];
        let encoded = fx25_encode(&hdlc_frame).unwrap();

        // First 8 bytes are the correlation tag.
        let tag_bytes = &encoded[..8];
        let tag_value = u64::from_le_bytes(tag_bytes.try_into().unwrap());

        let tag = crate::fx25::match_tag(tag_value).expect("tag should match");
        assert!(tag.k_radio >= hdlc_frame.len());

        // Total length: 8 (tag) + n_radio.
        assert_eq!(encoded.len(), 8 + tag.n_radio);
    }

    #[test]
    fn encode_decode_round_trip() {
        use crate::rs::RsCodec;

        let hdlc_frame = vec![0x7E, 0x01, 0x02, 0x03, 0x04, 0x05, 0x7E];
        let encoded = fx25_encode(&hdlc_frame).unwrap();

        // Split the encoded block into its tag and its RS block.
        let tag_value = u64::from_le_bytes(encoded[..8].try_into().unwrap());
        let tag = crate::fx25::match_tag(tag_value).unwrap();

        let rs_block = &encoded[8..];
        assert_eq!(rs_block.len(), tag.n_radio);

        let data_bytes = &rs_block[..tag.k_radio];
        let parity_bytes = &rs_block[tag.k_radio..];
        let k_full = 255 - tag.check_bytes;

        // The 255-byte codeword is [data | zero fill | parity], as in the
        // FX.25 decoder.
        let rs = RsCodec::fx25(tag.check_bytes);
        let mut block255 = [0u8; 255];
        block255[..tag.k_radio].copy_from_slice(data_bytes);
        // The fill in [k_radio..k_full] is already zero.
        block255[k_full..].copy_from_slice(parity_bytes);

        let corrections = rs.decode(&mut block255, tag.k_radio..k_full).unwrap();
        assert_eq!(corrections, 0);

        // The recovered bytes are those of the HDLC frame, with the bits of
        // each byte reversed.
        let recovered = &block255[..hdlc_frame.len()];
        assert_eq!(recovered, &[0x7e, 0x80, 0x40, 0xc0, 0x20, 0xa0, 0x7e]);
    }
}
