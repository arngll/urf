// Min-sum belief propagation LDPC decoder.
//
// Parallelizes the check node update: one thread per check node.
// Variable node update and hard decisions run with one thread per variable.
// The H matrix is in CSR format.

struct Params {
    num_checks: u32,
    num_vars: u32,
    num_edges: u32,
    max_iter: u32,
    alpha: f32,     // min-sum scaling factor
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

@group(0) @binding(0) var<uniform> params: Params;
// CSR row pointers: row_ptr[i]..row_ptr[i+1] for check i.
@group(0) @binding(1) var<storage, read> row_ptr: array<u32>;
// CSR column indices: variable nodes connected to each check.
@group(0) @binding(2) var<storage, read> col_idx: array<u32>;
// Channel LLRs (one per variable node).
@group(0) @binding(3) var<storage, read> channel_llr: array<f32>;
// Check-to-variable messages (one per edge).
@group(0) @binding(4) var<storage, read_write> c2v: array<f32>;
// Variable-to-check messages (one per edge).
@group(0) @binding(5) var<storage, read_write> v2c: array<f32>;
// Variable beliefs (total LLR per variable, for hard decisions).
@group(0) @binding(6) var<storage, read_write> beliefs: array<f32>;
// Output: hard decision bits packed as u32 words.
@group(0) @binding(7) var<storage, read_write> decoded: array<u32>;

// Check node update: one thread per check node.
@compute @workgroup_size(64)
fn check_node_update(@builtin(global_invocation_id) gid: vec3<u32>) {
    let check = gid.x;
    if check >= params.num_checks {
        return;
    }

    let start = row_ptr[check];
    let end = row_ptr[check + 1u];

    // Compute total sign and two smallest magnitudes.
    var total_sign: i32 = 1;
    var min1: f32 = 1e30;
    var min2: f32 = 1e30;
    var min1_idx: u32 = start;

    for (var idx = start; idx < end; idx++) {
        let msg = v2c[idx];
        if msg < 0.0 {
            total_sign = -total_sign;
        }
        let a = abs(msg);
        if a < min1 {
            min2 = min1;
            min1 = a;
            min1_idx = idx;
        } else if a < min2 {
            min2 = a;
        }
    }

    // Write outgoing c2v messages.
    for (var idx = start; idx < end; idx++) {
        let msg = v2c[idx];
        var sign: f32;
        if msg < 0.0 {
            sign = f32(-total_sign);
        } else {
            sign = f32(total_sign);
        }
        var min_val: f32;
        if idx == min1_idx {
            min_val = min2;
        } else {
            min_val = min1;
        }
        c2v[idx] = sign * min_val * params.alpha;
    }
}

// Variable node update: one thread per variable node.
@compute @workgroup_size(64)
fn variable_node_update(@builtin(global_invocation_id) gid: vec3<u32>) {
    let var_id = gid.x;
    if var_id >= params.num_vars {
        return;
    }

    // Sum all incoming c2v messages for this variable.
    // Since we store edges by check (CSR rows), we need to scan all edges.
    // This is O(E) per variable — not ideal, but correct.
    // A production implementation would precompute a column index.
    var total: f32 = channel_llr[var_id];
    for (var idx = 0u; idx < params.num_edges; idx++) {
        if col_idx[idx] == var_id {
            total += c2v[idx];
        }
    }

    beliefs[var_id] = total;

    // Update v2c: for each edge to this variable, v2c = total - c2v.
    for (var idx = 0u; idx < params.num_edges; idx++) {
        if col_idx[idx] == var_id {
            v2c[idx] = total - c2v[idx];
        }
    }
}

// Hard decisions: one thread per 32 variables, packs bits into u32.
@compute @workgroup_size(64)
fn hard_decision(@builtin(global_invocation_id) gid: vec3<u32>) {
    let word_idx = gid.x;
    let base = word_idx * 32u;
    if base >= params.num_vars {
        return;
    }

    var word: u32 = 0u;
    let limit = min(base + 32u, params.num_vars);
    for (var i = base; i < limit; i++) {
        if beliefs[i] < 0.0 {
            word |= 1u << (i - base);
        }
    }
    decoded[word_idx] = word;
}
