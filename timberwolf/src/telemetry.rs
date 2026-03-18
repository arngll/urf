#![allow(dead_code)]
//! L1 ambient state telemetry.
//!
//! Tracks PHY-level operational statistics for remote diagnostics
//! and adaptive protocol decisions.

use std::collections::HashMap;
use std::time::Instant;

/// Framing type identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FramingType {
    Hdlc,
    Fx25,
    Il2p,
    Ieee802154,
}

/// Per-channel telemetry state.
pub struct ChannelTelemetry {
    pub frames_decoded: HashMap<FramingType, u64>,
    pub frames_failed: HashMap<FramingType, u64>,
    pub rs_corrections_total: u64,
    last_frame_time: Option<Instant>,
    inter_frame_sum_ms: f64,
    inter_frame_count: u64,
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
            collisions: 0,
        }
    }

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

    pub fn record_failure(&mut self, framing: FramingType) {
        *self.frames_failed.entry(framing).or_insert(0) += 1;
    }
}

impl Default for ChannelTelemetry {
    fn default() -> Self {
        Self::new()
    }
}
