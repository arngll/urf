//! IL2P TX encoder.
//!
//! Encodes a payload into an IL2P frame:
//! [Sync Word (3 bytes)] [Scrambled Header (15 bytes)] [Scrambled Payload Blocks]
//!
//! Uses Type 0 (transparent) header — the payload is opaque bytes.
//! The header embeds the payload byte count in bit 7 of bytes 2-11.
//! Payload is segmented into near-equal blocks, each RS-encoded and scrambled.

use crate::il2p::{
    BlockLayout, HEADER_DATA_BYTES, HEADER_NROOTS, HEADER_WIRE_BYTES, MAX_PAYLOAD_BYTES,
    PAYLOAD_NROOTS, SYNC_WORD, scramble_block,
};
use crate::rs::RsCodec;

/// IL2P encoding errors.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Il2pEncodeError {
    #[error("payload too large: {0} bytes (max {MAX_PAYLOAD_BYTES})")]
    PayloadTooLarge(usize),
}

/// Encode a payload into a complete IL2P frame (bytes on the wire).
///
/// The output includes the 3-byte sync word, scrambled header, and
/// scrambled payload blocks.  Ready to be converted to bits and modulated.
pub fn il2p_encode(payload: &[u8]) -> Result<Vec<u8>, Il2pEncodeError> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(Il2pEncodeError::PayloadTooLarge(payload.len()));
    }

    let mut output = Vec::new();

    // Sync word: 3 bytes, MSB first.
    output.push(((SYNC_WORD >> 16) & 0xFF) as u8);
    output.push(((SYNC_WORD >> 8) & 0xFF) as u8);
    output.push((SYNC_WORD & 0xFF) as u8);

    // Build header (13 data bytes).
    let mut header = [0u8; HEADER_DATA_BYTES];
    // Type 0 (transparent): bit 6 of byte 1 = 0 (already zero).
    // Payload byte count in bit 7 of bytes 2-11 (MSB first, 10 bits).
    let count = payload.len();
    for i in 0..10 {
        let bit = (count >> (9 - i)) & 1;
        header[2 + i] |= (bit as u8) << 7;
    }

    // RS encode header (fcr=0, 2 parity bytes).
    let header_rs = RsCodec::new(HEADER_NROOTS, 0, 1);
    let header_parity = header_rs.encode(&header);

    // Scramble the entire 15-byte header (data + parity).
    // The decoder descrambles only the 13 data bytes; the RS code
    // (which can correct 1 symbol error) handles the scrambled parity.
    // This matches the convention verified by Direwolf interop testing.
    let mut header_wire = [0u8; HEADER_WIRE_BYTES];
    header_wire[..HEADER_DATA_BYTES].copy_from_slice(&header);
    header_wire[HEADER_DATA_BYTES..].copy_from_slice(&header_parity);

    let mut scrambled_header = [0u8; HEADER_WIRE_BYTES];
    scramble_block(&header_wire, &mut scrambled_header);
    output.extend_from_slice(&scrambled_header);

    // Encode payload blocks.
    if !payload.is_empty() {
        let layout = BlockLayout::compute(payload.len()).unwrap();
        let payload_rs = RsCodec::new(PAYLOAD_NROOTS, 0, 1);

        let mut offset = 0;

        // Large blocks first, then small blocks.
        let block_sizes = (0..layout.large_block_count)
            .map(|_| layout.large_block_size())
            .chain((0..layout.small_block_count).map(|_| layout.small_block_size));

        for data_size in block_sizes {
            let block_data = &payload[offset..offset + data_size];
            offset += data_size;

            // IL2P payload encoding order:
            // 1. Scramble the data first
            // 2. RS encode the scrambled data (parity protects scrambled bits)
            // 3. Concatenate scrambled data + parity
            let mut scrambled_data = vec![0u8; data_size];
            scramble_block(block_data, &mut scrambled_data);

            // For shortened codes, the RS encoder expects data at the start
            // of the k-byte field.  But the IL2P decoder places data at the
            // END of the k-byte field ([zeros | data | parity]).
            // Build the full k-byte input with data right-justified.
            let k_full = 255 - PAYLOAD_NROOTS;
            let pad = k_full - data_size;
            let mut rs_input = vec![0u8; k_full];
            rs_input[pad..].copy_from_slice(&scrambled_data);
            let parity = payload_rs.encode(&rs_input);

            output.extend_from_slice(&scrambled_data);
            output.extend_from_slice(&parity);
        }
    }

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::il2p::descramble_block;

    #[test]
    fn encode_small_payload() {
        let payload = b"Hello, IL2P!";
        let encoded = il2p_encode(payload).unwrap();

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
        let encoded = il2p_encode(&payload).unwrap();

        // Descramble the header to read the byte count.
        let scrambled_header = &encoded[3..3 + HEADER_WIRE_BYTES];
        let mut header = [0u8; HEADER_WIRE_BYTES];
        descramble_block(scrambled_header, &mut header);

        // RS decode header.
        let header_rs = RsCodec::new(HEADER_NROOTS, 0, 1);
        let mut block255 = [0u8; 255];
        let k = 255 - HEADER_NROOTS;
        block255[..HEADER_DATA_BYTES].copy_from_slice(&header[..HEADER_DATA_BYTES]);
        block255[k..k + HEADER_NROOTS].copy_from_slice(&header[HEADER_DATA_BYTES..]);
        header_rs.decode(&mut block255).unwrap();

        // Extract byte count from bit 7 of bytes 2-11.
        let mut count = 0usize;
        for i in 2..12 {
            count = (count << 1) | ((block255[i] >> 7) as usize & 1);
        }
        assert_eq!(count, 100);
    }

    #[test]
    fn round_trip_with_decoder() {
        use crate::il2p::Il2pDecoder;

        let payload = b"Test IL2P round-trip";
        let encoded = il2p_encode(payload).unwrap();

        // Feed the encoded bytes bit-by-bit to the IL2P decoder.
        let mut decoder = Il2pDecoder::new();
        let mut result = None;
        for &byte in &encoded {
            for bit_idx in (0..8).rev() {
                let bit = (byte >> bit_idx) & 1 != 0;
                match decoder.push_bit(bit) {
                    Ok(Some(frame)) => {
                        result = Some(frame);
                    }
                    Ok(None) => {}
                    Err(e) => panic!("decoder error: {}", e),
                }
            }
        }

        let frame = result.expect("decoder should produce a frame");
        assert_eq!(frame.data.as_ref(), payload);
    }

    #[test]
    fn empty_payload() {
        let encoded = il2p_encode(&[]).unwrap();
        // Sync (3) + header (15) = 18 bytes, no payload blocks.
        assert_eq!(encoded.len(), 3 + HEADER_WIRE_BYTES);
    }

    #[test]
    fn rejects_too_large() {
        let big = vec![0u8; MAX_PAYLOAD_BYTES + 1];
        assert!(il2p_encode(&big).is_err());
    }
}
