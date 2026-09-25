//! LDPC encoder/decoder using CCSDS codes from labrador-ldpc.
//!
//! Wraps `labrador_ldpc` with a convenient API for timberwolf's
//! packet radio use case.  The TC codes (rate 1/2, short blocks)
//! are a good match for packet data; the TM codes (longer blocks,
//! higher rates) suit streaming telemetry.
//!
//! The bit-flip decoder in labrador-ldpc runs on CPU.  For GPU
//! acceleration, we can extract the parity check matrix and run
//! min-sum belief propagation on a compute shader.

pub use labrador_ldpc::LDPCCode;

pub mod stream;

/// Encode data bytes using the given LDPC code.
///
/// Returns the full codeword (systematic data + parity) as bytes.
/// Input length must equal `code.k() / 8` bytes.
pub fn encode(code: LDPCCode, data: &[u8]) -> Vec<u8> {
    let k_bytes = code.k() / 8;
    assert_eq!(
        data.len(),
        k_bytes,
        "data length {} != expected {} for {:?}",
        data.len(),
        k_bytes,
        code
    );

    let mut codeword = vec![0u8; code.n() / 8];
    code.copy_encode(data, &mut codeword);
    codeword
}

/// Decode a received codeword using bit-flipping.
///
/// `received` is the received codeword bytes (potentially with errors).
/// Returns the decoded data bytes (first `k/8` bytes of corrected codeword),
/// or `None` if decoding did not converge within `max_iterations`.
pub fn decode(code: LDPCCode, received: &[u8], max_iterations: usize) -> Option<Vec<u8>> {
    let n_bytes = code.n() / 8;
    assert_eq!(
        received.len(),
        n_bytes,
        "received length {} != expected {} for {:?}",
        received.len(),
        n_bytes,
        code
    );

    let mut working = vec![0u8; code.decode_bf_working_len()];
    let mut output = vec![0u8; code.output_len()];

    let (converged, _iters) = code.decode_bf(received, &mut output, &mut working, max_iterations);
    if !converged {
        return None;
    }

    let k_bytes = code.k() / 8;
    Some(output[..k_bytes].to_vec())
}

/// Code parameters for display/selection.
pub struct CodeInfo {
    pub code: LDPCCode,
    pub n: usize,
    pub k: usize,
    pub rate: f32,
}

/// List all available LDPC codes with their parameters.
pub fn available_codes() -> Vec<CodeInfo> {
    use LDPCCode::*;
    [
        TC128, TC256, TC512, TM1280, TM1536, TM2048, TM5120, TM6144, TM8192,
    ]
    .iter()
    .map(|&code| {
        let n = code.n();
        let k = code.k();
        CodeInfo {
            code,
            n,
            k,
            rate: k as f32 / n as f32,
        }
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_tc128_clean() {
        let code = LDPCCode::TC128;
        let data: Vec<u8> = (0..8).collect(); // 64 bits = 8 bytes

        let codeword = encode(code, &data);
        assert_eq!(codeword.len(), 16); // n=128 bits = 16 bytes

        // Clean channel: no errors.
        let decoded = decode(code, &codeword, 20).expect("decode should converge");
        assert_eq!(decoded, data);
    }

    #[test]
    fn encode_decode_tc256_clean() {
        let code = LDPCCode::TC256;
        let data: Vec<u8> = (0..16).collect(); // 128 bits = 16 bytes

        let codeword = encode(code, &data);
        assert_eq!(codeword.len(), 32); // n=256 bits = 32 bytes

        let decoded = decode(code, &codeword, 20).expect("decode should converge");
        assert_eq!(decoded, data);
    }

    #[test]
    fn encode_decode_tc512_clean() {
        let code = LDPCCode::TC512;
        let data: Vec<u8> = (0..32).collect(); // 256 bits = 32 bytes

        let codeword = encode(code, &data);
        assert_eq!(codeword.len(), 64);

        let decoded = decode(code, &codeword, 20).expect("decode should converge");
        assert_eq!(decoded, data);
    }

    #[test]
    fn corrects_errors_tc512() {
        let code = LDPCCode::TC512;
        let data: Vec<u8> = (0..32).map(|i| i * 7 + 3).collect();

        let mut codeword = encode(code, &data);

        // Flip a few bits.
        codeword[0] ^= 0x55;
        codeword[10] ^= 0x03;

        let decoded = decode(code, &codeword, 100).expect("decode should converge");
        assert_eq!(decoded, data, "LDPC should correct sparse bit errors");
    }

    #[test]
    fn available_codes_lists_all() {
        let codes = available_codes();
        assert_eq!(codes.len(), 9);

        // Check TC128 parameters.
        let tc128 = &codes[0];
        assert_eq!(tc128.n, 128);
        assert_eq!(tc128.k, 64);
        assert!((tc128.rate - 0.5).abs() < 0.01);
    }

    #[test]
    fn tm2048_rate_half() {
        let code = LDPCCode::TM2048;
        let k_bytes = code.k() / 8; // 1024/8 = 128 bytes
        let data: Vec<u8> = (0..k_bytes).map(|i| i as u8).collect();

        let codeword = encode(code, &data);
        assert_eq!(codeword.len(), 256); // 2048/8

        let decoded = decode(code, &codeword, 20).expect("decode should converge");
        assert_eq!(decoded, data);
    }
}
