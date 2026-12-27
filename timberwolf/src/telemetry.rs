//! Physical-layer telemetry for each channel.
//!
//! The statistics are for remote diagnostics and for protocol decisions
//! that adapt to the channel.  They are structured to map directly to the
//! `ChannelStats` proto message.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::collision::CollisionDetector;
use crate::config;

/// Key for per-(framing, modulation) frame counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameKey {
    pub framing: config::Framing,
    pub modulation: config::Modulation,
}

/// Decoded/failed counts for one (framing, modulation) pair.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameCount {
    pub decoded: u64,
    pub failed: u64,
}

/// Windowed inter-frame arrival time tracker.
///
/// Maintains a circular buffer of the most recent inter-frame intervals
/// and computes percentiles on demand.
struct InterFrameTracker {
    /// Recent intervals in nanoseconds.
    buf: Vec<i64>,
    /// Next write position in the circular buffer.
    pos: usize,
    /// Number of intervals recorded (may exceed buf capacity).
    total: u64,
    /// Time of the last frame.
    last: Option<Instant>,
}

impl InterFrameTracker {
    fn new(window: usize) -> Self {
        Self { buf: Vec::with_capacity(window), pos: 0, total: 0, last: None }
    }

    fn record(&mut self, now: Instant) {
        if let Some(last) = self.last {
            let interval_ns = now.duration_since(last).as_nanos() as i64;
            if self.buf.len() < self.buf.capacity() {
                self.buf.push(interval_ns);
            } else {
                self.buf[self.pos] = interval_ns;
            }
            self.pos = (self.pos + 1) % self.buf.capacity();
            self.total += 1;
        }
        self.last = Some(now);
    }

    /// Compute a percentile (0.0–1.0) over the current window.
    /// Returns 0 if no data.
    fn percentile(&self, p: f64) -> i64 {
        if self.buf.is_empty() {
            return 0;
        }
        let mut sorted = self.buf.clone();
        sorted.sort_unstable();
        let idx = ((p * (sorted.len() - 1) as f64).round()) as usize;
        sorted[idx.min(sorted.len() - 1)]
    }

    fn window_size(&self) -> u64 {
        self.buf.len() as u64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrival {
    pub collided: bool,
    pub since_last: Option<Duration>,
}

/// Per-channel telemetry state.
pub struct ChannelTelemetry {
    /// Frame counts per (framing, modulation) pair.
    pub frame_counts: HashMap<FrameKey, FrameCount>,
    /// Total RS symbol corrections across all framings.
    pub rs_corrections_total: u64,
    /// Signal RMS level (linear).
    pub signal_rms: f64,
    /// Noise floor RMS level (linear).
    pub noise_rms: f64,
    /// Channel duty cycle (0.0–1.0).
    pub occupancy: f64,
    /// Detected collisions.
    pub collisions: u64,
    /// When the daemon started.
    start_time: Instant,
    /// Windowed inter-frame timing.
    timing: InterFrameTracker,
    collision_detector: CollisionDetector,
    last_arrival_ns: Option<i64>,
}

/// Default window size for inter-frame timing (last 256 frames).
const TIMING_WINDOW: usize = 256;

const COLLISION_GAP_MS: u64 = 50;

impl ChannelTelemetry {
    pub fn new() -> Self {
        Self::since(Instant::now())
    }

    pub fn since(start_time: Instant) -> Self {
        Self {
            frame_counts: HashMap::new(),
            rs_corrections_total: 0,
            signal_rms: 0.0,
            noise_rms: 0.0,
            occupancy: 0.0,
            collisions: 0,
            start_time,
            timing: InterFrameTracker::new(TIMING_WINDOW),
            collision_detector: CollisionDetector::new(COLLISION_GAP_MS),
            last_arrival_ns: None,
        }
    }

    pub fn record_arrival(&mut self, timestamp_ns: i64, payload: &[u8]) -> Arrival {
        let collided = self.collision_detector.record_frame(timestamp_ns, payload);
        if collided {
            self.collisions += 1;
        }
        let since_last = self.last_arrival_ns.map(|last_ns| {
            Duration::from_nanos(u64::try_from(timestamp_ns - last_ns).unwrap_or(0))
        });
        self.last_arrival_ns = self.last_arrival_ns.max(Some(timestamp_ns));
        Arrival { collided, since_last }
    }

    /// Record a successfully decoded frame.
    pub fn record_frame(
        &mut self,
        framing: config::Framing,
        modulation: config::Modulation,
        rs_corrections: usize,
    ) {
        let key = FrameKey { framing, modulation };
        self.frame_counts.entry(key).or_default().decoded += 1;
        self.rs_corrections_total += rs_corrections as u64;
        self.timing.record(Instant::now());
    }

    /// Record a failed frame decode attempt.
    pub fn record_failure(&mut self, framing: config::Framing, modulation: config::Modulation) {
        let key = FrameKey { framing, modulation };
        self.frame_counts.entry(key).or_default().failed += 1;
    }

    /// Channel uptime in nanoseconds.
    pub fn uptime_ns(&self) -> i64 {
        self.start_time.elapsed().as_nanos() as i64
    }

    /// Inter-frame arrival time p50 in nanoseconds.
    pub fn inter_frame_p50_ns(&self) -> i64 {
        self.timing.percentile(0.50)
    }

    /// Inter-frame arrival time p95 in nanoseconds.
    pub fn inter_frame_p95_ns(&self) -> i64 {
        self.timing.percentile(0.95)
    }

    /// Inter-frame arrival time p99 in nanoseconds.
    pub fn inter_frame_p99_ns(&self) -> i64 {
        self.timing.percentile(0.99)
    }

    /// Number of frames in the timing window.
    pub fn inter_frame_window(&self) -> u64 {
        self.timing.window_size()
    }

    /// Estimated SNR in dB (signal_rms / noise_rms).
    pub fn snr_db(&self) -> f64 {
        if self.signal_rms > 0.0 && self.noise_rms > 0.0 {
            20.0 * (self.signal_rms / self.noise_rms).log10()
        } else {
            0.0
        }
    }
}

impl Default for ChannelTelemetry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_count_keyed_by_pair() {
        let mut t = ChannelTelemetry::new();
        t.record_frame(config::Framing::Hdlc, config::Modulation::Afsk1200, 0);
        t.record_frame(config::Framing::Hdlc, config::Modulation::Afsk1200, 0);
        t.record_frame(config::Framing::Hdlc, config::Modulation::G3ruh9600, 0);
        t.record_failure(config::Framing::Fx25, config::Modulation::Afsk1200);

        let hdlc_afsk = t.frame_counts[&FrameKey {
            framing: config::Framing::Hdlc,
            modulation: config::Modulation::Afsk1200,
        }];
        assert_eq!(hdlc_afsk.decoded, 2);
        assert_eq!(hdlc_afsk.failed, 0);

        let hdlc_g3ruh = t.frame_counts[&FrameKey {
            framing: config::Framing::Hdlc,
            modulation: config::Modulation::G3ruh9600,
        }];
        assert_eq!(hdlc_g3ruh.decoded, 1);

        let fx25_afsk = t.frame_counts[&FrameKey {
            framing: config::Framing::Fx25,
            modulation: config::Modulation::Afsk1200,
        }];
        assert_eq!(fx25_afsk.decoded, 0);
        assert_eq!(fx25_afsk.failed, 1);
    }

    #[test]
    fn rs_corrections_accumulate() {
        let mut t = ChannelTelemetry::new();
        t.record_frame(config::Framing::Fx25, config::Modulation::Afsk1200, 3);
        t.record_frame(config::Framing::Fx25, config::Modulation::Afsk1200, 5);
        assert_eq!(t.rs_corrections_total, 8);
    }

    #[test]
    fn a_frame_arrives_some_time_after_the_last_one_on_the_channel() {
        let mut t = ChannelTelemetry::new();
        let arrival = |collided, since_last| Arrival { collided, since_last };
        assert_eq!(t.record_arrival(0, b"first"), arrival(false, None));
        assert_eq!(
            t.record_arrival(100_000_000, b"second"),
            arrival(false, Some(Duration::from_millis(100)))
        );
        assert_eq!(
            t.record_arrival(110_000_000, b"third"),
            arrival(true, Some(Duration::from_millis(10)))
        );
        assert_eq!(t.collisions, 1);
    }

    #[test]
    fn a_frame_timed_before_one_already_recorded_arrives_with_it() {
        let mut t = ChannelTelemetry::new();
        t.record_arrival(100_000_000, b"first");
        assert_eq!(
            t.record_arrival(99_000_000, b"second"),
            Arrival { collided: true, since_last: Some(Duration::ZERO) }
        );
        assert_eq!(
            t.record_arrival(200_000_000, b"third"),
            Arrival { collided: false, since_last: Some(Duration::from_millis(100)) }
        );
    }

    #[test]
    fn a_frame_is_compared_with_the_latest_one_on_the_channel() {
        let mut t = ChannelTelemetry::new();
        t.record_arrival(100_000_000, b"first");
        t.record_arrival(40_000_000, b"second");
        assert_eq!(
            t.record_arrival(130_000_000, b"third"),
            Arrival { collided: true, since_last: Some(Duration::from_millis(30)) }
        );
    }

    #[test]
    fn collision_count_accumulates() {
        let mut t = ChannelTelemetry::new();
        t.record_arrival(0, b"a");
        t.record_arrival(1_000_000, b"b"); // collision
        t.record_arrival(100_000_000, b"c"); // no collision (99ms gap)
        t.record_arrival(101_000_000, b"d"); // collision (1ms gap)
        assert_eq!(t.collisions, 2);
    }

    #[test]
    fn percentile_empty() {
        let t = ChannelTelemetry::new();
        assert_eq!(t.inter_frame_p50_ns(), 0);
        assert_eq!(t.inter_frame_p95_ns(), 0);
        assert_eq!(t.inter_frame_p99_ns(), 0);
        assert_eq!(t.inter_frame_window(), 0);
    }

    #[test]
    fn percentiles_are_of_the_intervals_between_arrivals() {
        let mut t = ChannelTelemetry::new();
        let mut arrival_ns = 0;
        t.record_arrival(arrival_ns, b"frame");
        for interval_ms in (1..=101).rev() {
            arrival_ns += interval_ms * 1_000_000;
            t.record_arrival(arrival_ns, b"frame");
        }
        assert_eq!(t.inter_frame_p50_ns(), 51_000_000);
        assert_eq!(t.inter_frame_p95_ns(), 96_000_000);
        assert_eq!(t.inter_frame_p99_ns(), 100_000_000);
        assert_eq!(t.inter_frame_window(), 101);
    }

    #[test]
    fn snr_db_calculation() {
        let mut t = ChannelTelemetry::new();
        t.signal_rms = 1.0;
        t.noise_rms = 0.1;
        let snr = t.snr_db();
        // 20 * log10(10) = 20.0
        assert!((snr - 20.0).abs() < 0.01, "snr={}", snr);
    }

    #[test]
    fn uptime_advances() {
        let t = ChannelTelemetry::new();
        std::thread::sleep(std::time::Duration::from_millis(10));
        assert!(t.uptime_ns() > 0);
    }
}
