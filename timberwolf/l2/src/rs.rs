//! Reed-Solomon GF(2^8) codec for FX.25 / IL2P.
//!
//! Uses the `gf256` crate's configurable RS Entity with fcr=1, root_gap=1,
//! matching the CCSDS/FX.25/Direwolf convention.

use gf256::rs::Entity;

/// RS codec for FX.25 with fcr=1 (CCSDS convention).
pub struct RsCodec<const ECC: usize> {
    entity: Entity<ECC>,
}

impl<const ECC: usize> RsCodec<ECC> {
    /// Create an RS(255, 255-ECC) codec with fcr=1, root_gap=1.
    pub fn fx25() -> Self {
        Self {
            entity: Entity::new(1, 1),
        }
    }

    /// Encode: compute parity for a 255-byte block in-place.
    ///
    /// `block` must be 255 bytes: [data (255-ECC bytes)] [space for ECC bytes].
    /// The ECC bytes are written into the last ECC positions.
    pub fn encode(&self, block: &mut [u8; 255]) {
        self.entity.encode(block);
    }

    /// Decode: correct errors in a 255-byte block in-place.
    ///
    /// Returns the number of corrected errors, or Err if uncorrectable.
    pub fn decode(&self, block: &mut [u8; 255]) -> Result<usize, ()> {
        self.entity.decode(block).map_err(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_no_errors() {
        let rs = RsCodec::<16>::fx25();
        let mut block = [0u8; 255];
        for i in 0..239 {
            block[i] = 0xAA;
        }
        rs.encode(&mut block);
        // Parity should be non-zero.
        assert!(block[239..].iter().any(|&b| b != 0));

        // Decode should succeed with 0 errors.
        let errors = rs.decode(&mut block).expect("decode");
        assert_eq!(errors, 0);
    }

    #[test]
    fn encode_decode_with_errors() {
        let rs = RsCodec::<16>::fx25();
        let mut block = [0u8; 255];
        for i in 0..239 {
            block[i] = 0x55;
        }
        rs.encode(&mut block);

        // Save original.
        let original = block;

        // Corrupt 8 bytes (max correctable).
        for i in 0..8 {
            block[i * 20] ^= 0xFF;
        }

        let errors = rs.decode(&mut block).expect("should correct");
        assert_eq!(errors, 8);
        assert_eq!(block, original);
    }

    #[test]
    fn shortened_code() {
        let rs = RsCodec::<16>::fx25();
        let mut block = [0u8; 255];
        // Only 128 data bytes, rest is zero fill.
        for i in 0..128 {
            block[i] = 0x33;
        }
        rs.encode(&mut block);

        let errors = rs.decode(&mut block).expect("decode");
        assert_eq!(errors, 0);
        assert_eq!(&block[..128], &[0x33u8; 128]);
    }
}
