//! L1 ambient state telemetry.
//!
//! Tracks PHY-level operational statistics for remote diagnostics
//! and adaptive protocol decisions.

use std::collections::HashMap;
use std::time::Instant;

/// Framing type identifier for telemetry counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FramingType {
    Hdlc,
    Fx25,
    Il2p,
    Ieee802154,
}

/// Per-channel telemetry state.
pub struct ChannelTelemetry {
    /// Frame decode successes by framing type.
    pub frames_decoded: HashMap<FramingType, u64>,
    /// Frame decode failures by framing type.
    pub frames_failed: HashMap<FramingType, u64>,
    /// Total RS corrections applied (FX.25/IL2P).
    pub rs_corrections_total: u64,
    /// Last frame arrival time (for inter-frame timing).
    last_frame_time: Option<Instant>,
    /// Running sum and count for inter-frame interval (ms).
    inter_frame_sum_ms: f64,
    inter_frame_count: u64,
    /// Signal level: running sum of squared magnitudes.
    signal_sum_sq: f64,
    signal_count: u64,
    /// Noise floor: signal level measured between frames.
    noise_sum_sq: f64,
    noise_count: u64,
    /// Channel occupancy: fraction of time with signal present.
    occupied_samples: u64,
    total_samples: u64,
    /// Detected collisions.
    pub collisions: u64,
}

impl ChannelTelemetry {
    pub fn new() -> Self {
        Self {
            frames_decoded: HashMap::new(),
            frames_failed: HashMap::new(),
            rs_corrections_total: 0,
            last_frame_time: None,
            inter_frame_sum_ms: 0.0,
            inter_frame_count: 0,
            signal_sum_sq: 0.0,
            signal_count: 0,
            noise_sum_sq: 0.0,
            noise_count: 0,
            occupied_samples: 0,
            total_samples: 0,
            collisions: 0,
        }
    }

    /// Record a successfully decoded frame.
    pub fn record_frame(&mut self, framing: FramingType, rs_corrections: usize) {
        *self.frames_decoded.entry(framing).or_insert(0) += 1;
        self.rs_corrections_total += rs_corrections as u64;

        let now = Instant::now();
        if let Some(last) = self.last_frame_time {
            let interval = now.duration_since(last).as_secs_f64() * 1000.0;
            self.inter_frame_sum_ms += interval;
            self.inter_frame_count += 1;
        }
        self.last_frame_time = Some(now);
    }

    /// Record a failed frame decode attempt.
    pub fn record_failure(&mut self, framing: FramingType) {
        *self.frames_failed.entry(framing).or_insert(0) += 1;
    }

    /// Record signal level from a chunk of samples.
    pub fn record_signal_level(&mut self, samples: &[f32]) {
        for &s in samples {
            self.signal_sum_sq += (s * s) as f64;
        }
        self.signal_count += samples.len() as u64;
    }

    /// Record noise floor measurement (during silence).
    pub fn record_noise_floor(&mut self, samples: &[f32]) {
        for &s in samples {
            self.noise_sum_sq += (s * s) as f64;
        }
        self.noise_count += samples.len() as u64;
    }

    /// Record channel occupancy samples.
    pub fn record_occupancy(&mut self, total: u64, occupied: u64) {
        self.total_samples += total;
        self.occupied_samples += occupied;
    }

    /// Get the average signal RMS level.
    pub fn signal_rms(&self) -> f64 {
        if self.signal_count == 0 {
            return 0.0;
        }
        (self.signal_sum_sq / self.signal_count as f64).sqrt()
    }

    /// Get the average noise floor RMS.
    pub fn noise_rms(&self) -> f64 {
        if self.noise_count == 0 {
            return 0.0;
        }
        (self.noise_sum_sq / self.noise_count as f64).sqrt()
    }

    /// Get the channel occupancy fraction (0.0 to 1.0).
    pub fn occupancy(&self) -> f64 {
        if self.total_samples == 0 {
            return 0.0;
        }
        self.occupied_samples as f64 / self.total_samples as f64
    }

    /// Get the mean inter-frame interval in milliseconds.
    pub fn mean_inter_frame_ms(&self) -> f64 {
        if self.inter_frame_count == 0 {
            return 0.0;
        }
        self.inter_frame_sum_ms / self.inter_frame_count as f64
    }

    /// Snapshot the current telemetry as a serializable struct.
    pub fn snapshot(&self) -> TelemetrySnapshot {
        TelemetrySnapshot {
            frames_decoded: self.frames_decoded.clone(),
            frames_failed: self.frames_failed.clone(),
            rs_corrections_total: self.rs_corrections_total,
            signal_rms: self.signal_rms(),
            noise_rms: self.noise_rms(),
            occupancy: self.occupancy(),
            mean_inter_frame_ms: self.mean_inter_frame_ms(),
            collisions: self.collisions,
        }
    }
}

impl Default for ChannelTelemetry {
    fn default() -> Self {
        Self::new()
    }
}

/// Serializable snapshot of telemetry state.
#[derive(Debug, Clone)]
pub struct TelemetrySnapshot {
    pub frames_decoded: HashMap<FramingType, u64>,
    pub frames_failed: HashMap<FramingType, u64>,
    pub rs_corrections_total: u64,
    pub signal_rms: f64,
    pub noise_rms: f64,
    pub occupancy: f64,
    pub mean_inter_frame_ms: f64,
    pub collisions: u64,
}
