// Viterbi decoder for G3RUH scrambler trellis.
//
// The scrambler polynomial is x^17 + x^12 + 1.
// State = 17-bit shift register (131072 states).
// At each time step, for each state, we evaluate two transitions
// (input bit 0 and input bit 1) and keep the survivor.
//
// The soft input is a signed float: positive = more likely 1,
// negative = more likely 0. Magnitude = confidence.
//
// Path metric: sum of (soft_value * decided_scrambled_bit) along the path.
// Higher = better (we maximize correlation, not minimize distance).

// After NRZI decoding, the scrambler input bit determines the
// scrambled output bit as: scrambled = input XOR state[16] XOR state[11].
// The scrambled bit is what was actually transmitted, so the soft
// observation corresponds to it.

struct Params {
    num_states: u32,      // 131072 = 2^17
    num_bits: u32,        // length of the soft bit sequence
    tap_17_pos: u32,      // bit 16
    tap_12_pos: u32,      // bit 11
    state_mask: u32,      // 0x1FFFF
}

@group(0) @binding(0) var<uniform> params: Params;
// Soft bits: positive = likely 1, negative = likely 0.
@group(0) @binding(1) var<storage, read> soft_bits: array<f32>;
// Path metrics: double-buffered. [0..num_states) = current, [num_states..2*num_states) = next.
@group(0) @binding(2) var<storage, read_write> metrics: array<f32>;
// Survivor paths: for each (time_step, state), store the predecessor state.
// Layout: survivors[t * num_states + state] = predecessor state.
@group(0) @binding(3) var<storage, read_write> survivors: array<u32>;
// Output: decoded bits after traceback.
@group(0) @binding(4) var<storage, read_write> output_bits: array<u32>;

// One thread per state. Each thread evaluates both possible predecessor
// states and selects the survivor.
@compute @workgroup_size(256)
fn viterbi_step(@builtin(global_invocation_id) id: vec3<u32>) {
    let state = id.x;
    if state >= params.num_states {
        return;
    }

    let t = id.y; // time step (dispatched externally per step)
    if t >= params.num_bits {
        return;
    }

    let soft = soft_bits[t];

    // Current state = `state`. What are the two possible predecessor states
    // that could have transitioned to this state?
    //
    // The scrambler shifts left and inserts the scrambled bit at position 0.
    // So if the current state is S, the predecessor had:
    //   S >> 1 (with bit 16 being either 0 or 1).
    // predecessor_0 = (state >> 1)              (bit 16 was 0)
    // predecessor_1 = (state >> 1) | (1 << 16)  (bit 16 was 1)
    //
    // Wait — the scrambler shifts the SCRAMBLED bit into position 0.
    // Current state[0] is the most recently shifted-in scrambled bit.
    // predecessor = state >> 1, and state[0] = scrambled bit that was shifted in.
    //
    // Actually for Viterbi we go forward: from predecessor state, we
    // try both input bits and see which successor matches `state`.
    //
    // Forward transition from predecessor P with input bit b:
    //   scrambled = b XOR P[16] XOR P[11]
    //   next_state = (P << 1 | scrambled) & MASK
    //
    // So the current state S was reached from predecessor P where:
    //   S = (P << 1 | scrambled) & MASK
    //   => P = (S >> 1) | (P_bit16 << 16)   ... but we don't know P_bit16.
    //
    // There are exactly 2 predecessors for each state. Let's compute them.

    let s_shifted = state >> 1u;

    // Predecessor with MSB = 0.
    let pred0 = s_shifted;
    // Predecessor with MSB = 1.
    let pred1 = s_shifted | (1u << 16u);

    // For each predecessor, determine what scrambled bit was produced.
    // scrambled = state & 1  (the bit that was shifted into position 0)
    let scrambled_bit = state & 1u;

    // For pred0: input_bit = scrambled XOR pred0[16] XOR pred0[11]
    let tap17_p0 = (pred0 >> params.tap_17_pos) & 1u;
    let tap12_p0 = (pred0 >> params.tap_12_pos) & 1u;
    let input0 = scrambled_bit ^ tap17_p0 ^ tap12_p0;

    let tap17_p1 = (pred1 >> params.tap_17_pos) & 1u;
    let tap12_p1 = (pred1 >> params.tap_12_pos) & 1u;
    let input1 = scrambled_bit ^ tap17_p1 ^ tap12_p1;

    // Branch metric: correlation of the scrambled output with the soft observation.
    // soft > 0 means scrambled bit was likely 1.
    // scrambled_bit is 0 or 1; convert to +1/-1 for correlation.
    let scrambled_sign = f32(scrambled_bit) * 2.0 - 1.0;
    let branch_metric = soft * scrambled_sign;

    // Read predecessor metrics from current buffer.
    let base_curr = (t % 2u) * params.num_states;
    let base_next = ((t + 1u) % 2u) * params.num_states;

    let metric0 = metrics[base_curr + pred0] + branch_metric;
    let metric1 = metrics[base_curr + pred1] + branch_metric;

    // Select survivor (maximize metric).
    if metric0 >= metric1 {
        metrics[base_next + state] = metric0;
        survivors[t * params.num_states + state] = pred0;
    } else {
        metrics[base_next + state] = metric1;
        survivors[t * params.num_states + state] = pred1;
    }
}
