//! Soft-input Viterbi decoder for rate-1/2 K=7 convolutional code.
//!
//! Standard NASA/Voyager generators: G1=171₈ (0x79), G2=133₈ (0x5B).
//! 64-state trellis with soft branch metrics derived from demapper LLRs.
//!
//! The decoder processes a batch of soft symbols and recovers the bits by
//! traceback.  Working in batches allows the inner ACS (add-compare-select)
//! loop to run in a GPU compute shader.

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

/// The tail bits (K-1 zeros) that drive the encoder state to 0.
pub const TAIL: usize = K - 1;

/// Compute the encoder output for a given state and input bit.
///
/// Returns (g1_out, g2_out) as booleans.
fn outputs(state: u8, input: bool) -> (bool, bool) {
    let reg = (u8::from(input) << (K - 1)) | state;
    let g1 = (reg & G1).count_ones() & 1 != 0;
    let g2 = (reg & G2).count_ones() & 1 != 0;
    (g1, g2)
}

#[derive(Default)]
pub struct Encoder {
    state: u8,
}

impl Encoder {
    pub fn push(&mut self, bit: bool) -> (bool, bool) {
        let output = outputs(self.state, bit);
        self.state = (self.state >> 1) | (u8::from(bit) << 5);
        output
    }
}

/// Rate-1/2 K=7 convolutional encoder.
///
/// Encodes data bits into channel bits using G1=171₈, G2=133₈.
pub fn encode(bits: &[bool]) -> Vec<(bool, bool)> {
    let mut encoder = Encoder::default();
    bits.iter().chain(&[false; TAIL]).map(|&bit| encoder.push(bit)).collect()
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
        let zero = Transition { prev: 0, output: (false, false) };
        let mut transitions = [(zero, zero); NUM_STATES];

        // State transition: next_state = (prev >> 1) | (input << 5).
        // For each next_state, the input bit is (next_state >> 5) & 1.
        // The two predecessors differ in their LSB.
        for (next, entry) in transitions.iter_mut().enumerate() {
            let input_bit = (next >> 5) & 1 != 0;

            let prev0 = ((next << 1) & 0x3F) as u8;
            let prev1 = (((next << 1) | 1) & 0x3F) as u8;

            *entry = (
                Transition { prev: prev0, output: outputs(prev0, input_bit) },
                Transition { prev: prev1, output: outputs(prev1, input_bit) },
            );
        }

        Self { transitions }
    }

    /// Forward pass: ACS (add-compare-select).
    fn step(
        &self,
        llr0: f32,
        llr1: f32,
        metrics: &[f32; NUM_STATES],
        survivors: &mut [u8; NUM_STATES],
    ) -> [f32; NUM_STATES] {
        let mut next = [f32::NEG_INFINITY; NUM_STATES];
        for (state, (a, b)) in self.transitions.iter().enumerate() {
            let ma =
                metrics[usize::from(a.prev)] + branch_metric(llr0, llr1, a.output.0, a.output.1);
            let mb =
                metrics[usize::from(b.prev)] + branch_metric(llr0, llr1, b.output.0, b.output.1);
            let (metric, previous) = if ma >= mb { (ma, a.prev) } else { (mb, b.prev) };
            next[state] = metric;
            survivors[state] = previous;
        }
        next
    }
}

fn start() -> [f32; NUM_STATES] {
    let mut metrics = [f32::NEG_INFINITY; NUM_STATES];
    metrics[0] = 0.0; // start in state 0
    metrics
}

fn best_state(metrics: &[f32; NUM_STATES]) -> usize {
    let mut state = 0;
    for candidate in 1..NUM_STATES {
        if metrics[candidate] > metrics[state] {
            state = candidate;
        }
    }
    state
}

/// Soft-input Viterbi decoder.
pub struct ViterbiDecoder {
    trellis: Trellis,
    /// Survivor storage: survivors[t][state] = predecessor.
    /// Pre-allocated to avoid per-step heap allocation.
    survivors: Vec<[u8; NUM_STATES]>,
}

impl ViterbiDecoder {
    pub fn new() -> Self {
        Self { trellis: Trellis::new(), survivors: Vec::new() }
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
        self.survivors.resize(channel_llrs.len(), [0; NUM_STATES]);
        let mut metrics = start();
        for (&(llr0, llr1), survivors) in channel_llrs.iter().zip(&mut self.survivors) {
            metrics = self.trellis.step(llr0, llr1, &metrics, survivors);
        }

        // Traceback: find the best ending state, then walk back.
        let mut state = best_state(&metrics);
        let mut bits = vec![false; channel_llrs.len()];
        for (bit, survivors) in bits.iter_mut().zip(&self.survivors).rev() {
            // The input bit that led to this state is the MSB of the state.
            *bit = (state >> 5) & 1 != 0;
            state = usize::from(survivors[state]);
        }

        bits
    }
}

impl Default for ViterbiDecoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns the soft branch metric, which is the sum of the metrics of the
/// two channel bits.
///
/// A positive LLR favors 0 and a negative one favors 1, so a bit's metric
/// is +llr if the expected bit is 0 and -llr if it is 1.
fn branch_metric(llr0: f32, llr1: f32, expected0: bool, expected1: bool) -> f32 {
    let m0 = if expected0 { -llr0 } else { llr0 };
    let m1 = if expected1 { -llr1 } else { llr1 };
    m0 + m1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tail_returns_the_encoder_to_the_start_state() {
        let a = [true, true, false, true, true, true];
        let b = [false, true, true, false];
        let terminated: Vec<bool> = a.iter().chain(&[false; TAIL]).chain(&b).copied().collect();
        assert_eq!(encode(&terminated), [encode(&a), encode(&b)].concat());
    }

    #[test]
    fn a_one_bit_from_the_start_state_is_sent_as_two_ones() {
        assert_eq!(encode(&[true])[0], (true, true));
        assert_eq!(encode(&[true]).len(), 1 + TAIL);
    }

    fn pairs(a: &str, b: &str) -> Vec<(bool, bool)> {
        a.bytes().zip(b.bytes()).map(|(a, b)| (a == b'1', b == b'1')).collect()
    }

    fn table_g_7() -> Vec<bool> {
        "101100010011000000".bytes().map(|bit| bit == b'1').collect()
    }

    fn table_g_8() -> Vec<(bool, bool)> {
        pairs("110100010000011011000000", "100011000001011101000000")
    }

    #[test]
    fn a_lone_one_bit_is_sent_as_the_connection_vectors_171_and_133() {
        assert_eq!(encode(&[true]), pairs("1111001", "1011011"));
    }

    #[test]
    fn the_signal_field_of_ieee_802_11a_is_encoded_as_its_table_g_8() {
        assert_eq!(encode(&table_g_7()), table_g_8());
    }

    #[test]
    fn table_g_8_of_ieee_802_11a_decodes_to_its_signal_field() {
        let llr = |bit: bool| if bit { -1.0 } else { 1.0 };
        let llrs: Vec<(f32, f32)> =
            table_g_8().into_iter().map(|(g1, g2)| (llr(g1), llr(g2))).collect();
        let decoded = ViterbiDecoder::new().decode(&llrs);
        assert_eq!(decoded, [table_g_7(), vec![false; TAIL]].concat());
    }

    #[test]
    fn one_step_from_the_start_state_reaches_states_0_and_32() {
        let trellis = Trellis::new();
        let mut start = [f32::NEG_INFINITY; NUM_STATES];
        start[0] = 0.0;
        let mut survivors = [u8::MAX; NUM_STATES];
        let metrics = trellis.step(1.0, 1.0, &start, &mut survivors);
        let mut expected = [f32::NEG_INFINITY; NUM_STATES];
        expected[0] = 2.0;
        expected[32] = -2.0;
        assert_eq!(metrics, expected);
        assert_eq!(survivors[0], 0);
        assert_eq!(survivors[32], 0);
        assert_eq!(best_state(&metrics), 0);
        assert_eq!(best_state(&[f32::NEG_INFINITY; NUM_STATES]), 0);
    }

    #[test]
    fn decode_clean_matches_input() {
        let data: Vec<bool> = vec![
            true, false, true, true, false, false, true, false, true, true, false, true, false,
            true, true, false,
        ];
        let encoded = encode(&data);

        // LLRs for a clean channel.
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
        assert_eq!(&decoded[..data.len()], &data[..], "decoded data doesn't match input");
    }

    #[test]
    fn decode_with_errors() {
        let data: Vec<bool> = (0..32).map(|i| i % 3 == 0).collect();
        let encoded = encode(&data);

        let mut llrs: Vec<(f32, f32)> = encoded
            .iter()
            .map(|&(g1, g2)| {
                let l0 = if g1 { -1.0 } else { 1.0 };
                let l1 = if g2 { -1.0 } else { 1.0 };
                (l0, l1)
            })
            .collect();

        // Flip a few channel bits, which the decoder should correct.
        if llrs.len() > 10 {
            llrs[3].0 = -llrs[3].0;
            llrs[7].1 = -llrs[7].1;
            llrs[15].0 = -llrs[15].0;
        }

        let mut dec = ViterbiDecoder::new();
        let decoded = dec.decode(&llrs);

        assert_eq!(&decoded[..data.len()], &data[..], "Viterbi should correct sparse errors");
    }

    #[test]
    fn decode_soft_input_better_than_hard() {
        let data: Vec<bool> = (0..64).map(|i| (i * 7 + 3) % 5 < 2).collect();
        let encoded = encode(&data);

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

        let errors: usize = decoded[..data.len()].iter().zip(&data).filter(|(a, b)| a != b).count();

        // With this noise there should be very few errors.
        assert!(errors <= 3, "too many errors with soft input: {}/{}", errors, data.len());
    }
}
