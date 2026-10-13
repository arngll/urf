//! Telemetry locking benchmark.
//!
//! Compares per-chunk locking (current daemon pattern) vs batched
//! telemetry updates under simulated multi-thread contention.
//!
//! The daemon's processing thread holds a Mutex<ChannelTelemetry> that
//! is also read by the gRPC service thread.  This benchmark measures:
//!
//! 1. Lock acquisition time under contention (N reader threads).
//! 2. Per-chunk update: lock → update signal metrics → unlock.
//! 3. Per-frame update: lock → record_frame → unlock.
//! 4. Batched variant: accumulate locally, lock every N chunks.
//!
//! Run with:  cargo bench -p testutil --bench telemetry

use std::collections::HashMap;
use std::hint::black_box;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use criterion::{Criterion, criterion_group, criterion_main};

// ---------- Minimal telemetry state (mirrors daemon's ChannelTelemetry) ----------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FrameKey {
    framing: u8,
    modulation: u8,
}

#[derive(Clone, Copy, Default)]
struct FrameCount {
    decoded: u64,
    _failed: u64,
}

struct TelemetryState {
    frame_counts: HashMap<FrameKey, FrameCount>,
    rs_corrections_total: u64,
    signal_rms: f64,
    noise_rms: f64,
    occupancy: f64,
    _collisions: u64,
    last_frame_ns: i64,
    inter_frame_buf: Vec<i64>,
    inter_frame_pos: usize,
}

impl TelemetryState {
    fn new() -> Self {
        Self {
            frame_counts: HashMap::new(),
            rs_corrections_total: 0,
            signal_rms: 0.0,
            noise_rms: 0.0,
            occupancy: 0.0,
            _collisions: 0,
            last_frame_ns: 0,
            inter_frame_buf: Vec::with_capacity(256),
            inter_frame_pos: 0,
        }
    }

    fn update_signal(&mut self, rms: f64, noise: f64, occ: f64) {
        self.signal_rms = rms;
        self.noise_rms = noise;
        self.occupancy = occ;
    }

    fn record_frame(&mut self, framing: u8, modulation: u8, rs: u64, timestamp_ns: i64) {
        let key = FrameKey {
            framing,
            modulation,
        };
        self.frame_counts.entry(key).or_default().decoded += 1;
        self.rs_corrections_total += rs;

        if self.last_frame_ns > 0 {
            let interval = timestamp_ns - self.last_frame_ns;
            if self.inter_frame_buf.len() < self.inter_frame_buf.capacity() {
                self.inter_frame_buf.push(interval);
            } else {
                self.inter_frame_buf[self.inter_frame_pos] = interval;
            }
            self.inter_frame_pos = (self.inter_frame_pos + 1) % 256;
        }
        self.last_frame_ns = timestamp_ns;
    }

    fn snr_db(&self) -> f64 {
        if self.signal_rms > 0.0 && self.noise_rms > 0.0 {
            20.0 * (self.signal_rms / self.noise_rms).log10()
        } else {
            0.0
        }
    }
}

/// Local accumulator for batched updates.
struct LocalAccumulator {
    signal_rms: f64,
    noise_rms: f64,
    occupancy: f64,
    frames: Vec<(u8, u8, u64, i64)>,
}

impl LocalAccumulator {
    fn new() -> Self {
        Self {
            signal_rms: 0.0,
            noise_rms: 0.0,
            occupancy: 0.0,
            frames: Vec::with_capacity(16),
        }
    }

    fn update_signal(&mut self, rms: f64, noise: f64, occ: f64) {
        self.signal_rms = rms;
        self.noise_rms = noise;
        self.occupancy = occ;
    }

    fn record_frame(&mut self, framing: u8, modulation: u8, rs: u64, ts: i64) {
        self.frames.push((framing, modulation, rs, ts));
    }

    fn flush(&mut self, state: &mut TelemetryState) {
        state.update_signal(self.signal_rms, self.noise_rms, self.occupancy);
        for &(f, m, rs, ts) in &self.frames {
            state.record_frame(f, m, rs, ts);
        }
        self.frames.clear();
    }
}

// ---------- Benchmarks ----------

/// Spawn N reader threads that poll the telemetry state.
fn spawn_readers(
    state: &Arc<Mutex<TelemetryState>>,
    n: usize,
    stop: &Arc<std::sync::atomic::AtomicBool>,
) -> Vec<std::thread::JoinHandle<u64>> {
    (0..n)
        .map(|_| {
            let s = Arc::clone(state);
            let stop = Arc::clone(stop);
            std::thread::spawn(move || {
                let mut reads = 0u64;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let t = s.lock().unwrap();
                    black_box(t.snr_db());
                    black_box(t.occupancy);
                    drop(t);
                    reads += 1;
                    std::thread::yield_now();
                }
                reads
            })
        })
        .collect()
}

fn bench_per_chunk_lock(c: &mut Criterion) {
    let mut group = c.benchmark_group("telemetry/per_chunk_lock");

    // No contention: single writer, no readers.
    group.bench_function("0_readers", |b| {
        let state = Arc::new(Mutex::new(TelemetryState::new()));
        let start = Instant::now();
        b.iter(|| {
            let ts = start.elapsed().as_nanos() as i64;
            // Simulate one chunk: signal update + occasional frame.
            let mut t = state.lock().unwrap();
            t.update_signal(0.5, 0.01, 0.3);
            if ts % 100 < 3 {
                t.record_frame(0, 0, 0, ts);
            }
            black_box(t.snr_db());
        });
    });

    // With 1 reader (gRPC service thread).
    group.bench_function("1_reader", |b| {
        let state = Arc::new(Mutex::new(TelemetryState::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let readers = spawn_readers(&state, 1, &stop);
        let start = Instant::now();
        b.iter(|| {
            let ts = start.elapsed().as_nanos() as i64;
            let mut t = state.lock().unwrap();
            t.update_signal(0.5, 0.01, 0.3);
            if ts % 100 < 3 {
                t.record_frame(0, 0, 0, ts);
            }
            black_box(t.snr_db());
        });
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for r in readers {
            let _ = r.join();
        }
    });

    // With 4 readers (multiple gRPC clients).
    group.bench_function("4_readers", |b| {
        let state = Arc::new(Mutex::new(TelemetryState::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let readers = spawn_readers(&state, 4, &stop);
        let start = Instant::now();
        b.iter(|| {
            let ts = start.elapsed().as_nanos() as i64;
            let mut t = state.lock().unwrap();
            t.update_signal(0.5, 0.01, 0.3);
            if ts % 100 < 3 {
                t.record_frame(0, 0, 0, ts);
            }
            black_box(t.snr_db());
        });
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for r in readers {
            let _ = r.join();
        }
    });

    group.finish();
}

fn bench_batched_lock(c: &mut Criterion) {
    let mut group = c.benchmark_group("telemetry/batched_lock");

    // Batch every 4 chunks (recommended: ~85ms between locks at 48kHz/1024).
    for &batch_size in &[1, 4, 8, 16] {
        group.bench_function(format!("batch_{batch_size}_1reader"), |b| {
            let state = Arc::new(Mutex::new(TelemetryState::new()));
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let readers = spawn_readers(&state, 1, &stop);
            let start = Instant::now();
            let mut local = LocalAccumulator::new();
            let mut chunk_count = 0u64;

            b.iter(|| {
                let ts = start.elapsed().as_nanos() as i64;
                // Accumulate locally.
                local.update_signal(0.5, 0.01, 0.3);
                if ts % 100 < 3 {
                    local.record_frame(0, 0, 0, ts);
                }
                chunk_count += 1;

                // Flush to shared state every batch_size chunks.
                if chunk_count.is_multiple_of(batch_size) {
                    let mut t = state.lock().unwrap();
                    local.flush(&mut t);
                    black_box(t.snr_db());
                }
            });

            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            for r in readers {
                let _ = r.join();
            }
        });
    }

    group.finish();
}

criterion_group!(benches, bench_per_chunk_lock, bench_batched_lock);
criterion_main!(benches);
