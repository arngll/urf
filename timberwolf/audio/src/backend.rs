//! The interface between timberwolf and the audio hardware.
//!
//! `AudioBackend` is a trait so that code using audio does not depend on
//! cpal. `CpalBackend` implements it for real hardware.

use std::time::Duration;

use ringbuf::traits::{Consumer, Producer, Split};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Channels {
    Mono,
    Stereo,
}

impl Channels {
    pub const fn count(self) -> u16 {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }

    pub fn narrow<'a>(
        self,
        to: Channels,
        samples: &'a [f32],
        first: &'a mut Vec<f32>,
    ) -> &'a [f32] {
        match (self, to) {
            (Self::Stereo, Self::Mono) => {
                first.clear();
                first.extend(samples.iter().step_by(2));
                first
            }
            (Self::Mono, _) | (Self::Stereo, Self::Stereo) => samples,
        }
    }

    pub fn interleave_mono(self, mono: Vec<f32>) -> Vec<f32> {
        match self {
            Self::Mono => mono,
            Self::Stereo => mono.into_iter().flat_map(|sample| [sample, 0.0]).collect(),
        }
    }
}

/// Audio stream configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamConfig {
    pub sample_rate: u32,
    pub channels: Channels,
}

/// A source of audio samples (the RX side).
pub trait AudioInput: Send + 'static {
    /// Reads samples into `buf` without blocking. Returns the number of
    /// samples read, which is 0 if none are available.
    fn read(&mut self, buf: &mut [f32]) -> usize;
}

/// A sink for audio samples (the TX side).
pub trait AudioOutput: Send + 'static {
    /// Writes samples from `buf` without blocking. Returns the number of
    /// samples accepted, which is 0 if the output's buffer is full.
    fn write(&mut self, buf: &[f32]) -> usize;

    /// Returns how long the samples already written will take to finish
    /// playing.
    fn unplayed(&self) -> Duration;
}

/// Opens audio inputs and outputs, and lists the devices they can use.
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

/// A backend that needs no sound card, for tests.
///
/// Its streams are not connected to each other: an input reads silence and
/// an output discards what is written to it. [`loopback_pair`] returns an
/// output and an input that are connected.
pub struct LoopbackBackend {
    _buffer_size: usize,
}

impl LoopbackBackend {
    pub fn new(buffer_size: usize) -> Self {
        Self { _buffer_size: buffer_size }
    }
}

impl AudioBackend for LoopbackBackend {
    fn open_input(
        &self,
        _device: &str,
        _config: &StreamConfig,
    ) -> Result<Box<dyn AudioInput>, BackendError> {
        // The input is not connected to any output, so it reads silence.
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

/// Returns a connected output and input: samples written to the output can
/// be read from the input. They share a ring buffer of `buffer_size`
/// samples.
pub fn loopback_pair(buffer_size: usize) -> (LoopbackOutput, LoopbackInput) {
    let buf = ringbuf::HeapRb::<f32>::new(buffer_size);
    let (prod, cons) = buf.split();
    (LoopbackOutput { prod }, LoopbackInput { cons })
}

/// The TX side of a loopback pair.
///
/// A sample counts as played as soon as it is written, because the input
/// can read it immediately.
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

/// The RX side of a loopback pair.
pub struct LoopbackInput {
    cons: ringbuf::HeapCons<f32>,
}

impl AudioInput for LoopbackInput {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        self.cons.pop_slice(buf)
    }
}

/// An input that produces silence.
struct SilenceInput;

impl AudioInput for SilenceInput {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        buf.fill(0.0);
        buf.len()
    }
}

/// An output that discards its samples.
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
    fn stereo_narrows_to_its_first_channel_and_nothing_else_changes() {
        let samples = [1.0, 2.0, 3.0, 4.0];
        let narrowed = |from: Channels, to| from.narrow(to, &samples, &mut Vec::new()).to_vec();
        assert_eq!(narrowed(Channels::Stereo, Channels::Mono), [1.0, 3.0]);
        assert_eq!(narrowed(Channels::Stereo, Channels::Stereo), samples);
        assert_eq!(narrowed(Channels::Mono, Channels::Mono), samples);
    }

    #[test]
    fn mono_audio_leaves_the_second_channel_of_stereo_silent() {
        assert_eq!(Channels::Stereo.interleave_mono(vec![1.0, 2.0]), [1.0, 0.0, 2.0, 0.0]);
        assert_eq!(Channels::Mono.interleave_mono(vec![1.0, 2.0]), [1.0, 2.0]);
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
