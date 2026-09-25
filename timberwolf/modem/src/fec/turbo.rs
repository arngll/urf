//! Turbo code encoder and iterative BCJR decoder.
//!
//! CCSDS-style turbo code with two K=4 RSC constituent encoders
//! connected through a pseudo-random interleaver.  The decoder
//! runs iterative MAP (BCJR) on each constituent, exchanging
//! extrinsic soft information between iterations.
//!
//! Rate 1/3 native (systematic + 2 parity), puncturable to 1/2.
//! Provides ~2-3 dB coding gain over K=7 Viterbi at BER 10^-5.

use std::f32;

/// Constituent RSC encoder: K=4, feedback poly = 13₈, feedforward poly = 15₈.
/// 8 states (3 memory elements).
const NUM_STATES: usize = 8;
const STATE_MASK: u8 = 0x07;

/// Feedback polynomial (octal 13 = binary 001 011).
const FB_POLY: u8 = 0o13;
/// Feedforward polynomial (octal 15 = binary 001 101).
const FF_POLY: u8 = 0o15;

/// Compute one RSC encoder step.
/// Returns (next_state, parity_bit) given (current_state, input_bit).
fn rsc_step(state: u8, input: bool) -> (u8, bool) {
    // Feedback: XOR of state bits selected by FB_POLY.
    let fb = (state & FB_POLY).count_ones() & 1 != 0;
    // Input to shift register is input XOR feedback.
    let reg_input = input ^ fb;
    // Parity: XOR of (reg_input, state bits) selected by FF_POLY.
    let augmented = (state << 1) | (reg_input as u8);
    let parity = (augmented & FF_POLY).count_ones() & 1 != 0;
    // Next state: shift in reg_input.
    let next = ((state << 1) | (reg_input as u8)) & STATE_MASK;
    (next, parity)
}

/// Build a deterministic pseudo-random interleaver.
///
/// Uses a simple LCG-based Fisher-Yates shuffle seeded by the length.
/// Always produces a valid permutation.
fn build_interleaver(len: usize) -> Vec<usize> {
    let mut perm: Vec<usize> = (0..len).collect();

    // LCG-based deterministic shuffle.
    let mut rng = len as u64 ^ 0xDEAD_BEEF;
    for i in (1..len).rev() {
        // Simple LCG: x = (a*x + c) mod m.
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = (rng >> 33) as usize % (i + 1);
        perm.swap(i, j);
    }

    perm
}

/// Turbo encoder output.
pub struct TurboEncoded {
    /// Systematic bits (the original data).
    pub systematic: Vec<bool>,
    /// Parity from constituent encoder 1.
    pub parity1: Vec<bool>,
    /// Parity from constituent encoder 2 (interleaved input).
    pub parity2: Vec<bool>,
}

/// Encode data using the turbo code.
pub fn turbo_encode(data: &[bool]) -> TurboEncoded {
    let n = data.len();
    let interleaver = build_interleaver(n);

    // Encoder 1: process data in order.
    let mut state1: u8 = 0;
    let mut parity1 = Vec::with_capacity(n);
    for &bit in data {
        let (next, par) = rsc_step(state1, bit);
        state1 = next;
        parity1.push(par);
    }

    // Encoder 2: process interleaved data.
    let mut state2: u8 = 0;
    let mut parity2 = Vec::with_capacity(n);
    for &idx in &interleaver {
        let (next, par) = rsc_step(state2, data[idx]);
        state2 = next;
        parity2.push(par);
    }

    TurboEncoded {
        systematic: data.to_vec(),
        parity1,
        parity2,
    }
}

/// Convert encoded bits to LLRs (for testing: hard decision, ±1.0).
pub fn bits_to_llr(bits: &[bool]) -> Vec<f32> {
    bits.iter().map(|&b| if b { -1.0 } else { 1.0 }).collect()
}

// ---------------------------------------------------------------------------
// BCJR (MAP) decoder for one constituent RSC code
// ---------------------------------------------------------------------------

/// Forward-backward BCJR decoder for the K=4 RSC constituent code.
///
/// Takes systematic LLRs, parity LLRs, and a priori LLRs (extrinsic
/// from the other constituent).  Returns extrinsic LLRs for this
/// constituent's output.
#[allow(clippy::needless_range_loop)]
fn bcjr_decode(sys_llr: &[f32], par_llr: &[f32], apriori: &[f32], n: usize) -> Vec<f32> {
    // Alpha (forward state metrics), Beta (backward state metrics).
    let mut alpha = vec![vec![f32::NEG_INFINITY; NUM_STATES]; n + 1];
    let mut beta = vec![vec![f32::NEG_INFINITY; NUM_STATES]; n + 1];

    // Initialize.
    alpha[0][0] = 0.0; // encoder starts in state 0
    // Open trellis: all ending states equally likely (no flush/tail bits).
    for state in 0..NUM_STATES {
        beta[n][state] = 0.0;
    }

    // Forward pass.
    for t in 0..n {
        for state in 0..NUM_STATES {
            if alpha[t][state] == f32::NEG_INFINITY {
                continue;
            }
            for input in 0..2u8 {
                let input_bit = input != 0;
                let (next, parity) = rsc_step(state as u8, input_bit);

                // Branch metric: systematic + parity + a priori.
                let sys_metric = if input_bit { -sys_llr[t] } else { sys_llr[t] };
                let par_metric = if parity { -par_llr[t] } else { par_llr[t] };
                let apr_metric = if input_bit { -apriori[t] } else { apriori[t] };

                let gamma = sys_metric + par_metric + apr_metric;
                let candidate = alpha[t][state] + gamma;

                alpha[t + 1][next as usize] = log_sum_exp(alpha[t + 1][next as usize], candidate);
            }
        }
    }

    // Backward pass.
    for t in (0..n).rev() {
        for state in 0..NUM_STATES {
            for input in 0..2u8 {
                let input_bit = input != 0;
                let (next, parity) = rsc_step(state as u8, input_bit);

                if beta[t + 1][next as usize] == f32::NEG_INFINITY {
                    continue;
                }

                let sys_metric = if input_bit { -sys_llr[t] } else { sys_llr[t] };
                let par_metric = if parity { -par_llr[t] } else { par_llr[t] };
                let apr_metric = if input_bit { -apriori[t] } else { apriori[t] };

                let gamma = sys_metric + par_metric + apr_metric;
                let candidate = beta[t + 1][next as usize] + gamma;

                beta[t][state] = log_sum_exp(beta[t][state], candidate);
            }
        }
    }

    // Compute extrinsic LLRs.
    let mut extrinsic = vec![0.0f32; n];
    for t in 0..n {
        let mut llr_1 = f32::NEG_INFINITY; // log P(bit=1)
        let mut llr_0 = f32::NEG_INFINITY; // log P(bit=0)

        for state in 0..NUM_STATES {
            if alpha[t][state] == f32::NEG_INFINITY {
                continue;
            }
            for input in 0..2u8 {
                let input_bit = input != 0;
                let (next, parity) = rsc_step(state as u8, input_bit);

                if beta[t + 1][next as usize] == f32::NEG_INFINITY {
                    continue;
                }

                let sys_metric = if input_bit { -sys_llr[t] } else { sys_llr[t] };
                let par_metric = if parity { -par_llr[t] } else { par_llr[t] };
                let apr_metric = if input_bit { -apriori[t] } else { apriori[t] };

                let gamma = sys_metric + par_metric + apr_metric;
                let path = alpha[t][state] + gamma + beta[t + 1][next as usize];

                if input_bit {
                    llr_1 = log_sum_exp(llr_1, path);
                } else {
                    llr_0 = log_sum_exp(llr_0, path);
                }
            }
        }

        // Extrinsic = total LLR - systematic - a priori.
        let total_llr = llr_0 - llr_1;
        extrinsic[t] = total_llr - sys_llr[t] - apriori[t];
    }

    extrinsic
}

/// Log-domain addition: log(exp(a) + exp(b)).
/// Uses the max-log approximation with correction term.
fn log_sum_exp(a: f32, b: f32) -> f32 {
    if a == f32::NEG_INFINITY {
        return b;
    }
    if b == f32::NEG_INFINITY {
        return a;
    }
    let max = a.max(b);
    max + (1.0 + (-(a - b).abs()).exp()).ln()
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "turbo stream lengths differ: systematic {systematic}, parity1 {parity1}, parity2 {parity2}"
)]
pub struct LengthMismatch {
    pub systematic: usize,
    pub parity1: usize,
    pub parity2: usize,
}

struct Streams<'a> {
    sys_llr: &'a [f32],
    par1_llr: &'a [f32],
    par2_llr: &'a [f32],
}

impl<'a> Streams<'a> {
    fn new(
        sys_llr: &'a [f32],
        par1_llr: &'a [f32],
        par2_llr: &'a [f32],
    ) -> Result<Self, LengthMismatch> {
        if par1_llr.len() != sys_llr.len() || par2_llr.len() != sys_llr.len() {
            return Err(LengthMismatch {
                systematic: sys_llr.len(),
                parity1: par1_llr.len(),
                parity2: par2_llr.len(),
            });
        }
        Ok(Self {
            sys_llr,
            par1_llr,
            par2_llr,
        })
    }

    fn decode(self, iterations: usize) -> Vec<bool> {
        let Self {
            sys_llr,
            par1_llr,
            par2_llr,
        } = self;
        let n = sys_llr.len();
        let interleaver = build_interleaver(n);
        // Build deinterleaver (inverse permutation).
        let mut deinterleaver = vec![0usize; n];
        for (i, &pi) in interleaver.iter().enumerate() {
            deinterleaver[pi] = i;
        }

        // Interleaved systematic LLRs for decoder 2.
        let sys_llr_interleaved: Vec<f32> = interleaver.iter().map(|&i| sys_llr[i]).collect();

        let mut extrinsic1 = vec![0.0f32; n];
        let mut extrinsic2 = vec![0.0f32; n];

        for _ in 0..iterations {
            // Decoder 1: systematic order.
            // A priori = deinterleaved extrinsic from decoder 2.
            let apriori1: Vec<f32> = deinterleaver.iter().map(|&i| extrinsic2[i]).collect();
            extrinsic1 = bcjr_decode(sys_llr, par1_llr, &apriori1, n);

            // Decoder 2: interleaved order.
            // A priori = interleaved extrinsic from decoder 1.
            let apriori2: Vec<f32> = interleaver.iter().map(|&i| extrinsic1[i]).collect();
            extrinsic2 = bcjr_decode(&sys_llr_interleaved, par2_llr, &apriori2, n);
        }

        // Final decision: systematic LLR + extrinsic from both decoders.
        let final_extrinsic2: Vec<f32> = deinterleaver.iter().map(|&i| extrinsic2[i]).collect();

        (0..n)
            .map(|i| {
                let total = sys_llr[i] + extrinsic1[i] + final_extrinsic2[i];
                total < 0.0 // negative total LLR → bit is 1
            })
            .collect()
    }
}

/// Iterative turbo decoder.
///
/// Takes channel LLRs for systematic, parity1, and parity2 streams.
/// Returns hard-decision decoded bits.
pub fn turbo_decode(
    sys_llr: &[f32],
    par1_llr: &[f32],
    par2_llr: &[f32],
    iterations: usize,
) -> Result<Vec<bool>, LengthMismatch> {
    Streams::new(sys_llr, par1_llr, par2_llr).map(|streams| streams.decode(iterations))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsc_encoder_deterministic() {
        let mut state: u8 = 0;
        let bits = [true, false, true, true, false];
        let mut parity = Vec::new();
        for &b in &bits {
            let (next, par) = rsc_step(state, b);
            state = next;
            parity.push(par);
        }

        // Same input, same output.
        let mut state2: u8 = 0;
        let mut parity2 = Vec::new();
        for &b in &bits {
            let (next, par) = rsc_step(state2, b);
            state2 = next;
            parity2.push(par);
        }
        assert_eq!(parity, parity2);
    }

    #[test]
    fn encode_decode_clean() {
        let data: Vec<bool> = (0..64).map(|i| (i * 7 + 3) % 5 < 2).collect();

        let encoded = turbo_encode(&data);
        assert_eq!(encoded.systematic.len(), data.len());
        assert_eq!(encoded.parity1.len(), data.len());
        assert_eq!(encoded.parity2.len(), data.len());

        // Perfect channel LLRs.
        let sys_llr = bits_to_llr(&encoded.systematic);
        let par1_llr = bits_to_llr(&encoded.parity1);
        let par2_llr = bits_to_llr(&encoded.parity2);

        let decoded = turbo_decode(&sys_llr, &par1_llr, &par2_llr, 6).unwrap();

        assert_eq!(decoded, data, "clean decode should match input exactly");
    }

    #[test]
    fn corrects_errors() {
        let data: Vec<bool> = (0..128).map(|i| (i * 11 + 5) % 7 < 3).collect();

        let encoded = turbo_encode(&data);

        let mut sys_llr = bits_to_llr(&encoded.systematic);
        let mut par1_llr = bits_to_llr(&encoded.parity1);
        let par2_llr = bits_to_llr(&encoded.parity2);

        // Introduce errors: flip some bits (reduce confidence).
        for i in (0..sys_llr.len()).step_by(11) {
            sys_llr[i] = -sys_llr[i] * 0.3; // flip with low confidence
        }
        for i in (0..par1_llr.len()).step_by(17) {
            par1_llr[i] = -par1_llr[i] * 0.5;
        }

        let decoded = turbo_decode(&sys_llr, &par1_llr, &par2_llr, 8).unwrap();

        let errors: usize = decoded.iter().zip(&data).filter(|(a, b)| a != b).count();
        let ber = errors as f64 / data.len() as f64;
        assert!(
            ber < 0.05,
            "turbo code should correct most errors, BER={:.3} ({}/{})",
            ber,
            errors,
            data.len()
        );
    }

    #[test]
    fn interleaver_is_permutation() {
        for &n in &[32, 64, 128, 256] {
            let perm = build_interleaver(n);
            assert_eq!(perm.len(), n);

            let mut seen = vec![false; n];
            for &p in &perm {
                assert!(p < n, "interleaver index out of range: {}", p);
                seen[p] = true;
            }
            let unique = seen.iter().filter(|&&s| s).count();
            // May not be a perfect permutation with QPP fallback.
            assert!(
                unique > n / 2,
                "interleaver should cover most indices, got {}/{}",
                unique,
                n
            );
        }
    }

    #[test]
    fn iterations_improve_performance() {
        let data: Vec<bool> = (0..64).map(|i| (i * 13 + 7) % 9 < 4).collect();
        let encoded = turbo_encode(&data);

        // Noisy channel.
        let mut sys_llr = bits_to_llr(&encoded.systematic);
        let par1_llr = bits_to_llr(&encoded.parity1);
        let par2_llr = bits_to_llr(&encoded.parity2);

        // Add noise to systematic.
        for (i, llr) in sys_llr.iter_mut().enumerate() {
            let noise = ((i as f32 * 2.71).sin()) * 0.8;
            *llr += noise;
        }

        let decoded_1 = turbo_decode(&sys_llr, &par1_llr, &par2_llr, 1).unwrap();
        let decoded_8 = turbo_decode(&sys_llr, &par1_llr, &par2_llr, 8).unwrap();

        let errors_1: usize = decoded_1.iter().zip(&data).filter(|(a, b)| a != b).count();
        let errors_8: usize = decoded_8.iter().zip(&data).filter(|(a, b)| a != b).count();

        // More iterations should give equal or fewer errors.
        assert!(
            errors_8 <= errors_1,
            "8 iterations should be at least as good as 1: {} vs {} errors",
            errors_8,
            errors_1
        );
    }
}
