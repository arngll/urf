// Viterbi decoder for rate-1/2 K=7 convolutional code.
//
// Generators: G1=0x79 (octal 171), G2=0x5B (octal 133).
// 64 states, one workgroup of 64 threads.
//
// The entire trellis is processed in a single dispatch: each thread
// handles one state, with workgroupBarrier() between time steps.
// This avoids per-step CPU dispatch overhead.
//
// Input:  LLR pairs (f32 x 2 per trellis step).
//         Positive LLR = bit more likely 0.
// Output: Decoded bits packed as u32 words (bit 0 = first decoded bit).

struct Params {
    num_steps: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

const NUM_STATES: u32 = 64u;
const G1: u32 = 0x79u;  // octal 171
const G2: u32 = 0x5Bu;  // octal 133

@group(0) @binding(0) var<uniform> params: Params;
// LLR pairs: llrs[2*t] = llr for G1 output, llrs[2*t+1] = llr for G2 output.
@group(0) @binding(1) var<storage, read> llrs: array<f32>;
// Path metrics: double-buffered in workgroup shared memory.
// Survivor paths: survivors[t * 64 + state] = predecessor state.
@group(0) @binding(2) var<storage, read_write> survivors: array<u32>;
// Output: decoded bits packed into u32 words.
@group(0) @binding(3) var<storage, read_write> decoded: array<u32>;

// Shared memory for path metrics (double-buffered).
var<workgroup> metrics: array<f32, 128>; // [0..64) = current, [64..128) = next

// Precompute encoder output for a (state, input_bit) pair.
// Returns encoded output bits as (g1, g2).
fn encode(state: u32, input: u32) -> vec2<u32> {
    let reg = (state << 1u) | input;
    let g1 = countOneBits(reg & G1) & 1u;
    let g2 = countOneBits(reg & G2) & 1u;
    return vec2<u32>(g1, g2);
}

// Compute branch metric from LLRs and expected output bits.
fn branch_metric(llr0: f32, llr1: f32, expected: vec2<u32>) -> f32 {
    // If expected bit is 0, metric += llr (positive llr favors 0).
    // If expected bit is 1, metric -= llr.
    let m0 = select(llr0, -llr0, expected.x != 0u);
    let m1 = select(llr1, -llr1, expected.y != 0u);
    return m0 + m1;
}

@compute @workgroup_size(64)
fn viterbi_decode(@builtin(local_invocation_id) lid: vec3<u32>) {
    let state = lid.x;

    // Initialize path metrics: state 0 = 0.0, all others = -infinity.
    let curr_base = 0u;
    let next_base = NUM_STATES;

    if state == 0u {
        metrics[curr_base] = 0.0;
    } else {
        metrics[curr_base + state] = -1e30;
    }
    metrics[next_base + state] = -1e30;

    workgroupBarrier();

    // Precompute this state's two predecessors and their expected outputs.
    // State transition: next = (prev >> 1) | (input << 5).
    // So for this state: input_bit = (state >> 5) & 1.
    // Predecessors: prev with LSB=0 and LSB=1.
    let input_bit = (state >> 5u) & 1u;
    let pred0 = (state << 1u) & 0x3Fu;
    let pred1 = pred0 | 1u;
    let out0 = encode(pred0, input_bit);
    let out1 = encode(pred1, input_bit);

    // Forward pass: ACS for each time step.
    for (var t = 0u; t < params.num_steps; t++) {
        let llr0 = llrs[2u * t];
        let llr1 = llrs[2u * t + 1u];

        let read_base = select(curr_base, next_base, t % 2u != 0u);
        let write_base = select(next_base, curr_base, t % 2u != 0u);

        let bm0 = branch_metric(llr0, llr1, out0);
        let bm1 = branch_metric(llr0, llr1, out1);

        let m0 = metrics[read_base + pred0] + bm0;
        let m1 = metrics[read_base + pred1] + bm1;

        if m0 >= m1 {
            metrics[write_base + state] = m0;
            survivors[t * NUM_STATES + state] = pred0;
        } else {
            metrics[write_base + state] = m1;
            survivors[t * NUM_STATES + state] = pred1;
        }

        workgroupBarrier();
    }

    // The traceback reads survivors every thread wrote to storage;
    // workgroupBarrier orders workgroup memory only.
    storageBarrier();

    // Traceback (single-threaded by state 0).
    if state != 0u {
        return;
    }

    // Find best final state.
    let final_base = select(curr_base, next_base, params.num_steps % 2u != 0u);
    var best_state = 0u;
    var best_metric = -1e30;
    for (var s = 0u; s < NUM_STATES; s++) {
        let m = metrics[final_base + s];
        if m > best_metric {
            best_metric = m;
            best_state = s;
        }
    }

    // Walk back through survivors, packing decoded bits into u32 words.
    let num_words = (params.num_steps + 31u) / 32u;
    for (var w = 0u; w < num_words; w++) {
        decoded[w] = 0u;
    }

    var s = best_state;
    for (var t_rev = 0u; t_rev < params.num_steps; t_rev++) {
        let t = params.num_steps - 1u - t_rev;
        // The input bit that led to state s is (s >> 5) & 1.
        let bit = (s >> 5u) & 1u;
        let word_idx = t / 32u;
        let bit_idx = t % 32u;
        decoded[word_idx] |= bit << bit_idx;
        s = survivors[t * NUM_STATES + s];
    }
}
