//! IL2P TX encoder.
//!
//! Encodes an AX.25 packet into an IL2P frame:
//! [Sync Word (3 bytes)] [Scrambled Header (15 bytes)] [Scrambled Payload Blocks] [CRC (4 bytes)]
//!
//! The header is Type 1, a translation of the AX.25 addresses, control and
//! PID, when every known decoder reconstructs that translation unchanged;
//! otherwise it is Type 0 and the payload holds the whole packet.  The
//! header embeds the payload byte count in bit 7 of bytes 2-11.  The
//! payload is segmented into near-equal blocks, each scrambled and then
//! RS-encoded.
//!
//! Design: [IL2P wire decoding](/docs/timberwolf/design/il2p-wire.md)

use crate::fcs::crc16_hdlc;
use crate::il2p::{
    BlockLayout, HEADER_NROOTS, MAX_PAYLOAD_BYTES, PAYLOAD_NROOTS, SYNC_WORD, TrailingCrc, hamming,
    header, scramble_block,
};
use crate::rs::RsCodec;

/// IL2P encoding errors.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Il2pEncodeError {
    #[error("transparent payload is empty")]
    EmptyPayload,
    #[error("payload too large: {0} bytes (max {MAX_PAYLOAD_BYTES})")]
    PayloadTooLarge(usize),
}

/// Scramble `data`, then append its RS parity over the scrambled bytes.
fn rs_block(data: &[u8], nroots: usize) -> Vec<u8> {
    let mut block = vec![0u8; data.len()];
    scramble_block(data, &mut block);
    let mut rs_input = vec![0u8; 255 - nroots];
    let pad = rs_input.len() - data.len();
    rs_input[pad..].copy_from_slice(&block);
    block.extend(RsCodec::new(nroots, 0, 1).encode(&rs_input));
    block
}

/// Encode an AX.25 packet into a complete IL2P frame (bytes on the wire).
///
/// The output includes the 3-byte sync word, scrambled header, scrambled
/// payload blocks and, when `crc` is present, the Hamming-coded CRC.
/// Ready to be converted to bits and modulated.
pub fn il2p_encode(packet: &[u8], crc: TrailingCrc) -> Result<Vec<u8>, Il2pEncodeError> {
    if packet.is_empty() {
        return Err(Il2pEncodeError::EmptyPayload);
    }
    let (header, payload) = header::encode(packet);
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(Il2pEncodeError::PayloadTooLarge(payload.len()));
    }

    let mut output = SYNC_WORD.to_be_bytes()[1..].to_vec();
    output.extend(rs_block(&header, HEADER_NROOTS));
    let mut blocks = payload;
    for size in BlockLayout::compute(payload.len())
        .into_iter()
        .flat_map(|layout| layout.sizes())
    {
        let (block, rest) = blocks.split_at(size);
        blocks = rest;
        output.extend(rs_block(block, PAYLOAD_NROOTS));
    }
    if crc == TrailingCrc::Present {
        output.extend(hamming::encode(crc16_hdlc(packet)));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::il2p::{HEADER_DATA_BYTES, HEADER_WIRE_BYTES, descramble_block};

    #[test]
    fn encode_small_payload() {
        let payload = b"Hello, IL2P!";
        let encoded = il2p_encode(payload, TrailingCrc::Absent).unwrap();

        // Should start with sync word.
        assert_eq!(encoded[0], 0xF1);
        assert_eq!(encoded[1], 0x5E);
        assert_eq!(encoded[2], 0x48);

        // Header is 15 bytes after sync.
        assert!(encoded.len() > 3 + HEADER_WIRE_BYTES);
    }

    #[test]
    fn header_contains_payload_length() {
        let payload = vec![0xAA; 100];
        let encoded = il2p_encode(&payload, TrailingCrc::Absent).unwrap();

        let header_rs = RsCodec::new(HEADER_NROOTS, 0, 1);
        let mut block255 = [0u8; 255];
        let pad = 255 - HEADER_WIRE_BYTES;
        block255[pad..].copy_from_slice(&encoded[3..3 + HEADER_WIRE_BYTES]);
        assert_eq!(header_rs.decode(&mut block255, 0..pad).unwrap(), 0);
        let mut header = [0u8; HEADER_DATA_BYTES];
        descramble_block(&block255[pad..255 - HEADER_NROOTS], &mut header);

        // Extract byte count from bit 7 of bytes 2-11.
        let count = header[2..12]
            .iter()
            .fold(0usize, |count, &byte| (count << 1) | usize::from(byte >> 7));
        assert_eq!(count, 100);
    }

    #[test]
    fn round_trip_with_decoder() {
        use crate::il2p::Il2pDecoder;

        let payload = b"Test IL2P round-trip";
        let encoded = il2p_encode(payload, TrailingCrc::Absent).unwrap();

        // Feed the encoded bytes bit-by-bit to the IL2P decoder.
        let mut decoder = Il2pDecoder::new(TrailingCrc::Absent);
        let result = encoded
            .iter()
            .flat_map(|&byte| (0..8).rev().map(move |bit_idx| (byte >> bit_idx) & 1 != 0))
            .find_map(|bit| decoder.push_bit(bit).unwrap());

        let frame = result.expect("decoder should produce a frame");
        assert_eq!(frame.data.as_ref(), payload);
    }

    #[test]
    fn empty_payload() {
        assert_eq!(
            format!("{:?}", il2p_encode(&[], TrailingCrc::Absent)),
            "Err(EmptyPayload)"
        );
    }

    #[test]
    fn rejects_too_large() {
        let big = vec![0u8; MAX_PAYLOAD_BYTES + 1];
        assert!(il2p_encode(&big, TrailingCrc::Absent).is_err());
    }

    #[test]
    fn an_empty_packet_is_not_encoded() {
        assert!(matches!(
            il2p_encode(&[], TrailingCrc::Absent),
            Err(Il2pEncodeError::EmptyPayload)
        ));
    }

    #[test]
    fn a_trailing_crc_follows_the_blocks_hamming_coded() {
        let absent = il2p_encode(b"Test", TrailingCrc::Absent).unwrap();
        let present = il2p_encode(b"Test", TrailingCrc::Present).unwrap();
        assert_eq!(
            (present.len(), &present[..absent.len()]),
            (absent.len() + 4, &absent[..])
        );
        let mut decoder = crate::il2p::Il2pDecoder::new(TrailingCrc::Present);
        let frame = present
            .iter()
            .flat_map(|&byte| (0..8).rev().map(move |i| (byte >> i) & 1 != 0))
            .find_map(|bit| decoder.push_bit(bit).unwrap());
        assert_eq!(
            frame.map(|f| f.data),
            Some(bytes::Bytes::from_static(b"Test"))
        );
    }
}
