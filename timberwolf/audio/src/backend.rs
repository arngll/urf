//! Audio backend abstraction.
//!
//! The audio engine is parameterized on an audio backend, not hardcoded
//! to cpal. This enables:
//! - `CpalBackend` for real hardware
//! - `LoopbackBackend` for testing (TX output → RX input in memory)
//! - Future backends (SDR, network audio, etc.)

use std::time::Duration;

use ringbuf::traits::{Consumer, Producer, Split};

/// Audio stream configuration.
#[derive(Debug, Clone)]
pub struct StreamConfig {
    pub sample_rate: u32,
    pub channels: u16,
}

/// A producer of audio samples (input/RX side).
pub trait AudioInput: Send + 'static {
    /// Read samples into the buffer. Returns the number of samples written.
    /// Non-blocking: returns 0 if no samples are available.
    fn read(&mut self, buf: &mut [f32]) -> usize;
}

/// A consumer of audio samples (output/TX side).
pub trait AudioOutput: Send + 'static {
    /// Write samples from the buffer. Returns the number of samples consumed.
    /// Non-blocking: returns 0 if the buffer is full.
    fn write(&mut self, buf: &[f32]) -> usize;

    /// How long the samples already written take to finish playing.
    fn unplayed(&self) -> Duration;
}

/// Factory for creating audio input/output pairs.
pub trait AudioBackend: Send + Sync + 'static {
    /// Open an audio input stream.
    fn open_input(
        &self,
        device: &str,
        config: &StreamConfig,
    ) -> Result<Box<dyn AudioInput>, BackendError>;

    /// Open an audio output stream.
    fn open_output(
        &self,
        device: &str,
        config: &StreamConfig,
    ) -> Result<Box<dyn AudioOutput>, BackendError>;

    /// List available audio devices.
    fn list_devices(&self) -> Vec<DeviceInfo>;
}

/// Information about an available audio device.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub is_input: bool,
    pub is_output: bool,
}

/// Audio backend errors.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("device not found: {0}")]
    DeviceNotFound(String),
    #[error("unsupported configuration: {0}")]
    UnsupportedConfig(String),
    #[error("backend error: {0}")]
    Other(String),
}

// ---------------------------------------------------------------------------
// Loopback backend for testing
// ---------------------------------------------------------------------------

/// In-memory loopback: TX output feeds directly into RX input.
///
/// No sound card needed. The loopback has a fixed-size ring buffer
/// between the TX and RX sides. This enables full end-to-end testing
/// of the audio engine without hardware.
pub struct LoopbackBackend {
    _buffer_size: usize,
}

impl LoopbackBackend {
    pub fn new(buffer_size: usize) -> Self {
        Self {
            _buffer_size: buffer_size,
        }
    }
}

impl AudioBackend for LoopbackBackend {
    fn open_input(
        &self,
        _device: &str,
        _config: &StreamConfig,
    ) -> Result<Box<dyn AudioInput>, BackendError> {
        // The input side will be connected to an output via a shared buffer.
        // For now, return a placeholder that reads silence.
        Ok(Box::new(SilenceInput))
    }

    fn open_output(
        &self,
        _device: &str,
        _config: &StreamConfig,
    ) -> Result<Box<dyn AudioOutput>, BackendError> {
        Ok(Box::new(NullOutput))
    }

    fn list_devices(&self) -> Vec<DeviceInfo> {
        vec![DeviceInfo {
            id: "loopback".into(),
            name: "Loopback (test)".into(),
            is_input: true,
            is_output: true,
        }]
    }
}

/// A loopback pair: TX writes to a shared ring buffer, RX reads from it.
pub fn loopback_pair(buffer_size: usize) -> (LoopbackOutput, LoopbackInput) {
    let buf = ringbuf::HeapRb::<f32>::new(buffer_size);
    let (prod, cons) = buf.split();
    (LoopbackOutput { prod }, LoopbackInput { cons })
}

/// TX side of a loopback pair.
///
/// It plays what it is given at once: the input can read it as soon as
/// it is written.
pub struct LoopbackOutput {
    prod: ringbuf::HeapProd<f32>,
}

impl AudioOutput for LoopbackOutput {
    fn write(&mut self, buf: &[f32]) -> usize {
        self.prod.push_slice(buf)
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

/// RX side of a loopback pair.
pub struct LoopbackInput {
    cons: ringbuf::HeapCons<f32>,
}

impl AudioInput for LoopbackInput {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        self.cons.pop_slice(buf)
    }
}

/// Placeholder input that produces silence.
struct SilenceInput;

impl AudioInput for SilenceInput {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        buf.fill(0.0);
        buf.len()
    }
}

/// Placeholder output that discards samples.
struct NullOutput;

impl AudioOutput for NullOutput {
    fn write(&mut self, buf: &[f32]) -> usize {
        buf.len()
    }

    fn unplayed(&self) -> Duration {
        Duration::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_round_trip() {
        let (mut tx, mut rx) = loopback_pair(1024);

        let sent = [1.0f32, 2.0, 3.0, 4.0, 5.0];
        let written = tx.write(&sent);
        assert_eq!(written, 5);

        let mut received = [0.0f32; 5];
        let read = rx.read(&mut received);
        assert_eq!(read, 5);
        assert_eq!(received, sent);
    }

    #[test]
    fn loopback_empty_read() {
        let (_tx, mut rx) = loopback_pair(1024);
        let mut buf = [0.0f32; 10];
        let read = rx.read(&mut buf);
        assert_eq!(read, 0);
    }

    #[test]
    fn loopback_full_write() {
        let (mut tx, _rx) = loopback_pair(4);
        let data = [1.0f32; 10];
        let written = tx.write(&data);
        assert_eq!(written, 4); // buffer capacity
    }

    #[test]
    fn a_loopback_plays_what_it_is_given_at_once() {
        let (mut tx, _rx) = loopback_pair(16);
        tx.write(&[1.0; 8]);
        assert_eq!(tx.unplayed(), Duration::ZERO);
    }
}
