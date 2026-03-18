//! AudioEngine: top-level orchestrator.
//!
//! Owns channels, manages frame delivery, and provides the API
//! consumed by the daemon.

use tokio::sync::broadcast;

use crate::backend::AudioBackend;
use crate::channel::{Channel, ChannelConfig, ReceivedFrame};

/// Engine configuration.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub channels: Vec<ChannelConfig>,
}

/// The audio engine. Owns all channels and manages frame delivery.
pub struct AudioEngine {
    channels: Vec<Channel>,
    frame_tx: broadcast::Sender<ReceivedFrame>,
}

impl AudioEngine {
    /// Create a new audio engine from config, using the given audio backend.
    pub fn new(config: EngineConfig, backend: &dyn AudioBackend) -> Result<Self, EngineError> {
        let (frame_tx, _) = broadcast::channel(256);

        let mut channels = Vec::new();
        for ch_config in &config.channels {
            let audio_in = backend
                .open_input(
                    &ch_config.id,
                    &crate::backend::StreamConfig {
                        sample_rate: ch_config.sample_rate,
                        channels: 1,
                    },
                )
                .map_err(|e| EngineError::Backend(e.to_string()))?;

            let audio_out = backend
                .open_output(
                    &ch_config.id,
                    &crate::backend::StreamConfig {
                        sample_rate: ch_config.sample_rate,
                        channels: 1,
                    },
                )
                .map_err(|e| EngineError::Backend(e.to_string()))?;

            channels.push(Channel::new(ch_config.clone(), audio_in, audio_out));
        }

        Ok(Self { channels, frame_tx })
    }

    /// Get a receiver for decoded frames from all channels.
    pub fn frame_receiver(&self) -> broadcast::Receiver<ReceivedFrame> {
        self.frame_tx.subscribe()
    }

    /// Run one processing cycle across all channels.
    ///
    /// In the real daemon, this runs in a loop on a dedicated thread.
    /// For testing, call it directly.
    pub fn process_once(&mut self) {
        for channel in &mut self.channels {
            let frames = channel.process_chunk();
            for frame in frames {
                let _ = self.frame_tx.send(frame);
            }
        }
    }

    /// Get telemetry snapshots for all channels.
    pub fn telemetry(&self) -> Vec<(String, crate::telemetry::TelemetrySnapshot)> {
        self.channels
            .iter()
            .map(|ch| (ch.id().to_string(), ch.telemetry_snapshot()))
            .collect()
    }
}

/// Engine errors.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("audio backend error: {0}")]
    Backend(String),
}
