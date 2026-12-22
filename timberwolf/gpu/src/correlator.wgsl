// AFSK correlator.
//
// For each input sample, this computes the dot products of the sliding
// window with the mark_cos, mark_sin, space_cos and space_sin coefficients,
// and outputs the discriminator value (mark_mag - space_mag).

struct Params {
    window_len: u32,
    num_samples: u32,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> samples: array<f32>;
@group(0) @binding(2) var<storage, read> mark_cos: array<f32>;
@group(0) @binding(3) var<storage, read> mark_sin: array<f32>;
@group(0) @binding(4) var<storage, read> space_cos: array<f32>;
@group(0) @binding(5) var<storage, read> space_sin: array<f32>;
@group(0) @binding(6) var<storage, read_write> output: array<f32>;

@compute @workgroup_size(64)
fn correlate(@builtin(global_invocation_id) id: vec3<u32>) {
    let sample_idx = id.x;
    if sample_idx >= params.num_samples {
        return;
    }

    let wlen = params.window_len;

    var mi: f32 = 0.0;
    var mq: f32 = 0.0;
    var si: f32 = 0.0;
    var sq: f32 = 0.0;

    // The input buffer begins with window_len - 1 samples of prefix, so
    // sample_idx is the index of the oldest sample in this output's window,
    // and sample_idx + k is the k-th after it.
    for (var k: u32 = 0u; k < wlen; k = k + 1u) {
        let s = samples[sample_idx + k];
        mi += s * mark_cos[k];
        mq += s * mark_sin[k];
        si += s * space_cos[k];
        sq += s * space_sin[k];
    }

    let mark_mag = mi * mi + mq * mq;
    let space_mag = si * si + sq * sq;

    output[sample_idx] = mark_mag - space_mag;
}
