//! Min-sum belief propagation decoder for LDPC codes.
//!
//! The decoder takes and produces soft values (LLRs).  It uses the min-sum
//! approximation, which is simpler than sum-product, performs well and
//! suits a GPU.
//!
//! The parity check matrix comes from labrador-ldpc's `iter_paritychecks()`
//! and is converted to CSR format for efficient iteration.

use labrador_ldpc::LDPCCode;

/// CSR (compressed sparse row) representation of the parity check matrix.
/// Rows = check nodes, columns = variable nodes.
pub struct ParityCheckMatrix {
    /// Number of check nodes (rows).
    pub num_checks: usize,
    /// Number of variable nodes (columns).
    pub num_vars: usize,
    /// Row pointer: `row_ptr[i]..row_ptr[i + 1]` indexes into `col_idx` for check i.
    pub row_ptr: Vec<usize>,
    /// Column indices: the variable nodes connected to each check.
    pub col_idx: Vec<usize>,
}

impl ParityCheckMatrix {
    /// Extract the H matrix from a labrador-ldpc code.
    pub fn from_code(code: LDPCCode) -> Self {
        let num_checks = code.n() - code.k();
        let num_vars = code.n();

        // Collect all (check, var) edges and sort by check.
        let mut edges: Vec<(usize, usize)> = code.iter_paritychecks().collect();
        edges.sort_unstable();

        // Build CSR.
        let mut row_ptr = vec![0usize; num_checks + 1];
        let mut col_idx = Vec::with_capacity(edges.len());

        for &(check, var) in &edges {
            col_idx.push(var);
            row_ptr[check + 1] += 1;
        }

        // Cumulative sum.
        for i in 1..=num_checks {
            row_ptr[i] += row_ptr[i - 1];
        }

        Self { num_checks, num_vars, row_ptr, col_idx }
    }

    /// Number of edges in the Tanner graph.
    pub fn num_edges(&self) -> usize {
        self.col_idx.len()
    }
}

/// The error for input that does not have exactly one soft value for each
/// of the code's variable nodes.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("belief propagation needs {variables} soft values, not {soft_values}")]
pub struct LengthMismatch {
    pub variables: usize,
    pub soft_values: usize,
}

/// Min-sum belief propagation LDPC decoder.
///
/// Operates on LLR values: positive = bit more likely 0,
/// negative = bit more likely 1.
pub struct BpDecoder {
    h: ParityCheckMatrix,
    /// Check-to-variable messages, with the same indices as `col_idx`.
    c2v: Vec<f32>,
    /// Variable-to-check messages, with the same indices as `col_idx`.
    v2c: Vec<f32>,
    /// Scaling factor for min-sum approximation (typically 0.75–0.8).
    alpha: f32,
    /// The indices of the edges that connect to each variable.
    var_edges: Vec<Vec<usize>>,
}

impl BpDecoder {
    /// Create a new BP decoder for the given LDPC code.
    pub fn new(code: LDPCCode) -> Self {
        let h = ParityCheckMatrix::from_code(code);
        let num_edges = h.num_edges();

        // Precompute the column view (variable-to-edge mapping).
        let mut var_edges: Vec<Vec<usize>> = vec![Vec::new(); h.num_vars];
        for check in 0..h.num_checks {
            let start = h.row_ptr[check];
            let end = h.row_ptr[check + 1];
            for idx in start..end {
                var_edges[h.col_idx[idx]].push(idx);
            }
        }

        Self { h, c2v: vec![0.0; num_edges], v2c: vec![0.0; num_edges], alpha: 0.75, var_edges }
    }

    /// Decode received LLR values.
    ///
    /// `channel_llr[i]` is the channel LLR for variable node i.  Returns
    /// the hard decisions once all parity checks are satisfied, or after
    /// `max_iter` iterations.  Returns an error if there is not exactly one
    /// LLR for each variable node.
    pub fn decode(
        &mut self,
        channel_llr: &[f32],
        max_iter: usize,
    ) -> Result<Vec<bool>, LengthMismatch> {
        self.start(channel_llr)?;

        for _iter in 0..max_iter {
            self.check_node_update();

            self.variable_node_update(channel_llr);

            // Early termination: check if all parity checks are satisfied.
            let decisions = self.hard_decisions(channel_llr);
            if self.all_checks_satisfied(&decisions) {
                return Ok(decisions);
            }
        }

        Ok(self.hard_decisions(channel_llr))
    }

    /// Returns the belief in each variable after exactly `iterations`
    /// rounds of message passing, without stopping early when the parity
    /// checks are satisfied.  A belief is the variable's channel LLR plus
    /// the messages from all of its checks.  The beliefs from the GPU
    /// decoder (twgpu) must agree with these.
    pub fn beliefs(
        &mut self,
        channel_llr: &[f32],
        iterations: usize,
    ) -> Result<Vec<f32>, LengthMismatch> {
        self.start(channel_llr)?;
        for _ in 0..iterations {
            self.check_node_update();
            self.variable_node_update(channel_llr);
        }
        Ok(self.current_beliefs(channel_llr))
    }

    /// Clears the check messages and sends each variable's channel LLR to
    /// its checks.  Fails if there is not exactly one LLR for each
    /// variable.
    fn start(&mut self, channel_llr: &[f32]) -> Result<(), LengthMismatch> {
        if channel_llr.len() != self.h.num_vars {
            return Err(LengthMismatch {
                variables: self.h.num_vars,
                soft_values: channel_llr.len(),
            });
        }

        self.c2v.fill(0.0);
        for (v2c, &var) in self.v2c.iter_mut().zip(&self.h.col_idx) {
            *v2c = channel_llr[var];
        }
        Ok(())
    }

    /// Min-sum check node update.
    fn check_node_update(&mut self) {
        for check in 0..self.h.num_checks {
            let start = self.h.row_ptr[check];
            let end = self.h.row_ptr[check + 1];

            // The message on each edge needs the product of the signs and
            // the minimum of the magnitudes of all the *other* incoming
            // messages.  The first pass finds the sign of the whole product
            // and the two smallest magnitudes, and the second pass computes
            // the messages from them.
            let mut total_sign = 1i8;
            let mut min1 = f32::INFINITY;
            let mut min2 = f32::INFINITY;
            let mut min1_idx = 0;

            for (idx, &msg) in (start..end).zip(&self.v2c[start..end]) {
                if msg < 0.0 {
                    total_sign = -total_sign;
                }
                let abs = msg.abs();
                if abs < min1 {
                    min2 = min1;
                    min1 = abs;
                    min1_idx = idx;
                } else if abs < min2 {
                    min2 = abs;
                }
            }

            for idx in start..end {
                let msg = self.v2c[idx];
                let sign = if msg < 0.0 { -total_sign } else { total_sign };
                let min = if idx == min1_idx { min2 } else { min1 };
                self.c2v[idx] = f32::from(sign) * min * self.alpha;
            }
        }
    }

    /// Variable node update.
    fn variable_node_update(&mut self, channel_llr: &[f32]) {
        for (var, edges) in self.var_edges.iter().enumerate() {
            // Total belief = channel LLR + sum of all incoming c2v messages.
            let total: f32 = channel_llr[var] + edges.iter().map(|&idx| self.c2v[idx]).sum::<f32>();

            // The outgoing message on each edge is the total without the
            // message that came in on that edge.
            for &idx in edges {
                self.v2c[idx] = total - self.c2v[idx];
            }
        }
    }

    /// Returns each variable's channel LLR plus the messages from its
    /// checks.
    fn current_beliefs(&self, channel_llr: &[f32]) -> Vec<f32> {
        let mut var_sum = channel_llr.to_vec();
        for (&var, &c2v) in self.h.col_idx.iter().zip(&self.c2v) {
            var_sum[var] += c2v;
        }
        var_sum
    }

    /// Hard decisions based on current beliefs.
    fn hard_decisions(&self, channel_llr: &[f32]) -> Vec<bool> {
        self.current_beliefs(channel_llr).iter().map(|&llr| llr < 0.0).collect()
    }

    /// Check if all parity checks are satisfied by the given decisions.
    fn all_checks_satisfied(&self, decisions: &[bool]) -> bool {
        for check in 0..self.h.num_checks {
            let start = self.h.row_ptr[check];
            let end = self.h.row_ptr[check + 1];
            let mut parity = false;
            for idx in start..end {
                parity ^= decisions[self.h.col_idx[idx]];
            }
            if parity {
                return false; // odd parity = check failed
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parity_matrix_structure_tc128() {
        let h = ParityCheckMatrix::from_code(LDPCCode::TC128);
        assert_eq!(h.num_checks, 64);
        assert_eq!(h.num_vars, 128);
        assert!(h.num_edges() > 0, "should have edges");

        // All column indices should be valid.
        for &col in &h.col_idx {
            assert!(col < 128, "invalid column index: {}", col);
        }
    }

    #[test]
    fn bp_decode_clean_tc128() {
        let code = LDPCCode::TC128;
        let data: Vec<u8> = (0..8).collect();

        let mut codeword = vec![0u8; code.n() / 8];
        code.copy_encode(&data, &mut codeword);

        // Convert to LLR: 0 bit → +1.0, 1 bit → -1.0.
        let llr: Vec<f32> = (0..code.n())
            .map(|i| {
                let byte = codeword[i / 8];
                let bit = (byte >> (7 - i % 8)) & 1;
                if bit == 0 { 1.0 } else { -1.0 }
            })
            .collect();

        let mut decoder = BpDecoder::new(code);
        let decoded = decoder.decode(&llr, 50).unwrap();

        // Convert bits back to bytes and check.
        let decoded_bytes: Vec<u8> = (0..code.n() / 8)
            .map(|i| {
                let mut byte = 0u8;
                for b in 0..8 {
                    if decoded[i * 8 + b] {
                        byte |= 1 << (7 - b);
                    }
                }
                byte
            })
            .collect();

        assert_eq!(&decoded_bytes[..8], &data[..], "clean BP decode should match input");
    }

    #[test]
    fn bp_corrects_errors_tc128() {
        let code = LDPCCode::TC128;
        let data: Vec<u8> = (0..8).map(|i| i * 17 + 5).collect();

        let mut codeword = vec![0u8; code.n() / 8];
        code.copy_encode(&data, &mut codeword);

        // Corrupt a byte.
        codeword[0] ^= 0x55;

        let llr: Vec<f32> = (0..code.n())
            .map(|i| {
                let byte = codeword[i / 8];
                let bit = (byte >> (7 - i % 8)) & 1;
                if bit == 0 { 1.0 } else { -1.0 }
            })
            .collect();

        let mut decoder = BpDecoder::new(code);
        let decoded = decoder.decode(&llr, 100).unwrap();

        let decoded_bytes: Vec<u8> = (0..8)
            .map(|i| {
                let mut byte = 0u8;
                for b in 0..8 {
                    if decoded[i * 8 + b] {
                        byte |= 1 << (7 - b);
                    }
                }
                byte
            })
            .collect();

        assert_eq!(decoded_bytes, data, "BP should correct sparse errors");
    }
}
