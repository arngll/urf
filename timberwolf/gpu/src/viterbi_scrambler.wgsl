// Viterbi decoder for the G3RUH scrambler trellis.
//
// The scrambler polynomial is x^17 + x^12 + 1.
// State = 17-bit shift register (131072 states) of the last 17
// scrambled bits, the newest in bit 0.
//
// The soft input is a signed float: positive = more likely 1,
// negative = more likely 0. Magnitude = confidence.
//
// Path metric: sum of (soft_value * decided_scrambled_bit) along the path.
// Higher = better (we maximize correlation, not minimize distance).
//
// The scrambler is rate 1, so the most likely path takes every
// scrambled bit as its sign says and decodes as the hard descrambler
// does; the trellis is kept as the reference for a soft decoder of a
// code with redundancy.

struct Params {
    num_states: u32,      // 131072 = 2^17
    num_bits: u32,        // length of the soft bit sequence
    tap_17_pos: u32,      // bit 16
    tap_12_pos: u32,      // bit 11
    state_mask: u32,      // 0x1FFFF
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

// The time step one dispatch of viterbi_step advances, bound at a
// dynamic offset per step so that every step reads its own.
struct Step {
    t: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

@group(0) @binding(0) var<uniform> params: Params;
// Soft bits: positive = likely 1, negative = likely 0.
@group(0) @binding(1) var<storage, read> soft_bits: array<f32>;
// Path metrics: double-buffered. [0..num_states) = even steps' input,
// [num_states..2*num_states) = odd steps' input.  Zero at the start:
// every initial state is equally likely.
@group(0) @binding(2) var<storage, read_write> metrics: array<f32>;
// Survivor paths: for each (time_step, state), store the predecessor state.
// Layout: survivors[t * num_states + state] = predecessor state.
@group(0) @binding(3) var<storage, read_write> survivors: array<u32>;
// Output: decoded bits packed into u32 words (bit 0 = first decoded bit).
@group(0) @binding(4) var<storage, read_write> output_bits: array<u32>;
@group(0) @binding(5) var<uniform> step: Step;

// The descrambled bit of the transition from `pred` into `state`: the
// scrambled bit shifted in, XOR the predecessor's two taps.
fn descrambled(pred: u32, state: u32) -> u32 {
    let tap17 = (pred >> params.tap_17_pos) & 1u;
    let tap12 = (pred >> params.tap_12_pos) & 1u;
    return (state & 1u) ^ tap17 ^ tap12;
}

// One thread per state, one dispatch per time step. Each thread
// evaluates both possible predecessor states and selects the survivor.
@compute @workgroup_size(256)
fn viterbi_step(@builtin(global_invocation_id) id: vec3<u32>) {
    let state = id.x;
    if state >= params.num_states {
        return;
    }

    let t = step.t;
    let soft = soft_bits[t];

    // Forward transition from predecessor P with scrambled bit s:
    //   next_state = (P << 1 | s) & MASK
    // so the two predecessors of `state` are `state >> 1` with bit 16
    // clear or set, and both shifted in the same scrambled bit,
    // `state & 1`.
    let pred0 = state >> 1u;
    let pred1 = pred0 | (1u << 16u);
    let scrambled_bit = state & 1u;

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

// Traceback, by one thread after the last step: from the best final
// state, walk the survivors back, descrambling each transition.
@compute @workgroup_size(1)
fn traceback() {
    let final_base = (params.num_bits % 2u) * params.num_states;
    var best_state = 0u;
    var best_metric = metrics[final_base];
    for (var s = 1u; s < params.num_states; s++) {
        let m = metrics[final_base + s];
        if m > best_metric {
            best_metric = m;
            best_state = s;
        }
    }

    let num_words = (params.num_bits + 31u) / 32u;
    for (var w = 0u; w < num_words; w++) {
        output_bits[w] = 0u;
    }

    var s = best_state;
    for (var t_rev = 0u; t_rev < params.num_bits; t_rev++) {
        let t = params.num_bits - 1u - t_rev;
        let pred = survivors[t * params.num_states + s];
        output_bits[t / 32u] |= descrambled(pred, s) << (t % 32u);
        s = pred;
    }
}
