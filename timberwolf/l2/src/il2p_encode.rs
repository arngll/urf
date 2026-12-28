//! IL2P encoder.
//!
//! Encodes an AX.25 packet into an IL2P frame:
//! [Sync Word (3 bytes)] [Scrambled Header (15 bytes)] [Scrambled Payload Blocks] [CRC (4 bytes)]
//!
//! The header is Type 1 if every known decoder can reconstruct the packet
//! from it unchanged.  A Type 1 header is a translation of the AX.25
//! addresses, control and PID.  Otherwise the header is Type 0, and the
//! payload holds the whole packet.  The payload byte count is carried in
//! bit 7 of header bytes 2-11.  The payload is divided into blocks of
//! nearly equal size, and each block is scrambled and then RS-encoded.
//!
//! Design: [IL2P wire decoding](/docs/timberwolf/design/il2p-wire.md)

use urf_protocol::framing::IL2P_PAYLOAD;

use crate::fcs::X25;
use crate::il2p::{
    BlockLayout, FecLevelBit, HEADER_NROOTS, PAYLOAD_NROOTS, SYNC_WORD, TrailingCrc, hamming,
    header, scramble_block,
};
use crate::rs::RsCodec;

/// IL2P encoding errors.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Il2pEncodeError {
    #[error("transparent payload is empty")]
    EmptyPayload,
    #[error("payload too large: {0} bytes (max {IL2P_PAYLOAD})")]
    PayloadTooLarge(usize),
}

/// Scrambles `data` and appends the RS parity of the scrambled bytes.
fn rs_block(data: &[u8], check_symbols: usize) -> Vec<u8> {
    let mut block = vec![0u8; data.len()];
    scramble_block(data, &mut block);
    let mut rs_input = vec![0u8; 255 - check_symbols];
    let pad = rs_input.len() - data.len();
    rs_input[pad..].copy_from_slice(&block);
    block.extend(RsCodec::new(check_symbols, 0).encode(&rs_input));
    block
}

/// Encode an AX.25 packet into a complete IL2P frame (bytes on the wire).
///
/// The output is the 3-byte sync word, the scrambled header, the scrambled
/// payload blocks and, if `crc` is `Present`, the Hamming-coded CRC.
pub fn il2p_encode(
    packet: &[u8],
    crc: TrailingCrc,
    fec_level_bit: FecLevelBit,
) -> Result<Vec<u8>, Il2pEncodeError> {
    if packet.is_empty() {
        return Err(Il2pEncodeError::EmptyPayload);
    }
    let (header, payload) = header::encode(packet, fec_level_bit);
    if payload.len() > IL2P_PAYLOAD {
        return Err(Il2pEncodeError::PayloadTooLarge(payload.len()));
    }

    let mut output = SYNC_WORD.to_be_bytes()[1..].to_vec();
    output.extend(rs_block(&header, HEADER_NROOTS));
    let mut blocks = payload;
    for size in BlockLayout::compute(payload.len()).into_iter().flat_map(|layout| layout.sizes()) {
        let (block, rest) = blocks.split_at(size);
        blocks = rest;
        output.extend(rs_block(block, PAYLOAD_NROOTS));
    }
    if crc == TrailingCrc::Present {
        output.extend(hamming::encode(X25.checksum(packet)));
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
        let encoded = il2p_encode(payload, TrailingCrc::Absent, FecLevelBit::Clear).unwrap();

        assert_eq!(encoded[0], 0xF1);
        assert_eq!(encoded[1], 0x5E);
        assert_eq!(encoded[2], 0x48);

        // Header is 15 bytes after sync.
        assert!(encoded.len() > 3 + HEADER_WIRE_BYTES);
    }

    #[test]
    fn header_contains_payload_length() {
        let payload = vec![0xAA; 100];
        let encoded = il2p_encode(&payload, TrailingCrc::Absent, FecLevelBit::Clear).unwrap();

        let header_rs = RsCodec::new(HEADER_NROOTS, 0);
        let mut block255 = [0u8; 255];
        let pad = 255 - HEADER_WIRE_BYTES;
        block255[pad..].copy_from_slice(&encoded[3..3 + HEADER_WIRE_BYTES]);
        assert_eq!(header_rs.decode(&mut block255, 0..pad).unwrap(), 0);
        let mut header = [0u8; HEADER_DATA_BYTES];
        descramble_block(&block255[pad..255 - HEADER_NROOTS], &mut header);

        // Extract byte count from bit 7 of bytes 2-11.
        let count =
            header[2..12].iter().fold(0usize, |count, &byte| (count << 1) | usize::from(byte >> 7));
        assert_eq!(count, 100);
    }

    #[test]
    fn round_trip_with_decoder() {
        use crate::il2p::Il2pDecoder;

        let payload = b"Test IL2P round-trip";
        let encoded = il2p_encode(payload, TrailingCrc::Absent, FecLevelBit::Clear).unwrap();

        let mut decoder = Il2pDecoder::new(TrailingCrc::Absent);
        let result =
            crate::bits::msb_first(&encoded).find_map(|bit| decoder.push_bit(bit).unwrap());

        let frame = result.expect("decoder should produce a frame");
        assert_eq!(frame.data.as_ref(), payload);
    }

    #[test]
    fn empty_payload() {
        assert_eq!(
            format!("{:?}", il2p_encode(&[], TrailingCrc::Absent, FecLevelBit::Clear)),
            "Err(EmptyPayload)"
        );
    }

    #[test]
    fn rejects_too_large() {
        let big = vec![0u8; IL2P_PAYLOAD + 1];
        assert!(il2p_encode(&big, TrailingCrc::Absent, FecLevelBit::Clear).is_err());
    }

    #[test]
    fn an_empty_packet_is_not_encoded() {
        assert!(matches!(
            il2p_encode(&[], TrailingCrc::Absent, FecLevelBit::Clear),
            Err(Il2pEncodeError::EmptyPayload)
        ));
    }

    #[test]
    fn a_trailing_crc_follows_the_blocks_hamming_coded() {
        let absent = il2p_encode(b"Test", TrailingCrc::Absent, FecLevelBit::Clear).unwrap();
        let present = il2p_encode(b"Test", TrailingCrc::Present, FecLevelBit::Clear).unwrap();
        assert_eq!((present.len(), &present[..absent.len()]), (absent.len() + 4, &absent[..]));
        let mut decoder = crate::il2p::Il2pDecoder::new(TrailingCrc::Present);
        let frame = crate::bits::msb_first(&present).find_map(|bit| decoder.push_bit(bit).unwrap());
        assert_eq!(frame.map(|f| f.data), Some(bytes::Bytes::from_static(b"Test")));
    }
}
