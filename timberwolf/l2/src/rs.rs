#![allow(clippy::needless_range_loop)]
//! Reed-Solomon encoder and decoder over GF(2^8).
//!
//! The field arithmetic comes from `gf256`, with the primitive polynomial
//! 0x11d.  The encoder is systematic, and the decoder uses the
//! Berlekamp-Massey and Forney algorithms.  The first consecutive root
//! (first_root) and the step between roots (root_step) are configurable:
//! FX.25 uses first_root=1, root_step=1, and IL2P uses first_root=0,
//! root_step=1.
//!
//! Design: [RS correction boundary](/docs/timberwolf/design/rs-boundary.md)

use std::ops::Range;

use gf256::gf::gf256;

/// RS(255, 255-check_symbols) codec with configurable generator polynomial.
pub struct RsCodec {
    /// Number of check symbols.
    check_symbols: usize,
    /// Generator polynomial coefficients in GF(2^8), length check_symbols+1.
    /// generator_polynomial[0] is the constant term.
    generator_polynomial: Vec<gf256>,
    /// First consecutive root index.
    first_root: u8,
    /// Step between consecutive roots.
    root_step: u8,
}

impl RsCodec {
    /// Create an RS(255, 255-check_symbols) codec.
    ///
    /// Generator polynomial has roots at alpha^(first_root),
    /// alpha^(first_root+root_step), ...,
    /// alpha^(first_root + (check_symbols-1)*root_step).
    pub fn new(check_symbols: usize, first_root: u8, root_step: u8) -> Self {
        assert!(check_symbols > 0 && check_symbols < 255);
        let generator_polynomial =
            Self::build_generator_polynomial(check_symbols, first_root, root_step);
        Self { check_symbols, generator_polynomial, first_root, root_step }
    }

    /// Create the codec that FX.25 uses: first_root=1, root_step=1.
    pub fn fx25(check_symbols: usize) -> Self {
        Self::new(check_symbols, 1, 1)
    }

    /// Build the generator polynomial.
    ///
    /// G(x) = prod_{i=0}^{check_symbols-1}
    ///            (x - alpha^(first_root + i*root_step))
    fn build_generator_polynomial(
        check_symbols: usize,
        first_root: u8,
        root_step: u8,
    ) -> Vec<gf256> {
        let mut g = vec![gf256::new(0); check_symbols + 1];
        g[0] = gf256::new(1);

        for i in 0..check_symbols {
            // Multiply g by (x - alpha^(first_root + i*root_step)).
            let root =
                gf256::GENERATOR.pow(first_root.wrapping_add((i as u8).wrapping_mul(root_step)));

            // Shift up and add.
            for j in (1..=i + 1).rev() {
                g[j] = g[j - 1] - root * g[j];
            }
            g[0] = gf256::new(0) - root * g[0];
        }

        g
    }

    /// Compute the check_symbols parity bytes for `data`.
    ///
    /// `data` can be up to 255-check_symbols bytes, and is shorter than
    /// that in a shortened code.  The full 255-byte codeword is [data |
    /// zero fill | parity].
    pub fn encode(&self, data: &[u8]) -> Vec<u8> {
        let k = 255 - self.check_symbols;
        assert!(data.len() <= k, "data too long for RS({}, {})", 255, k);

        let mut remainder = vec![gf256::new(0); 255];
        for (coefficient, &symbol) in remainder.iter_mut().zip(data) {
            *coefficient = gf256::new(symbol);
        }
        for lead in 0..k {
            let quotient = remainder[lead];
            let divisor = self.generator_polynomial.iter().rev();
            for (coefficient, &g) in remainder[lead..].iter_mut().zip(divisor) {
                *coefficient -= quotient * g;
            }
        }
        remainder[k..].iter().map(|&coefficient| u8::from(coefficient)).collect()
    }

    /// Decode a 255-byte codeword in-place.
    ///
    /// The layout is [data (255-check_symbols bytes)] [parity
    /// (check_symbols bytes)].  In a shortened code, the indices in `fill`
    /// hold zeros that are never sent, and an error located there makes
    /// the decoding fail.  Pass `0..0` for a full code.
    ///
    /// Returns the number of symbols corrected, or an error if the codeword
    /// has too many errors to correct.
    pub fn decode(&self, block: &mut [u8; 255], fill: Range<usize>) -> Result<usize, RsError> {
        let nn = 255usize;
        let check_symbols = self.check_symbols;

        // Step 1: Compute syndromes.
        let syndromes = self.syndromes(block);

        // All zero syndromes = no errors.
        if syndromes.iter().all(|&s| s == gf256::new(0)) {
            return Ok(0);
        }

        // Step 2: Berlekamp-Massey algorithm.
        // Find the error locator polynomial sigma(x).
        let mut sigma = vec![gf256::new(0); check_symbols + 1]; // sigma(x)
        sigma[0] = gf256::new(1);
        let mut b = vec![gf256::new(0); check_symbols + 1]; // auxiliary poly
        b[0] = gf256::new(1);
        let mut l = 0usize;
        let mut b_delta = gf256::new(1); // discrepancy when b was last updated

        for n in 0..check_symbols {
            let mut delta = syndromes[n];
            for i in 1..=l {
                delta += sigma[i] * syndromes[n - i];
            }

            // Multiply b by x (shift right).
            b.rotate_right(1);
            b[0] = gf256::new(0);

            if delta != gf256::new(0) {
                let scale = delta / b_delta;

                if 2 * l <= n {
                    let old_sigma = sigma.clone();
                    for j in 0..=check_symbols {
                        sigma[j] += scale * b[j];
                    }
                    // Keep the old sigma as b.  It is divided by delta when it
                    // is next used.
                    b = old_sigma;
                    b_delta = delta;
                    l = n + 1 - l;
                } else {
                    for j in 0..=check_symbols {
                        sigma[j] += scale * b[j];
                    }
                }
            }
        }

        let num_errors = sigma.iter().rposition(|&s| s != gf256::new(0)).unwrap_or(0);
        if num_errors == 0 || num_errors > check_symbols / 2 {
            return Err(RsError::TooManyErrors);
        }

        // Step 3: Chien search.  Find the error positions from the roots of
        // sigma.
        let error_pos = error_positions(&sigma[..=num_errors], &fill);

        if error_pos.len() != num_errors {
            return Err(RsError::TooManyErrors);
        }

        // Step 4: Forney algorithm.
        // Omega(x) = S(x) * sigma(x) mod x^check_symbols.
        let mut omega = vec![gf256::new(0); check_symbols];
        for i in 0..check_symbols {
            omega[i] = syndromes[i];
            for j in 1..=i.min(num_errors) {
                omega[i] += sigma[j] * syndromes[i - j];
            }
        }

        for &pos in &error_pos {
            // X_j = alpha^(nn-1-pos), so X_j^{-1} = alpha^(pos+1).
            let xi_inv = gf256::GENERATOR.pow((pos + 1) as u8);

            let mut num = omega[0];
            let mut xi_pow = xi_inv;
            for k in 1..check_symbols {
                num += omega[k] * xi_pow;
                xi_pow *= xi_inv;
            }

            // Evaluate the formal derivative of sigma at xi_inv.
            // sigma'(x) = sigma_1 + 2*sigma_2*x + 3*sigma_3*x^2 + ...
            // In GF(2^m), 2 = 0, so only the terms with an odd index
            // remain.
            let mut den = gf256::new(0);
            let mut xi_pow = gf256::new(1);
            for j in (1..=num_errors).step_by(2) {
                den += sigma[j] * xi_pow;
                xi_pow *= xi_inv * xi_inv; // the next odd index is two higher
            }

            // Error value:
            // e_i = xi^(1-first_root) * Omega(xi_inv) / sigma'(xi_inv)
            // X_j = alpha^(nn-1-pos).
            let xi = gf256::GENERATOR.pow((nn - 1 - pos) as u8);
            let scale = if self.first_root <= 1 {
                xi.pow(1u8.wrapping_sub(self.first_root))
            } else {
                gf256::new(1) / xi.pow(self.first_root - 1)
            };
            let error_val = scale * num / den;

            block[pos] = u8::from(gf256::new(block[pos]) + error_val);
        }

        Ok(num_errors)
    }

    pub(crate) fn is_codeword(&self, block: &[u8]) -> bool {
        self.syndromes(block).iter().all(|&s| s == gf256::new(0))
    }

    pub(crate) fn flips_to_codewords(&self, block: &[u8], positions: &[usize]) -> Vec<u32> {
        let syndromes = self.syndromes(block);
        let flipped: Vec<Vec<gf256>> = positions
            .iter()
            .map(|&position| {
                let mut unit = vec![0; block.len()];
                unit[position / 8] = 0x80 >> (position % 8);
                self.syndromes(&unit)
            })
            .collect();
        (1..1u32 << positions.len())
            .filter(|subset| {
                syndromes.iter().enumerate().all(|(root, &syndrome)| {
                    flipped
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| subset >> index & 1 == 1)
                        .fold(syndrome, |sum, (_, flip)| sum + flip[root])
                        == gf256::new(0)
                })
            })
            .collect()
    }

    /// Returns the syndromes of `block`.  The block is a polynomial whose
    /// last symbol is the constant term, and the syndromes are its values
    /// at the roots of the generator.  They are all zero exactly when the
    /// block is a codeword.
    ///
    /// Zeros in front of a block do not change its syndromes, so a
    /// shortened block can be given without its zero fill.
    fn syndromes(&self, block: &[u8]) -> Vec<gf256> {
        (0..self.check_symbols)
            .map(|i| {
                let root = gf256::GENERATOR
                    .pow(self.first_root.wrapping_add((i as u8).wrapping_mul(self.root_step)));
                block.iter().fold(gf256::new(0), |s, &byte| s * root + gf256::new(byte))
            })
            .collect()
    }
}

/// Returns the codeword indices outside `fill` at which the error locator
/// `sigma` has a root.
fn error_positions(sigma: &[gf256], fill: &Range<usize>) -> Vec<usize> {
    // In the syndrome computation, block[0] is the highest-degree
    // coefficient, so an error at index `pos` makes alpha^(pos+1) a root of
    // sigma.
    (0..255)
        .filter(|pos| !fill.contains(pos))
        .filter(|&pos| {
            let x = gf256::GENERATOR.pow((pos + 1) as u8);
            sigma.iter().rev().fold(gf256::new(0), |value, &coefficient| value * x + coefficient)
                == gf256::new(0)
        })
        .collect()
}

/// RS decode error.
#[derive(Debug, Clone, thiserror::Error)]
pub enum RsError {
    #[error("too many errors to correct")]
    TooManyErrors,
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn the_field_reduces_by_the_primitive_polynomial_0x11d() {
        assert_eq!(u8::from(gf256::new(0x80) * gf256::new(2)), 0x1d);
    }

    /// The IL2P header block: two check symbols, first_root 0.
    const IL2P_HEADER: (usize, u8) = (2, 0);
    /// IL2P payload blocks: sixteen check symbols, first_root 0.
    const IL2P_PAYLOAD: (usize, u8) = (16, 0);
    /// FX.25's shortest parity: sixteen check symbols, first_root 1.
    const FX25: (usize, u8) = (16, 1);

    /// Checks the syndromes of a full block that is zero except for one
    /// symbol.  If the symbol e is at index p, syndrome i must be e times
    /// the i-th root to the power 254 - p, which is that symbol's term of
    /// the block's polynomial evaluated at the root.
    fn a_lone_symbol_has_the_syndromes_of_its_place((check_symbols, first_root): (usize, u8)) {
        let rs = RsCodec::new(check_symbols, first_root, 1);
        for place in 0..255 {
            let symbol = place as u8 + 1;
            let mut block = [0; 255];
            block[place] = symbol;
            let expected: Vec<gf256> = (0..check_symbols)
                .map(|i| {
                    let root = gf256::GENERATOR.pow(first_root + i as u8);
                    gf256::new(symbol) * root.pow((254 - place) as u8)
                })
                .collect();
            assert_eq!(rs.syndromes(&block), expected, "symbol {symbol} at {place}");
        }
    }

    #[test]
    fn a_lone_il2p_header_symbol_has_the_syndromes_of_its_place() {
        a_lone_symbol_has_the_syndromes_of_its_place(IL2P_HEADER);
    }

    #[test]
    fn a_lone_il2p_payload_symbol_has_the_syndromes_of_its_place() {
        a_lone_symbol_has_the_syndromes_of_its_place(IL2P_PAYLOAD);
    }

    #[test]
    fn a_lone_fx25_symbol_has_the_syndromes_of_its_place() {
        a_lone_symbol_has_the_syndromes_of_its_place(FX25);
    }

    /// Checks that the generator polynomial has zero syndromes, because the
    /// syndromes are its values at its own roots.
    fn the_generator_has_no_syndrome((check_symbols, first_root): (usize, u8)) {
        let rs = RsCodec::new(check_symbols, first_root, 1);
        // generator_polynomial[0] is the constant term, but a block starts
        // with the highest-degree term.
        let generator: Vec<u8> =
            rs.generator_polynomial.iter().rev().map(|&g| u8::from(g)).collect();
        assert_eq!(rs.syndromes(&generator), vec![gf256::new(0); check_symbols]);
    }

    #[test]
    fn the_il2p_header_generator_has_no_syndrome() {
        the_generator_has_no_syndrome(IL2P_HEADER);
    }

    #[test]
    fn the_il2p_payload_generator_has_no_syndrome() {
        the_generator_has_no_syndrome(IL2P_PAYLOAD);
    }

    #[test]
    fn the_fx25_generator_has_no_syndrome() {
        the_generator_has_no_syndrome(FX25);
    }

    fn code_and_data() -> impl Strategy<Value = ((usize, u8), Vec<u8>)> {
        prop_oneof![
            Just(IL2P_HEADER),
            Just(IL2P_PAYLOAD),
            Just(FX25),
            Just((32, 1)),
            Just((64, 1)),
        ]
        .prop_flat_map(|code| {
            (
                Just(code),
                prop::collection::vec(any::<u8>(), 0..=255 - code.0),
            )
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn every_encoded_block_has_no_syndrome(((check_symbols, first_root), data) in code_and_data()) {
            let rs = RsCodec::new(check_symbols, first_root, 1);
            let mut block = [0u8; 255];
            block[..data.len()].copy_from_slice(&data);
            block[255 - check_symbols..].copy_from_slice(&rs.encode(&data));
            prop_assert_eq!(rs.syndromes(&block), vec![gf256::new(0); check_symbols]);
        }
    }

    fn codewords_are_zero_at_the_generators_roots((check_symbols, first_root): (usize, u8)) {
        let rs = RsCodec::new(check_symbols, first_root, 1);
        let k = 255 - check_symbols;
        let full: Vec<u8> = (0..k).map(|i| (i * 7 + 1) as u8).collect();
        let shortened = &full[..13];
        let alpha = gf256::new(2);
        for data in [&full[..], shortened] {
            let mut codeword = [0; 255];
            codeword[..data.len()].copy_from_slice(data);
            codeword[k..].copy_from_slice(&rs.encode(data));
            for i in 0..check_symbols {
                let root = alpha.pow(first_root + i as u8);
                let value: gf256 = codeword
                    .iter()
                    .rev()
                    .enumerate()
                    .map(|(degree, &symbol)| gf256::new(symbol) * root.pow(degree as u8))
                    .sum();
                assert_eq!(value, gf256::new(0), "{} data symbols, root {i}", data.len());
            }
        }
    }

    #[test]
    fn il2p_header_codewords_are_zero_at_the_generators_roots() {
        codewords_are_zero_at_the_generators_roots(IL2P_HEADER);
    }

    #[test]
    fn il2p_payload_codewords_are_zero_at_the_generators_roots() {
        codewords_are_zero_at_the_generators_roots(IL2P_PAYLOAD);
    }

    #[test]
    fn fx25_codewords_with_16_check_symbols_are_zero_at_the_generators_roots() {
        codewords_are_zero_at_the_generators_roots(FX25);
    }

    #[test]
    fn fx25_codewords_with_32_check_symbols_are_zero_at_the_generators_roots() {
        codewords_are_zero_at_the_generators_roots((32, 1));
    }

    #[test]
    fn fx25_codewords_with_64_check_symbols_are_zero_at_the_generators_roots() {
        codewords_are_zero_at_the_generators_roots((64, 1));
    }

    #[test]
    fn encode_decode_no_errors() {
        let rs = RsCodec::fx25(16);

        for pattern in [0xAA_u8, 0x55, 0x01, 0x00, 0xFF] {
            let data = [pattern; 239];
            let parity = rs.encode(&data);
            assert_eq!(parity.len(), 16);

            let mut block = [0u8; 255];
            block[..239].copy_from_slice(&data);
            block[239..].copy_from_slice(&parity);

            assert_eq!(rs.decode(&mut block, 0..0).ok(), Some(0), "pattern 0x{pattern:02x}");
        }
    }

    #[test]
    fn encode_decode_single_error() {
        let rs = RsCodec::fx25(16);
        let data = [0x55_u8; 239];
        let parity = rs.encode(&data);

        let mut block = [0u8; 255];
        block[..239].copy_from_slice(&data);
        block[239..].copy_from_slice(&parity);

        // Corrupt one byte.
        let corrupt_pos = 100;
        let original_val = block[corrupt_pos];
        block[corrupt_pos] ^= 0xFF;
        let corrupted_val = block[corrupt_pos];

        let errors = rs.decode(&mut block, 0..0).expect("should correct");
        eprintln!(
            "errors={errors}, pos[100]: was 0x{original_val:02x}, corrupted to 0x{corrupted_val:02x}, now 0x{:02x}",
            block[corrupt_pos]
        );
        assert!(errors > 0, "Should report at least 1 error");
        assert_eq!(block[corrupt_pos], original_val);
    }

    #[test]
    fn mixed_data_pattern() {
        // Non-zero bytes followed by zeros.
        let rs = RsCodec::fx25(16);
        let mut data = [0u8; 239];
        for i in 0..128 {
            data[i] = 0x33;
        }
        let parity = rs.encode(&data);

        let mut block = [0u8; 255];
        block[..239].copy_from_slice(&data);
        block[239..].copy_from_slice(&parity);

        eprintln!("parity: {:02x?}", &parity[..4]);

        // Compute syndrome 0 by hand: the codeword evaluated at alpha^1.
        let root = gf256::GENERATOR.pow(1u8);
        let mut s0 = gf256::new(0);
        for j in 0..255 {
            s0 = s0 * root + gf256::new(block[j]);
        }
        eprintln!("syndrome[0] = {:02x} (should be 00)", u8::from(s0));

        let err = rs.decode(&mut block, 0..0);
        assert!(err.is_ok(), "Mixed pattern should decode: {err:?}");
    }

    #[test]
    fn shortened_with_error() {
        let rs = RsCodec::fx25(16);
        let short_data = [0x42_u8; 128];
        let parity = rs.encode(&short_data);

        let mut block = [0u8; 255];
        block[..128].copy_from_slice(&short_data);
        block[239..].copy_from_slice(&parity);

        // Corrupt 3 bytes in the data region.
        block[10] ^= 0xFF;
        block[50] ^= 0xAA;
        block[120] ^= 0x55;

        let errors = rs.decode(&mut block, 128..239).expect("should correct 3 errors");
        assert_eq!(errors, 3);
        assert_eq!(&block[..128], &short_data);
    }

    #[test]
    fn max_correctable_errors() {
        let rs = RsCodec::fx25(16);
        let data = [0x77_u8; 239];
        let parity = rs.encode(&data);

        let mut block = [0u8; 255];
        block[..239].copy_from_slice(&data);
        block[239..].copy_from_slice(&parity);

        // Corrupt 8 bytes (max correctable for 16 check bytes).
        for i in 0..8 {
            block[i * 30] ^= 0xFF;
        }

        let errors = rs.decode(&mut block, 0..0).expect("should correct 8 errors");
        assert_eq!(errors, 8);
        assert_eq!(&block[..239], &data);
    }

    #[test]
    fn a_code_whose_first_root_is_past_alpha_corrects_errors() {
        let rs = RsCodec::new(16, 2, 1);
        let data = [0x3c_u8; 239];
        let mut block = [0u8; 255];
        block[..239].copy_from_slice(&data);
        block[239..].copy_from_slice(&rs.encode(&data));
        let sent = block;

        block[7] ^= 0x01;
        block[120] ^= 0xa5;
        block[250] ^= 0xff;

        assert_eq!(rs.decode(&mut block, 0..0).unwrap(), 3);
        assert_eq!(block, sent);
    }

    #[test]
    fn generator_polynomial_has_correct_roots() {
        let rs = RsCodec::fx25(16);

        // The generator polynomial should evaluate to zero at each root.
        for i in 0..16u32 {
            let root = gf256::GENERATOR.pow(1 + i as u8); // first_root=1, root_step=1
            let mut val = gf256::new(0);
            for (j, &coeff) in rs.generator_polynomial.iter().enumerate() {
                val += coeff * root.pow(j as u8);
            }
            assert_eq!(val, gf256::new(0));
        }
    }
}
