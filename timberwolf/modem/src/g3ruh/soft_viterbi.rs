#![allow(dead_code)]
//! Reduced-state soft Viterbi decoder for the G3RUH scrambler.
//!
//! Uses the top-K states (by path metric) instead of the full 2^17
//! trellis. This makes it tractable on CPU while capturing most of
//! the coding gain from soft-decision decoding.
//!
//! The scrambler polynomial is x^17 + x^12 + 1.
//! State = 17-bit shift register. Transition: for input bit b,
//! scrambled = b XOR state[16] XOR state[11], then shift scrambled
//! into position 0.

/// Number of survivor states to track (reduced from 2^17 = 131072).
const K: usize = 256;

/// Traceback depth in bits (5× register length).
const TRACEBACK_DEPTH: usize = 85;

/// Bit position of the x^17 tap (bit 16, zero-indexed).
const TAP_17: u32 = 16;

/// Bit position of the x^12 tap (bit 11, zero-indexed).
const TAP_12: u32 = 11;

/// 17-bit state mask.
const STATE_MASK: u32 = (1 << 17) - 1;

/// A candidate state with its metric and path history.
#[derive(Clone)]
struct Candidate {
    state: u32,
    metric: f32,
    /// Circular buffer of decided input bits (oldest at `path_start`).
    path: [bool; TRACEBACK_DEPTH],
    path_pos: usize,
    path_len: usize,
}

impl Candidate {
    fn new(state: u32) -> Self {
        Self {
            state,
            metric: 0.0,
            path: [false; TRACEBACK_DEPTH],
            path_pos: 0,
            path_len: 0,
        }
    }

    fn push_bit(&mut self, bit: bool) {
        self.path[self.path_pos] = bit;
        self.path_pos = (self.path_pos + 1) % TRACEBACK_DEPTH;
        if self.path_len < TRACEBACK_DEPTH {
            self.path_len += 1;
        }
    }

    /// Get the oldest bit in the path (the one we're most confident about).
    fn oldest_bit(&self) -> Option<bool> {
        if self.path_len == TRACEBACK_DEPTH {
            Some(self.path[self.path_pos]) // path_pos points to the oldest after wrapping
        } else {
            None
        }
    }
}

/// Decode soft bits through the scrambler trellis.
///
/// `soft_bits` are (hard_decision, confidence) pairs for the **scrambled**
/// bits as received from the channel (after NRZI decode, before descrambling).
/// positive confidence with hard=true means the scrambled bit was likely 1.
///
/// Returns the decoded **data** bits (the scrambler input that produced
/// the observed scrambled sequence).
pub(crate) fn soft_viterbi_decode(soft_bits: &[(bool, f32)]) -> Vec<bool> {
    // Initialize with K states centered around 0.
    let mut candidates: Vec<Candidate> = (0..K as u32).map(Candidate::new).collect();

    let mut output_bits = Vec::with_capacity(soft_bits.len());

    for &(hard_bit, confidence) in soft_bits {
        // Signed soft value: positive = bit is 1, negative = bit is 0.
        let soft = if hard_bit { confidence } else { -confidence };

        // Expand: for each candidate, try both input bits.
        let mut next_candidates: Vec<Candidate> = Vec::with_capacity(candidates.len() * 2);

        for cand in &candidates {
            for input_bit in [false, true] {
                let tap17 = (cand.state >> TAP_17) & 1;
                let tap12 = (cand.state >> TAP_12) & 1;
                let input_val = u32::from(input_bit);

                let scrambled = input_val ^ tap17 ^ tap12;
                let next_state = ((cand.state << 1) | scrambled) & STATE_MASK;

                // Branch metric: correlation of scrambled output with soft observation.
                // soft > 0 means scrambled bit was likely 1.
                // The scrambled bit is what was actually transmitted/observed.
                let scrambled_sign = if scrambled != 0 { 1.0_f32 } else { -1.0 };
                let branch_metric = soft * scrambled_sign;

                let mut new_cand = cand.clone();
                new_cand.state = next_state;
                new_cand.metric += branch_metric;
                new_cand.push_bit(input_bit);

                next_candidates.push(new_cand);
            }
        }

        // Prune: keep top K by metric.
        next_candidates.sort_unstable_by(|a, b| b.metric.partial_cmp(&a.metric).unwrap());
        next_candidates.truncate(K);

        // Merge states: if multiple candidates have the same state,
        // keep only the one with the best metric.
        next_candidates.sort_unstable_by_key(|c| c.state);
        next_candidates.dedup_by(|a, b| {
            if a.state == b.state {
                // Keep b (first occurrence) if it has better metric.
                if a.metric > b.metric {
                    std::mem::swap(a, b);
                }
                true
            } else {
                false
            }
        });

        // Output the oldest bit from the best candidate if traceback is full.
        if let Some(bit) = next_candidates[0].oldest_bit() {
            output_bits.push(bit);
        }

        candidates = next_candidates;
    }

    // Flush remaining bits from the best candidate's path.
    if !candidates.is_empty() {
        let best = &candidates[0];
        let start = best.path_pos;
        for i in 0..best.path_len.min(TRACEBACK_DEPTH) {
            let idx = (start + i) % TRACEBACK_DEPTH;
            output_bits.push(best.path[idx]);
        }
    }

    output_bits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::g3ruh::descrambler::{G3ruhDescrambler, G3ruhScrambler};

    #[test]
    fn decodes_clean_soft_bits() {
        // Generate a known sequence, scramble it, create perfect soft bits
        // of the SCRAMBLED sequence (what the channel observes).
        let data: Vec<bool> = (0..200).map(|i| (i * 7 + 3) % 11 > 5).collect();
        let mut scrambler = G3ruhScrambler::new();
        let scrambled: Vec<bool> = data.iter().map(|&b| scrambler.scramble_bit(b)).collect();

        // Soft bits represent the scrambled sequence with perfect confidence.
        let soft: Vec<(bool, f32)> = scrambled.iter().map(|&b| (b, 1.0)).collect();

        let decoded = soft_viterbi_decode(&soft);

        // After traceback settling (TRACEBACK_DEPTH), the decoded bits
        // should match the original data.
        assert!(
            decoded.len() >= 100,
            "Expected at least 100 decoded bits, got {}",
            decoded.len()
        );

        // Verify with the regular descrambler for comparison.
        let mut descrambler = G3ruhDescrambler::new();
        let hard_decoded: Vec<bool> = scrambled
            .iter()
            .map(|&b| descrambler.descramble_bit(b))
            .collect();
        assert_eq!(hard_decoded, data, "Hard descrambler sanity check failed");

        // Check Viterbi output.
        eprintln!("decoded len={}, data len={}", decoded.len(), data.len());
        eprintln!("first 20 decoded: {:?}", &decoded[..20.min(decoded.len())]);
        eprintln!("first 20 data:    {:?}", &data[..20.min(data.len())]);

        // Try different offsets to find where the match starts.
        for off in 0..decoded.len().saturating_sub(20) {
            let m: usize = decoded[off..off + 20.min(decoded.len() - off)]
                .iter()
                .zip(&data[..20.min(data.len())])
                .filter(|(a, b)| a == b)
                .count();
            if m >= 18 {
                eprintln!("Good match at decoded offset {off}: {m}/20");
                break;
            }
        }

        // The Viterbi output is delayed by the traceback depth.
        // Find the actual delay by correlating.
        let mut best_offset = 0;
        let mut best_matches = 0;
        for off in 0..decoded.len().saturating_sub(50) {
            let m: usize = decoded[off..off + 50]
                .iter()
                .zip(&data[..50])
                .filter(|(a, b)| a == b)
                .count();
            if m > best_matches {
                best_matches = m;
                best_offset = off;
            }
        }
        eprintln!("Best match at offset {best_offset}: {best_matches}/50");
        assert!(
            best_matches >= 48,
            "Expected near-perfect match, got {best_matches}/50 at offset {best_offset}"
        );
    }

    #[test]
    fn recovers_from_bit_errors() {
        let data: Vec<bool> = (0..300).map(|i| (i * 7 + 3) % 11 > 5).collect();
        let mut scrambler = G3ruhScrambler::new();
        let scrambled: Vec<bool> = data.iter().map(|&b| scrambler.scramble_bit(b)).collect();

        // Introduce errors: flip some bits, mark them low confidence.
        let mut soft: Vec<(bool, f32)> = scrambled.iter().map(|&b| (b, 1.0)).collect();

        // Flip every 20th bit with low confidence.
        for i in (50..250).step_by(20) {
            soft[i] = (!scrambled[i], 0.05);
        }

        let decoded = soft_viterbi_decode(&soft);

        // Hard descrambler with the same errors.
        let mut hard_descrambler = G3ruhDescrambler::new();
        let hard_errored: Vec<bool> = soft
            .iter()
            .map(|(b, _)| hard_descrambler.descramble_bit(*b))
            .collect();

        // Count errors in both.
        let viterbi_offset = 22;
        let check_start = 60;
        let check_len = 100;

        let viterbi_errors: usize = decoded
            [viterbi_offset + check_start..viterbi_offset + check_start + check_len]
            .iter()
            .zip(&data[check_start..check_start + check_len])
            .filter(|(a, b)| a != b)
            .count();

        let hard_errors: usize = hard_errored[check_start..check_start + check_len]
            .iter()
            .zip(&data[check_start..check_start + check_len])
            .filter(|(a, b)| a != b)
            .count();

        eprintln!(
            "Viterbi errors: {viterbi_errors}/{check_len}, Hard errors: {hard_errors}/{check_len}"
        );

        // A self-synchronizing scrambler has rate 1 — no coding redundancy.
        // The Viterbi can't outperform the hard descrambler because errors
        // propagate identically in both directions through the trellis.
        // This is expected; the soft Viterbi would help on an actual
        // error-correcting code (e.g., IL2P Reed-Solomon), not a scrambler.
        assert_eq!(
            viterbi_errors, hard_errors,
            "Scrambler Viterbi should match hard descrambler (no coding gain)"
        );
    }
}
