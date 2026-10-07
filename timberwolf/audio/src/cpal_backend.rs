//! cpal audio backend — real hardware I/O.
//!
//! Opens audio devices via cpal, runs real-time callbacks that shuttle
//! samples through lock-free ring buffers, and exposes them via the
//! `AudioInput`/`AudioOutput` traits.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ringbuf::traits::{Consumer, Observer, Producer, Split};

// The output callback and the writer share when the device finishes
// playing: loom's atomic when the loom models run.
#[cfg(timberwolf_loom)]
use loom::sync::atomic::AtomicU64;
#[cfg(not(timberwolf_loom))]
use std::sync::atomic::AtomicU64;

use crate::backend::{
    AudioBackend, AudioInput, AudioOutput, BackendError, DeviceInfo, StreamConfig,
};

/// Ring buffer size in samples between the cpal callback and the consumer.
/// ~100ms at 48kHz — enough headroom for processing jitter without
/// adding perceptible latency.
const RING_BUFFER_SAMPLES: usize = 4800;

/// Real hardware audio backend via cpal.
pub struct CpalBackend {
    host: cpal::Host,
}

impl CpalBackend {
    pub fn new() -> Self {
        Self {
            host: cpal::default_host(),
        }
    }
}

impl Default for CpalBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioBackend for CpalBackend {
    fn open_input(
        &self,
        device_id: &str,
        config: &StreamConfig,
    ) -> Result<Box<dyn AudioInput>, BackendError> {
        let device = find_device(&self.host, device_id, DeviceDirection::Input)?;

        let stream_config = cpal::StreamConfig {
            channels: config.channels,
            sample_rate: cpal::SampleRate(config.sample_rate),
            buffer_size: cpal::BufferSize::Default,
        };

        let buf = ringbuf::HeapRb::<f32>::new(RING_BUFFER_SAMPLES);
        let (prod, cons) = buf.split();

        // The producer lives in the cpal callback (real-time thread).
        let prod = Arc::new(std::sync::Mutex::new(prod));
        let prod_cb = Arc::clone(&prod);

        let stream = device
            .build_input_stream(
                &stream_config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    if let Ok(mut p) = prod_cb.try_lock() {
                        p.push_slice(data);
                    }
                    // If we can't lock, drop the samples — never block the
                    // real-time thread.
                },
                |err| {
                    tracing::error!("cpal input stream error: {}", err);
                },
                None,
            )
            .map_err(|e| BackendError::Other(e.to_string()))?;

        stream
            .play()
            .map_err(|e| BackendError::Other(e.to_string()))?;

        Ok(Box::new(CpalInput {
            cons,
            _stream: stream,
        }))
    }

    fn open_output(
        &self,
        device_id: &str,
        config: &StreamConfig,
    ) -> Result<Box<dyn AudioOutput>, BackendError> {
        let device = find_device(&self.host, device_id, DeviceDirection::Output)?;

        let stream_config = cpal::StreamConfig {
            channels: config.channels,
            sample_rate: cpal::SampleRate(config.sample_rate),
            buffer_size: cpal::BufferSize::Default,
        };

        let buf = ringbuf::HeapRb::<f32>::new(RING_BUFFER_SAMPLES);
        let (prod, cons) = buf.split();

        // The consumer lives in the cpal callback (real-time thread).
        let cons = Arc::new(std::sync::Mutex::new(cons));
        let cons_cb = Arc::clone(&cons);
        let sounding = Arc::new(Sounding::new(
            f64::from(config.sample_rate) * f64::from(config.channels),
        ));
        let sounding_cb = Arc::clone(&sounding);

        let stream = device
            .build_output_stream(
                &stream_config,
                move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    if let Ok(mut c) = cons_cb.try_lock() {
                        let now = sounding_cb.started.elapsed();
                        play(&mut *c, &sounding_cb, data, latency(info), now);
                    } else {
                        data.fill(0.0);
                    }
                },
                |err| {
                    tracing::error!("cpal output stream error: {}", err);
                },
                None,
            )
            .map_err(|e| BackendError::Other(e.to_string()))?;

        stream
            .play()
            .map_err(|e| BackendError::Other(e.to_string()))?;

        Ok(Box::new(CpalOutput {
            prod,
            sounding,
            _stream: stream,
        }))
    }

    fn list_devices(&self) -> Vec<DeviceInfo> {
        let mut devices = Vec::new();

        if let Ok(iter) = self.host.devices() {
            for dev in iter {
                let name = dev.name().unwrap_or_default();
                let is_input = dev.default_input_config().is_ok();
                let is_output = dev.default_output_config().is_ok();
                devices.push(DeviceInfo {
                    id: name.clone(),
                    name,
                    is_input,
                    is_output,
                });
            }
        }

        devices
    }
}

/// RX side: cpal callback pushes samples, processing thread pulls.
struct CpalInput {
    cons: ringbuf::HeapCons<f32>,
    // Hold the stream alive — dropping it stops audio capture.
    _stream: cpal::Stream,
}

// cpal::Stream has thread affinity on macOS (CoreAudio). On Linux (ALSA/Pulse),
// the stream is only held for lifetime management and never accessed cross-thread.
#[cfg(not(target_os = "macos"))]
unsafe impl Send for CpalInput {}

impl AudioInput for CpalInput {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        self.cons.pop_slice(buf)
    }
}

/// TX side: processing thread pushes samples, cpal callback pulls.
struct CpalOutput {
    prod: ringbuf::HeapProd<f32>,
    sounding: Arc<Sounding>,
    _stream: cpal::Stream,
}

// cpal::Stream has thread affinity on macOS (CoreAudio). On Linux (ALSA/Pulse),
// the stream is only held for lifetime management and never accessed cross-thread.
#[cfg(not(target_os = "macos"))]
unsafe impl Send for CpalOutput {}

impl AudioOutput for CpalOutput {
    fn write(&mut self, buf: &[f32]) -> usize {
        self.prod.push_slice(buf)
    }

    fn unplayed(&self) -> Duration {
        remaining(&self.prod, &self.sounding, self.sounding.started.elapsed())
    }
}

/// The samples queued between the writer and the output callback.
trait Queued {
    /// How many samples are queued.
    fn queued(&self) -> usize;
}

/// The output callback's end of the queue.
trait Drain: Queued {
    /// Move up to `out.len()` queued samples into `out`; how many moved.
    fn drain(&mut self, out: &mut [f32]) -> usize;
}

impl Queued for ringbuf::HeapProd<f32> {
    fn queued(&self) -> usize {
        self.occupied_len()
    }
}

impl Queued for ringbuf::HeapCons<f32> {
    fn queued(&self) -> usize {
        self.occupied_len()
    }
}

impl Drain for ringbuf::HeapCons<f32> {
    fn drain(&mut self, out: &mut [f32]) -> usize {
        self.pop_slice(out)
    }
}

/// The output callback's turn at `now`: fill the device's buffer `out`
/// from `queue`, zero-filling what the queue lacks, and record when
/// what the device took finishes playing.
fn play(
    queue: &mut impl Drain,
    sounding: &Sounding,
    out: &mut [f32],
    latency: Duration,
    now: Duration,
) {
    // Record when the device finishes before the samples leave the
    // queue: a writer that sees them gone then sees when they finish,
    // and never counts the samples as played while the device holds
    // them.  Only this callback drains, so the queue holds `taking`.
    let taking = queue.queued().min(out.len());
    sounding.took(taking, latency, now);
    let taken = queue.drain(&mut out[..taking]);
    out[taken..].fill(0.0);
}

/// How long the writer's `queue` and the device take, from `now`, to
/// finish playing.
fn remaining(queue: &impl Queued, sounding: &Sounding, now: Duration) -> Duration {
    sounding.unplayed(queue.queued(), now)
}

/// How far behind the callback the device plays what it is given.
fn latency(info: &cpal::OutputCallbackInfo) -> Duration {
    let stamp = info.timestamp();
    stamp
        .playback
        .duration_since(&stamp.callback)
        .unwrap_or_default()
}

/// How long an output takes to finish playing: the samples still
/// queued for the device, and what the device holds until
/// `sounding_until`, both measured from the stream's start.
fn unplayed(
    queued_samples: usize,
    samples_per_sec: f64,
    sounding_until: Duration,
    now: Duration,
) -> Duration {
    Duration::from_secs_f64(queued_samples as f64 / samples_per_sec)
        + sounding_until.saturating_sub(now)
}

/// When the last sample the device took finishes playing, shared
/// between the output callback and the writer.
struct Sounding {
    started: Instant,
    samples_per_sec: f64,
    until_nanos: AtomicU64,
}

impl Sounding {
    fn new(samples_per_sec: f64) -> Self {
        Self {
            started: Instant::now(),
            samples_per_sec,
            until_nanos: AtomicU64::new(0),
        }
    }

    /// The device took `samples` at `now`, to play `latency` later.
    fn took(&self, samples: usize, latency: Duration, now: Duration) {
        if samples == 0 {
            return;
        }
        let until = now + latency + Duration::from_secs_f64(samples as f64 / self.samples_per_sec);
        self.until_nanos
            .store(until.as_nanos() as u64, Ordering::Relaxed);
    }

    fn unplayed(&self, queued_samples: usize, now: Duration) -> Duration {
        unplayed(
            queued_samples,
            self.samples_per_sec,
            Duration::from_nanos(self.until_nanos.load(Ordering::Relaxed)),
            now,
        )
    }
}

/// Whether we need an input or output device.
enum DeviceDirection {
    Input,
    Output,
}

/// Find a device by name.  "default" returns the host's default device
/// for the requested direction.
fn find_device(
    host: &cpal::Host,
    id: &str,
    direction: DeviceDirection,
) -> Result<cpal::Device, BackendError> {
    if id == "default" {
        return match direction {
            DeviceDirection::Input => host.default_input_device(),
            DeviceDirection::Output => host.default_output_device(),
        }
        .ok_or_else(|| BackendError::DeviceNotFound("no default device".into()));
    }

    host.devices()
        .map_err(|e| BackendError::Other(e.to_string()))?
        .find(|d| d.name().map(|n| n == id).unwrap_or(false))
        .ok_or_else(|| BackendError::DeviceNotFound(id.into()))
}

#[cfg(all(test, timberwolf_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_output_has_its_queue_and_the_device_buffer_to_play() {
        assert_eq!(
            unplayed(
                4800,
                48000.0,
                Duration::from_millis(150),
                Duration::from_millis(100)
            ),
            Duration::from_millis(150)
        );
    }

    #[test]
    fn an_output_whose_device_has_played_everything_has_only_its_queue() {
        assert_eq!(
            unplayed(
                480,
                48000.0,
                Duration::from_millis(100),
                Duration::from_millis(250)
            ),
            Duration::from_millis(10)
        );
    }
}
