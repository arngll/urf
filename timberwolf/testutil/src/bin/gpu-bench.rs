//! Benchmark GPU correlator vs CPU (pulp) on real audio.
//!
//! Processes WA8LMF Track 3 through both paths and compares timing.

use std::env;
use std::path::Path;
use std::time::Instant;

use hound::WavReader;
use twmodem::afsk::Afsk1200Demod;

const CHUNK_SIZE: usize = 131072; // 128K samples (~2.7s at 48kHz)

fn read_wav_mono(path: &Path) -> (Vec<f32>, f32) {
    let reader = WavReader::open(path).expect("open wav");
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let samples: Vec<f32> = reader
        .into_samples::<i16>()
        .enumerate()
        .filter_map(|(i, s)| {
            if i % channels == 0 {
                Some(s.unwrap() as f32 / 32768.0)
            } else {
                None
            }
        })
        .collect();
    (samples, spec.sample_rate as f32)
}

/// CPU correlator-only benchmark (same work as the GPU shader).
fn bench_cpu_correlator(samples: &[f32], sample_rate: f32) -> (f64, usize) {
    use std::f32::consts::PI;

    let baud_rate = 1200.0_f32;
    let window_len = (sample_rate / baud_rate) as usize;

    let mark_cos: Vec<f32> = (0..window_len)
        .map(|i| (2.0 * PI * 1200.0 * i as f32 / sample_rate).cos())
        .collect();
    let mark_sin: Vec<f32> = (0..window_len)
        .map(|i| (2.0 * PI * 1200.0 * i as f32 / sample_rate).sin())
        .collect();
    let space_cos: Vec<f32> = (0..window_len)
        .map(|i| (2.0 * PI * 2200.0 * i as f32 / sample_rate).cos())
        .collect();
    let space_sin: Vec<f32> = (0..window_len)
        .map(|i| (2.0 * PI * 2200.0 * i as f32 / sample_rate).sin())
        .collect();

    // Circular buffer + 4 dot products per sample, same as the GPU does.
    let mut buf = vec![0.0f32; window_len];
    let mut pos = 0usize;
    let start = Instant::now();
    let mut count = 0usize;

    for &sample in samples {
        buf[pos] = sample;
        pos = (pos + 1) % window_len;

        let (tail, head) = buf.split_at(pos);
        let h = head.len();

        let mark_i: f32 = head
            .iter()
            .zip(&mark_cos[..h])
            .map(|(a, b)| a * b)
            .sum::<f32>()
            + tail
                .iter()
                .zip(&mark_cos[h..])
                .map(|(a, b)| a * b)
                .sum::<f32>();
        let mark_q: f32 = head
            .iter()
            .zip(&mark_sin[..h])
            .map(|(a, b)| a * b)
            .sum::<f32>()
            + tail
                .iter()
                .zip(&mark_sin[h..])
                .map(|(a, b)| a * b)
                .sum::<f32>();
        let space_i: f32 = head
            .iter()
            .zip(&space_cos[..h])
            .map(|(a, b)| a * b)
            .sum::<f32>()
            + tail
                .iter()
                .zip(&space_cos[h..])
                .map(|(a, b)| a * b)
                .sum::<f32>();
        let space_q: f32 = head
            .iter()
            .zip(&space_sin[..h])
            .map(|(a, b)| a * b)
            .sum::<f32>()
            + tail
                .iter()
                .zip(&space_sin[h..])
                .map(|(a, b)| a * b)
                .sum::<f32>();

        let _ = mark_i * mark_i + mark_q * mark_q - space_i * space_i - space_q * space_q;
        count += 1;
    }

    (start.elapsed().as_secs_f64(), count)
}

/// Full demod pipeline benchmark (for reference).
fn bench_cpu_full(samples: &[f32], sample_rate: f32) -> (f64, usize) {
    let mut demod = Afsk1200Demod::new(sample_rate);
    let start = Instant::now();
    let bits = demod.process(samples);
    (start.elapsed().as_secs_f64(), bits.len())
}

fn bench_gpu(samples: &[f32], sample_rate: f32) -> (f64, usize) {
    use std::f32::consts::PI;

    let baud_rate = 1200.0_f32;
    let window_len = (sample_rate / baud_rate) as usize;

    // Build coefficient arrays (same as Correlator::new).
    let mark_cos: Vec<f32> = (0..window_len)
        .map(|i| (2.0 * PI * 1200.0 * i as f32 / sample_rate).cos())
        .collect();
    let mark_sin: Vec<f32> = (0..window_len)
        .map(|i| (2.0 * PI * 1200.0 * i as f32 / sample_rate).sin())
        .collect();
    let space_cos: Vec<f32> = (0..window_len)
        .map(|i| (2.0 * PI * 2200.0 * i as f32 / sample_rate).cos())
        .collect();
    let space_sin: Vec<f32> = (0..window_len)
        .map(|i| (2.0 * PI * 2200.0 * i as f32 / sample_rate).sin())
        .collect();

    let gpu = match twgpu::GpuCorrelator::new(&mark_cos, &mark_sin, &space_cos, &space_sin) {
        Some(g) => g,
        None => {
            eprintln!("No GPU available");
            return (0.0, 0);
        }
    };

    // Process in chunks, maintaining the overlap for the sliding window.
    let prefix = window_len - 1;
    let start = Instant::now();
    let mut total_outputs = 0usize;

    // First chunk needs zero-padding for the prefix.
    let mut padded = vec![0.0f32; prefix];
    padded.extend_from_slice(&samples[..CHUNK_SIZE.min(samples.len())]);
    let out = gpu.process(&padded);
    total_outputs += out.len();

    // Subsequent chunks use the tail of the previous chunk as prefix.
    let mut offset = CHUNK_SIZE;
    while offset < samples.len() {
        let chunk_end = (offset + CHUNK_SIZE).min(samples.len());
        let start_with_prefix = if offset >= prefix { offset - prefix } else { 0 };
        let chunk = &samples[start_with_prefix..chunk_end];
        if chunk.len() > prefix {
            let out = gpu.process(chunk);
            total_outputs += out.len();
        }
        offset += CHUNK_SIZE;
    }

    (start.elapsed().as_secs_f64(), total_outputs)
}

fn main() {
    let path_str = env::args().nth(1).expect("usage: gpu-bench <wav-file>");
    let (samples, sr) = read_wav_mono(Path::new(&path_str));

    let duration = samples.len() as f64 / sr as f64;
    println!(
        "Audio: {:.1}s at {} Hz ({} samples)",
        duration,
        sr,
        samples.len()
    );

    // Warm up GPU.
    let _ = bench_gpu(&samples[..1000.min(samples.len())], sr);

    // CPU correlator-only (3 runs).
    let mut cpu_corr_times = Vec::new();
    for _ in 0..3 {
        let (t, _) = bench_cpu_correlator(&samples, sr);
        cpu_corr_times.push(t);
    }
    let cpu_corr_avg = cpu_corr_times.iter().sum::<f64>() / cpu_corr_times.len() as f64;

    // CPU full pipeline (3 runs).
    let mut cpu_full_times = Vec::new();
    for _ in 0..3 {
        let (t, _) = bench_cpu_full(&samples, sr);
        cpu_full_times.push(t);
    }
    let cpu_full_avg = cpu_full_times.iter().sum::<f64>() / cpu_full_times.len() as f64;

    // GPU (3 runs).
    let mut gpu_times = Vec::new();
    for _ in 0..3 {
        let (t, _) = bench_gpu(&samples, sr);
        gpu_times.push(t);
    }
    let gpu_avg = gpu_times.iter().sum::<f64>() / gpu_times.len() as f64;

    let result = serde_json::json!({
        "audio_secs": duration,
        "samples": samples.len(),
        "cpu_correlator_ms": cpu_corr_avg * 1000.0,
        "cpu_full_pipeline_ms": cpu_full_avg * 1000.0,
        "gpu_correlator_ms": gpu_avg * 1000.0,
        "gpu_vs_cpu_correlator": cpu_corr_avg / gpu_avg,
        "gpu_vs_cpu_full": cpu_full_avg / gpu_avg,
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}
