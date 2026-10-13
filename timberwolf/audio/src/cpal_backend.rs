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
        let device = find_device(
            &self.host,
            self.host.id(),
            device_id,
            DeviceDirection::Input,
        )?;

        let stream_config = cpal::StreamConfig {
            channels: config.channels,
            sample_rate: config.sample_rate,
            buffer_size: cpal::BufferSize::Default,
        };

        let buf = ringbuf::HeapRb::<f32>::new(RING_BUFFER_SAMPLES);
        let (prod, cons) = buf.split();

        // The producer lives in the cpal callback (real-time thread).
        let prod = Arc::new(std::sync::Mutex::new(prod));
        let prod_cb = Arc::clone(&prod);

        let stream = device
            .build_input_stream(
                stream_config,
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
        let device = find_device(
            &self.host,
            self.host.id(),
            device_id,
            DeviceDirection::Output,
        )?;

        let stream_config = cpal::StreamConfig {
            channels: config.channels,
            sample_rate: config.sample_rate,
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
                stream_config,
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
        self.host
            .devices()
            .into_iter()
            .flatten()
            .filter_map(|dev| {
                Some(DeviceInfo {
                    id: dev.id().ok()?.id().to_owned(),
                    name: dev
                        .description()
                        .map(|d| d.name().to_owned())
                        .unwrap_or_default(),
                    is_input: dev.supports_input(),
                    is_output: dev.supports_output(),
                })
            })
            .collect()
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
    stamp.playback.saturating_duration_since(stamp.callback)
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
fn find_device<H: HostTrait>(
    host: &H,
    host_id: cpal::HostId,
    id: &str,
    direction: DeviceDirection,
) -> Result<H::Device, BackendError> {
    match id {
        "default" => default_device(host, direction),
        _ => named_device(host, host_id, id),
    }
}

fn default_device<H: HostTrait>(
    host: &H,
    direction: DeviceDirection,
) -> Result<H::Device, BackendError> {
    match direction {
        DeviceDirection::Input => host.default_input_device(),
        DeviceDirection::Output => host.default_output_device(),
    }
    .ok_or_else(|| BackendError::DeviceNotFound("no default device".into()))
}

fn named_device<H: HostTrait>(
    host: &H,
    host_id: cpal::HostId,
    id: &str,
) -> Result<H::Device, BackendError> {
    if let Some(device) = host.device_by_id(&cpal::DeviceId::new(host_id, id)) {
        return Ok(device);
    }
    host.devices()
        .map_err(|e| BackendError::Other(e.to_string()))?
        .find(|d| d.description().is_ok_and(|desc| desc.name() == id))
        .ok_or_else(|| BackendError::DeviceNotFound(id.into()))
}

#[cfg(all(test, timberwolf_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::{DeviceDescription, DeviceDescriptionBuilder, DeviceId, HostId};

    const HOST: HostId = cpal::ALL_HOSTS[0];

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct Fake {
        id: &'static str,
        name: &'static str,
    }

    impl std::fmt::Display for Fake {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.name)
        }
    }

    struct FakeStream;

    impl StreamTrait for FakeStream {
        fn play(&self) -> Result<(), cpal::Error> {
            Ok(())
        }

        fn pause(&self) -> Result<(), cpal::Error> {
            Ok(())
        }

        fn buffer_size(&self) -> Result<cpal::FrameCount, cpal::Error> {
            Err(cpal::ErrorKind::UnsupportedOperation.into())
        }

        fn now(&self) -> cpal::StreamInstant {
            cpal::StreamInstant::ZERO
        }
    }

    impl DeviceTrait for Fake {
        type SupportedInputConfigs = std::vec::IntoIter<cpal::SupportedStreamConfigRange>;
        type SupportedOutputConfigs = std::vec::IntoIter<cpal::SupportedStreamConfigRange>;
        type Stream = FakeStream;

        fn description(&self) -> Result<DeviceDescription, cpal::Error> {
            Ok(DeviceDescriptionBuilder::new(self.name).build())
        }

        fn id(&self) -> Result<DeviceId, cpal::Error> {
            Ok(DeviceId::new(HOST, self.id))
        }

        fn supported_input_configs(&self) -> Result<Self::SupportedInputConfigs, cpal::Error> {
            Ok(Vec::new().into_iter())
        }

        fn supported_output_configs(&self) -> Result<Self::SupportedOutputConfigs, cpal::Error> {
            Ok(Vec::new().into_iter())
        }

        fn default_input_config(&self) -> Result<cpal::SupportedStreamConfig, cpal::Error> {
            Err(cpal::ErrorKind::UnsupportedOperation.into())
        }

        fn default_output_config(&self) -> Result<cpal::SupportedStreamConfig, cpal::Error> {
            Err(cpal::ErrorKind::UnsupportedOperation.into())
        }

        fn build_input_stream_raw<D, E>(
            &self,
            _: cpal::StreamConfig,
            _: cpal::SampleFormat,
            _: D,
            _: E,
            _: Option<Duration>,
        ) -> Result<FakeStream, cpal::Error>
        where
            D: FnMut(&cpal::Data, &cpal::InputCallbackInfo) + Send + 'static,
            E: FnMut(cpal::Error) + Send + 'static,
        {
            Err(cpal::ErrorKind::UnsupportedOperation.into())
        }

        fn build_output_stream_raw<D, E>(
            &self,
            _: cpal::StreamConfig,
            _: cpal::SampleFormat,
            _: D,
            _: E,
            _: Option<Duration>,
        ) -> Result<FakeStream, cpal::Error>
        where
            D: FnMut(&mut cpal::Data, &cpal::OutputCallbackInfo) + Send + 'static,
            E: FnMut(cpal::Error) + Send + 'static,
        {
            Err(cpal::ErrorKind::UnsupportedOperation.into())
        }
    }

    struct FakeHost(Vec<Fake>);

    impl HostTrait for FakeHost {
        type Devices = std::vec::IntoIter<Fake>;
        type Device = Fake;

        fn is_available() -> bool {
            true
        }

        fn devices(&self) -> Result<Self::Devices, cpal::Error> {
            Ok(self.0.clone().into_iter())
        }

        fn default_input_device(&self) -> Option<Fake> {
            self.0.first().cloned()
        }

        fn default_output_device(&self) -> Option<Fake> {
            self.0.last().cloned()
        }
    }

    const CODEC: Fake = Fake {
        id: "hw:CARD=1,DEV=0",
        name: "USB Audio CODEC",
    };
    const NAMED_LIKE_AN_ID: Fake = Fake {
        id: "plughw:CARD=2,DEV=0",
        name: "hw:CARD=1,DEV=0",
    };
    const PULSE: Fake = Fake {
        id: "pulse",
        name: "PulseAudio Sound Server",
    };

    fn host() -> FakeHost {
        FakeHost(vec![NAMED_LIKE_AN_ID, CODEC, PULSE])
    }

    #[test]
    fn a_configured_name_selects_the_device_with_that_id_before_one_described_by_it() {
        assert_eq!(
            find_device(&host(), HOST, "hw:CARD=1,DEV=0", DeviceDirection::Input).unwrap(),
            CODEC
        );
    }

    #[test]
    fn a_configured_name_no_device_has_as_its_id_selects_the_device_it_describes() {
        assert_eq!(
            find_device(&host(), HOST, "USB Audio CODEC", DeviceDirection::Output).unwrap(),
            CODEC
        );
    }

    #[test]
    fn a_configured_name_no_device_has_or_describes_is_not_found() {
        assert_eq!(
            find_device(&host(), HOST, "hw:9,0", DeviceDirection::Input)
                .unwrap_err()
                .to_string(),
            "device not found: hw:9,0"
        );
    }

    #[test]
    fn default_selects_the_hosts_default_device_for_the_direction() {
        assert_eq!(
            find_device(&host(), HOST, "default", DeviceDirection::Input).unwrap(),
            NAMED_LIKE_AN_ID
        );
        assert_eq!(
            find_device(&host(), HOST, "default", DeviceDirection::Output).unwrap(),
            PULSE
        );
    }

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
