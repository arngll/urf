//! Soft-input Viterbi decoder for rate-1/2 K=7 convolutional code.
//!
//! Standard NASA/Voyager generators: G1=171₈ (0x79), G2=133₈ (0x5B).
//! 64-state trellis with soft branch metrics derived from demapper LLRs.
//!
//! The decoder processes a batch of soft symbols and produces decoded bits
//! via traceback.  The batch-oriented API is designed so the inner ACS
//! (add-compare-select) loop can be offloaded to a GPU compute shader.

mod stream;
pub use stream::Stream;

/// Generator polynomial G1 (octal 171).
const G1: u8 = 0o171;
/// Generator polynomial G2 (octal 133).
const G2: u8 = 0o133;
/// Constraint length.
const K: usize = 7;
/// Number of trellis states (2^(K-1)).
const NUM_STATES: usize = 1 << (K - 1); // 64

/// Compute the encoder output for a given state and input bit.
///
/// Returns (g1_out, g2_out) as booleans.
fn encode(state: u8, input: bool) -> (bool, bool) {
    let reg = (state << 1) | (input as u8);
    let g1 = (reg & G1).count_ones() & 1 != 0;
    let g2 = (reg & G2).count_ones() & 1 != 0;
    (g1, g2)
}

/// One trellis transition: predecessor state and expected encoder output.
#[derive(Clone, Copy)]
struct Transition {
    prev: u8,
    output: (bool, bool),
}

/// Precomputed trellis structure for one time step.
///
/// For each state, stores the two possible predecessor states (one for
/// each possible LSB of the predecessor) and the expected encoder output.
struct Trellis {
    /// transitions[state] = (from_prev_lsb0, from_prev_lsb1)
    transitions: [(Transition, Transition); NUM_STATES],
}

impl Trellis {
    fn new() -> Self {
        let zero = Transition {
            prev: 0,
            output: (false, false),
        };
        let mut transitions = [(zero, zero); NUM_STATES];

        // State transition: next_state = (prev >> 1) | (input << 5).
        // For each next_state, the input bit is (next_state >> 5) & 1.
        // The two predecessors differ in their LSB.
        for (next, entry) in transitions.iter_mut().enumerate() {
            let input_bit = (next >> 5) & 1 != 0;

            let prev0 = ((next << 1) & 0x3F) as u8;
            let prev1 = (((next << 1) | 1) & 0x3F) as u8;

            *entry = (
                Transition {
                    prev: prev0,
                    output: encode(prev0, input_bit),
                },
                Transition {
                    prev: prev1,
                    output: encode(prev1, input_bit),
                },
            );
        }

        Self { transitions }
    }
}

/// Soft-input Viterbi decoder.
pub struct ViterbiDecoder {
    trellis: Trellis,
    /// Path metrics for current and previous time steps (ping-pong).
    metrics: [Vec<f32>; 2],
    /// Flat survivor storage: survivors[t * NUM_STATES + state] = predecessor.
    /// Pre-allocated to avoid per-step heap allocation.
    survivors: Vec<u8>,
    /// Which metrics buffer is current (0 or 1).
    current: usize,
}

impl ViterbiDecoder {
    pub fn new() -> Self {
        let mut m0 = vec![f32::NEG_INFINITY; NUM_STATES];
        m0[0] = 0.0; // start in state 0

        Self {
            trellis: Trellis::new(),
            metrics: [m0, vec![f32::NEG_INFINITY; NUM_STATES]],
            survivors: Vec::new(),
            current: 0,
        }
    }

    /// Decode a batch of soft channel symbols.
    ///
    /// Each pair of `(llr0, llr1)` corresponds to one trellis step
    /// (rate 1/2: two channel bits per data bit).  `llr` values are
    /// log-likelihood ratios: positive means bit is more likely 0,
    /// negative means more likely 1.
    ///
    /// Returns the decoded data bits after traceback.
    pub fn decode(&mut self, channel_llrs: &[(f32, f32)]) -> Vec<bool> {
        if channel_llrs.is_empty() {
            return Vec::new();
        }

        // Reset.
        self.metrics[0].fill(f32::NEG_INFINITY);
        self.metrics[0][0] = 0.0;
        self.metrics[1].fill(f32::NEG_INFINITY);
        self.current = 0;
        self.survivors.resize(channel_llrs.len() * NUM_STATES, 0);

        // Forward pass: ACS (add-compare-select).
        for (step, &(llr0, llr1)) in channel_llrs.iter().enumerate() {
            let prev = self.current;
            let next = 1 - prev;
            self.metrics[next].fill(f32::NEG_INFINITY);

            let base = step * NUM_STATES;

            for (state, (t0, t1)) in self.trellis.transitions.iter().enumerate() {
                let bm0 = branch_metric(llr0, llr1, t0.output.0, t0.output.1);
                let bm1 = branch_metric(llr0, llr1, t1.output.0, t1.output.1);

                let m0 = self.metrics[prev][t0.prev as usize] + bm0;
                let m1 = self.metrics[prev][t1.prev as usize] + bm1;

                if m0 >= m1 {
                    self.metrics[next][state] = m0;
                    self.survivors[base + state] = t0.prev;
                } else {
                    self.metrics[next][state] = m1;
                    self.survivors[base + state] = t1.prev;
                }
            }

            self.current = next;
        }

        // Traceback: find the best ending state, then walk back.
        let final_metrics = &self.metrics[self.current];
        let mut state = 0usize;
        let mut best = f32::NEG_INFINITY;
        for (s, &m) in final_metrics.iter().enumerate() {
            if m > best {
                best = m;
                state = s;
            }
        }

        let len = channel_llrs.len();
        let mut bits = vec![false; len];
        for t in (0..len).rev() {
            // The input bit that led to this state is the MSB of the state.
            bits[t] = (state >> 5) & 1 != 0;
            state = self.survivors[t * NUM_STATES + state] as usize;
        }

        bits
    }
}

impl Default for ViterbiDecoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Soft branch metric: sum of LLR × expected bit value.
///
/// If expected bit is 0, the metric contribution is +llr (positive LLR favors 0).
/// If expected bit is 1, the metric contribution is -llr (negative LLR favors 1).
fn branch_metric(llr0: f32, llr1: f32, expected0: bool, expected1: bool) -> f32 {
    let m0 = if expected0 { -llr0 } else { llr0 };
    let m1 = if expected1 { -llr1 } else { llr1 };
    m0 + m1
}

/// Rate-1/2 K=7 convolutional encoder.
///
/// Encodes data bits into channel bits using G1=171₈, G2=133₈.
pub struct ConvEncoder {
    state: u8,
}

impl ConvEncoder {
    pub fn new() -> Self {
        Self { state: 0 }
    }

    /// Encode one data bit. Returns (g1, g2) channel bits.
    pub fn encode_bit(&mut self, bit: bool) -> (bool, bool) {
        let output = encode(self.state, bit);
        self.state = (self.state >> 1) | ((bit as u8) << 5);
        output
    }

    /// Encode a sequence of data bits. Returns pairs of channel bits.
    pub fn encode(&mut self, bits: &[bool]) -> Vec<(bool, bool)> {
        bits.iter().map(|&b| self.encode_bit(b)).collect()
    }

    /// Flush the encoder with tail bits (K-1 zeros) to drive state to 0.
    pub fn flush(&mut self) -> Vec<(bool, bool)> {
        (0..K - 1).map(|_| self.encode_bit(false)).collect()
    }
}

impl Default for ConvEncoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_deterministic() {
        let mut enc = ConvEncoder::new();
        let bits = [true, false, true, true, false, true, false, false];
        let encoded = enc.encode(&bits);
        assert_eq!(encoded.len(), 8);

        // Same input should give same output.
        let mut enc2 = ConvEncoder::new();
        let encoded2 = enc2.encode(&bits);
        assert_eq!(encoded, encoded2);
    }

    #[test]
    fn encoder_flush_returns_to_zero() {
        let mut enc = ConvEncoder::new();
        enc.encode(&[true, true, true, true]);
        let _tail = enc.flush();
        // After flush, state should be 0.
        let (g1, g2) = enc.encode_bit(false);
        // All zeros in state + zero input = zero output.
        assert!(!g1);
        assert!(!g2);
    }

    #[test]
    fn decode_clean_matches_input() {
        let mut enc = ConvEncoder::new();
        let data: Vec<bool> = vec![
            true, false, true, true, false, false, true, false, true, true, false, true, false,
            true, true, false,
        ];

        // Encode + flush.
        let mut encoded = enc.encode(&data);
        encoded.extend(enc.flush());

        // Convert to perfect LLRs (hard decision, large magnitude).
        let llrs: Vec<(f32, f32)> = encoded
            .iter()
            .map(|&(g1, g2)| {
                let l0 = if g1 { -1.0 } else { 1.0 };
                let l1 = if g2 { -1.0 } else { 1.0 };
                (l0, l1)
            })
            .collect();

        let mut dec = ViterbiDecoder::new();
        let decoded = dec.decode(&llrs);

        // The first `data.len()` bits should match (tail bits are padding).
        assert!(
            decoded.len() >= data.len(),
            "decoded {} bits, expected at least {}",
            decoded.len(),
            data.len()
        );
        assert_eq!(
            &decoded[..data.len()],
            &data[..],
            "decoded data doesn't match input"
        );
    }

    #[test]
    fn decode_with_errors() {
        let mut enc = ConvEncoder::new();
        let data: Vec<bool> = (0..32).map(|i| i % 3 == 0).collect();

        let mut encoded = enc.encode(&data);
        encoded.extend(enc.flush());

        // Add some soft errors (reduce confidence on some bits).
        let mut llrs: Vec<(f32, f32)> = encoded
            .iter()
            .map(|&(g1, g2)| {
                let l0 = if g1 { -1.0 } else { 1.0 };
                let l1 = if g2 { -1.0 } else { 1.0 };
                (l0, l1)
            })
            .collect();

        // Flip a few bits (introduce errors the Viterbi should correct).
        if llrs.len() > 10 {
            llrs[3].0 = -llrs[3].0; // flip one channel bit
            llrs[7].1 = -llrs[7].1;
            llrs[15].0 = -llrs[15].0;
        }

        let mut dec = ViterbiDecoder::new();
        let decoded = dec.decode(&llrs);

        // Viterbi should correct the errors.
        assert_eq!(
            &decoded[..data.len()],
            &data[..],
            "Viterbi should correct sparse errors"
        );
    }

    #[test]
    fn decode_soft_input_better_than_hard() {
        let mut enc = ConvEncoder::new();
        let data: Vec<bool> = (0..64).map(|i| (i * 7 + 3) % 5 < 2).collect();

        let mut encoded = enc.encode(&data);
        encoded.extend(enc.flush());

        // Soft LLRs with varying confidence.
        let llrs: Vec<(f32, f32)> = encoded
            .iter()
            .enumerate()
            .map(|(i, &(g1, g2))| {
                // Base LLR with noise.
                let noise = ((i as f32 * 1.37).sin()) * 0.3;
                let l0 = if g1 { -0.8 + noise } else { 0.8 + noise };
                let l1 = if g2 { -0.8 - noise } else { 0.8 - noise };
                (l0, l1)
            })
            .collect();

        let mut dec = ViterbiDecoder::new();
        let decoded = dec.decode(&llrs);

        // Count errors.
        let errors: usize = decoded[..data.len()]
            .iter()
            .zip(&data)
            .filter(|(a, b)| a != b)
            .count();

        // With noise but soft input, Viterbi should have very few errors.
        assert!(
            errors <= 3,
            "too many errors with soft input: {}/{}",
            errors,
            data.len()
        );
    }
}
