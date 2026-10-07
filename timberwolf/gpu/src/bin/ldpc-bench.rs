//! Benchmark: CPU vs GPU LDPC belief propagation decoder.

use std::time::Instant;

use labrador_ldpc::LDPCCode;
use twmodem::fec::ldpc_bp::{BpDecoder, ParityCheckMatrix};

fn main() {
    for &(code, name) in &[
        (LDPCCode::TC128, "TC128"),
        (LDPCCode::TC256, "TC256"),
        (LDPCCode::TC512, "TC512"),
        (LDPCCode::TM2048, "TM2048"),
    ] {
        let k_bytes = code.k() / 8;
        let data: Vec<u8> = (0..k_bytes).map(|i| (i * 17 + 5) as u8).collect();

        let mut codeword = vec![0u8; code.n() / 8];
        code.copy_encode(&data, &mut codeword);

        // Add some errors.
        codeword[0] ^= 0x55;
        if codeword.len() > 10 {
            codeword[10] ^= 0x03;
        }

        // Convert to LLR.
        let llr: Vec<f32> = (0..code.n())
            .map(|i| {
                let byte = codeword[i / 8];
                let bit = (byte >> (7 - i % 8)) & 1;
                if bit == 0 { 1.0 } else { -1.0 }
            })
            .collect();

        let max_iter = 50;
        let iterations = 200.max(10000 / code.n());

        // CPU BP decode.
        let cpu_start = Instant::now();
        let mut cpu_ok = true;
        for _ in 0..iterations {
            let mut dec = BpDecoder::new(code);
            let decoded = dec.decode(&llr, max_iter).expect("one LLR a variable");
            let decoded_bytes: Vec<u8> = (0..k_bytes)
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
            if decoded_bytes != data {
                cpu_ok = false;
            }
        }
        let cpu_us = cpu_start.elapsed().as_micros() as f64 / iterations as f64;

        // GPU BP decode.
        let h = ParityCheckMatrix::from_code(code);
        let gpu = match twgpu::ldpc::GpuLdpcDecoder::new(&h) {
            Some(g) => g,
            None => {
                println!(
                    "{}",
                    serde_json::json!({
                        "code": name,
                        "error": "no GPU available"
                    })
                );
                continue;
            }
        };

        // Warm up.
        let _ = gpu.decode(&llr, max_iter);

        let gpu_start = Instant::now();
        let mut gpu_ok = true;
        for _ in 0..iterations {
            let decoded = gpu.decode(&llr, max_iter);
            let decoded_bytes: Vec<u8> = (0..k_bytes)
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
            if decoded_bytes != data {
                gpu_ok = false;
            }
        }
        let gpu_us = gpu_start.elapsed().as_micros() as f64 / iterations as f64;

        let speedup = cpu_us / gpu_us;

        let result = serde_json::json!({
            "code": name,
            "n": code.n(),
            "k": code.k(),
            "iterations": iterations,
            "bp_iterations": max_iter,
            "cpu_us": format!("{:.1}", cpu_us),
            "gpu_us": format!("{:.1}", gpu_us),
            "speedup": format!("{:.2}x", speedup),
            "cpu_correct": cpu_ok,
            "gpu_correct": gpu_ok,
        });
        println!("{}", serde_json::to_string(&result).unwrap());
    }
}
