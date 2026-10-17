//! Benchmark: CPU vs GPU Viterbi K=7 decoder.
//!
//! Encodes random data with the convolutional encoder, then decodes
//! on both CPU and GPU, verifying correctness and comparing timing.

use std::time::Instant;

fn main() {
    for &frame_bits in &[64, 256, 1024, 4096, 8192] {
        // Generate pseudo-random data.
        let data: Vec<bool> =
            (0..frame_bits).map(|i| ((i * 7 + 13) * 31 + i * i) % 5 < 2).collect();

        let llrs: Vec<(f32, f32)> = twmodem::psk::viterbi::encode(&data)
            .into_iter()
            .map(|(a, b)| (if a { -1.0 } else { 1.0 }, if b { -1.0 } else { 1.0 }))
            .collect();

        // CPU decode.
        let iterations = 100.max(50000 / frame_bits);
        let cpu_start = Instant::now();
        let mut cpu_decoded = Vec::new();
        for _ in 0..iterations {
            let mut dec = twmodem::psk::viterbi::ViterbiDecoder::new();
            cpu_decoded = dec.decode(&llrs);
        }
        let cpu_elapsed = cpu_start.elapsed();
        let cpu_us = cpu_elapsed.as_micros() as f64 / iterations as f64;

        // Verify CPU.
        let cpu_ok = cpu_decoded.len() >= data.len() && cpu_decoded[..data.len()] == data[..];

        // GPU decode.
        let gpu = match twgpu::viterbi::GpuViterbi::new() {
            Some(g) => g,
            None => {
                println!(
                    "{}",
                    serde_json::json!({
                        "frame_bits": frame_bits,
                        "error": "no GPU available"
                    })
                );
                continue;
            }
        };

        // Warm up GPU pipeline.
        let _ = gpu.decode(&llrs);

        let gpu_start = Instant::now();
        let mut gpu_decoded = Vec::new();
        for _ in 0..iterations {
            gpu_decoded = gpu.decode(&llrs);
        }
        let gpu_elapsed = gpu_start.elapsed();
        let gpu_us = gpu_elapsed.as_micros() as f64 / iterations as f64;

        // Verify GPU.
        let gpu_ok = gpu_decoded.len() >= data.len() && gpu_decoded[..data.len()] == data[..];

        let speedup = cpu_us / gpu_us;

        let result = serde_json::json!({
            "frame_bits": frame_bits,
            "trellis_steps": llrs.len(),
            "iterations": iterations,
            "cpu_us": format!("{:.1}", cpu_us),
            "gpu_us": format!("{:.1}", gpu_us),
            "speedup": format!("{:.2}x", speedup),
            "cpu_correct": cpu_ok,
            "gpu_correct": gpu_ok,
        });
        println!("{}", serde_json::to_string(&result).unwrap());
    }
}
