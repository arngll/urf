//! Audio backend for real hardware, using cpal.
//!
//! Each stream has a real-time callback, run by cpal, which exchanges
//! samples with the processing thread through a lock-free ring buffer. The
//! processing thread's end is an `AudioInput` or an `AudioOutput`.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ringbuf::traits::{Consumer, Observer, Producer, Split};

// The output callback and the writer share an atomic that records when the
// device finishes playing. The loom models need it to be loom's type.
#[cfg(timberwolf_loom)]
use loom::sync::atomic::AtomicU64;
#[cfg(not(timberwolf_loom))]
use std::sync::atomic::AtomicU64;

use crate::backend::{
    AudioBackend, AudioInput, AudioOutput, BackendError, DeviceInfo, StreamConfig,
};

/// Size in samples of the ring buffer between the cpal callback and the
/// processing thread. At 48 kHz this is about 100 ms of mono audio, which
/// absorbs processing jitter without adding perceptible latency.
const RING_BUFFER_SAMPLES: usize = 4800;

/// Real hardware audio backend via cpal.
pub struct CpalBackend {
    host: cpal::Host,
}

impl CpalBackend {
    pub fn new() -> Self {
        Self { host: cpal::default_host() }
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
            card::number,
        )?;

        let stream_config = cpal::StreamConfig {
            channels: config.channels.count(),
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
                    // If the lock is held, drop the samples, because the
                    // real-time thread must not block.
                },
                |err| {
                    tracing::error!("cpal input stream error: {}", err);
                },
                None,
            )
            .map_err(|e| BackendError::Other(e.to_string()))?;

        stream.play().map_err(|e| BackendError::Other(e.to_string()))?;

        Ok(Box::new(CpalInput { cons, _stream: stream }))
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
            card::number,
        )?;

        let stream_config = cpal::StreamConfig {
            channels: config.channels.count(),
            sample_rate: config.sample_rate,
            buffer_size: cpal::BufferSize::Default,
        };

        let buf = ringbuf::HeapRb::<f32>::new(RING_BUFFER_SAMPLES);
        let (prod, cons) = buf.split();

        // The consumer lives in the cpal callback (real-time thread).
        let cons = Arc::new(std::sync::Mutex::new(cons));
        let cons_cb = Arc::clone(&cons);
        let sounding = Arc::new(Sounding::new(
            f64::from(config.sample_rate) * f64::from(config.channels.count()),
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

        stream.play().map_err(|e| BackendError::Other(e.to_string()))?;

        Ok(Box::new(CpalOutput { prod, sounding, _stream: stream }))
    }

    fn list_devices(&self) -> Vec<DeviceInfo> {
        listed_devices(&self.host, card::id)
    }
}

fn listed_devices<H: HostTrait>(
    host: &H,
    card_id: impl Fn(&str) -> Option<String>,
) -> Vec<DeviceInfo> {
    host.devices()
        .into_iter()
        .flatten()
        .filter_map(|dev| {
            Some(DeviceInfo {
                id: card::with_card(dev.id().ok()?.id(), &card_id),
                name: dev.description().map(|d| d.name().to_owned()).unwrap_or_default(),
                is_input: dev.supports_input(),
                is_output: dev.supports_output(),
            })
        })
        .collect()
}

/// The receive side: the cpal callback pushes samples and the processing
/// thread pulls them.
struct CpalInput {
    cons: ringbuf::HeapCons<f32>,
    // Dropping the stream stops audio capture, so it is kept here.
    _stream: cpal::Stream,
}

impl AudioInput for CpalInput {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        self.cons.pop_slice(buf)
    }
}

/// The transmit side: the processing thread pushes samples and the cpal
/// callback pulls them.
struct CpalOutput {
    prod: ringbuf::HeapProd<f32>,
    sounding: Arc<Sounding>,
    _stream: cpal::Stream,
}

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
    /// Moves up to `out.len()` queued samples into `out` and returns how
    /// many were moved.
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

/// Fills the device's buffer `out` from `queue` when the output callback
/// runs at time `now`. If the queue has too few samples, the rest of `out`
/// is filled with zeros. Also records when the device will finish playing
/// the samples it was given.
fn play(
    queue: &mut impl Drain,
    sounding: &Sounding,
    out: &mut [f32],
    latency: Duration,
    now: Duration,
) {
    // Record the finish time before removing the samples from the queue. A
    // writer that sees the samples gone then also sees when they finish, so
    // it never counts them as played while the device still holds them.
    // Only this callback removes samples, so the queue still holds at least
    // `taking` of them when `drain` is called.
    let taking = queue.queued().min(out.len());
    sounding.took(taking, latency, now);
    let taken = queue.drain(&mut out[..taking]);
    out[taken..].fill(0.0);
}

/// Returns how long, from `now`, it takes to play everything in the
/// writer's `queue` and in the device.
fn remaining(queue: &impl Queued, sounding: &Sounding, now: Duration) -> Duration {
    sounding.unplayed(queue.queued(), now)
}

/// Returns the delay between the callback and the moment the device plays
/// the samples that the callback gave it.
fn latency(info: &cpal::OutputCallbackInfo) -> Duration {
    let stamp = info.timestamp();
    stamp.playback.saturating_duration_since(stamp.callback)
}

/// Returns how long an output takes to finish playing. This is the time for
/// the samples still queued for the device, plus the time left until
/// `sounding_until`, when the device finishes the samples it already has.
/// `sounding_until` and `now` are measured from the start of the stream.
fn unplayed(
    queued_samples: usize,
    samples_per_sec: f64,
    sounding_until: Duration,
    now: Duration,
) -> Duration {
    Duration::from_secs_f64(queued_samples as f64 / samples_per_sec)
        + sounding_until.saturating_sub(now)
}

/// The time at which the device finishes playing the last sample it was
/// given, shared between the output callback and the writer.
struct Sounding {
    started: Instant,
    samples_per_sec: f64,
    until_nanos: AtomicU64,
}

impl Sounding {
    fn new(samples_per_sec: f64) -> Self {
        Self { started: Instant::now(), samples_per_sec, until_nanos: AtomicU64::new(0) }
    }

    /// Records that the device was given `samples` at `now` and starts
    /// playing them after `latency`.
    fn took(&self, samples: usize, latency: Duration, now: Duration) {
        if samples == 0 {
            return;
        }
        let until = now + latency + Duration::from_secs_f64(samples as f64 / self.samples_per_sec);
        self.until_nanos.store(until.as_nanos() as u64, Ordering::Relaxed);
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

/// Whether to look for an input device or an output device.
#[derive(Clone, Copy)]
enum DeviceDirection {
    Input,
    Output,
}

/// Finds a device by its id, or failing that by its name. "default" selects
/// the host's default device for `direction`.
fn find_device<H: HostTrait>(
    host: &H,
    host_id: cpal::HostId,
    id: &str,
    direction: DeviceDirection,
    card_number: impl FnOnce(&str) -> Option<i32>,
) -> Result<H::Device, BackendError> {
    match id {
        "default" => default_device(host, direction),
        _ => named_device(host, host_id, id, card_number),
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
    card_number: impl FnOnce(&str) -> Option<i32>,
) -> Result<H::Device, BackendError> {
    let listed = cpal::DeviceId::new(host_id, id);
    if let Some(device) = host
        .devices()
        .map_err(|e| BackendError::Other(e.to_string()))?
        .find(|d| d.id().is_ok_and(|id| id == listed))
    {
        return Ok(device);
    }
    let numbered = card::with_card(id, card_number);
    if let Some(device) = host.device_by_id(&cpal::DeviceId::new(host_id, numbered)) {
        return Ok(device);
    }
    host.devices()
        .map_err(|e| BackendError::Other(e.to_string()))?
        .find(|d| d.description().is_ok_and(|desc| desc.name() == id))
        .ok_or_else(|| BackendError::DeviceNotFound(id.into()))
}

mod card;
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

        fn device_by_id(&self, id: &DeviceId) -> Option<Fake> {
            let id = id.id();
            let wanted = if id.contains("CARD=") && !id.contains(',') {
                format!("{id},DEV=0")
            } else {
                id.to_owned()
            };
            self.0.iter().find(|device| device.id == wanted).cloned()
        }

        fn default_input_device(&self) -> Option<Fake> {
            self.0.first().cloned()
        }

        fn default_output_device(&self) -> Option<Fake> {
            self.0.last().cloned()
        }
    }

    const CODEC: Fake = Fake { id: "hw:CARD=1,DEV=0", name: "USB Audio CODEC" };
    const NAMED_LIKE_AN_ID: Fake = Fake { id: "plughw:CARD=2,DEV=0", name: "hw:CARD=1,DEV=0" };
    const PULSE: Fake = Fake { id: "pulse", name: "PulseAudio Sound Server" };

    fn host() -> FakeHost {
        FakeHost(vec![NAMED_LIKE_AN_ID, CODEC, PULSE])
    }

    fn card_number(id: &str) -> Option<i32> {
        match id {
            "Device" => Some(1),
            _ => None,
        }
    }

    #[test]
    fn a_configured_name_selects_the_device_with_that_id_before_one_described_by_it() {
        assert_eq!(
            find_device(&host(), HOST, "hw:CARD=1,DEV=0", DeviceDirection::Input, card_number)
                .unwrap(),
            CODEC
        );
    }

    #[test]
    fn a_configured_name_no_device_has_as_its_id_selects_the_device_it_describes() {
        assert_eq!(
            find_device(&host(), HOST, "USB Audio CODEC", DeviceDirection::Output, card_number)
                .unwrap(),
            CODEC
        );
    }

    #[test]
    fn a_configured_name_no_device_has_or_describes_is_not_found() {
        assert_eq!(
            find_device(&host(), HOST, "hw:9,0", DeviceDirection::Input, card_number)
                .unwrap_err()
                .to_string(),
            "device not found: hw:9,0"
        );
    }

    #[test]
    fn a_configured_card_id_selects_the_device_listed_by_that_cards_number() {
        assert_eq!(
            find_device(&host(), HOST, "hw:CARD=Device,DEV=0", DeviceDirection::Input, card_number)
                .unwrap(),
            CODEC
        );
    }

    #[test]
    fn a_listed_id_with_no_device_number_selects_the_device_that_has_it() {
        const SYSDEFAULT: Fake = Fake { id: "sysdefault:CARD=Device", name: "USB Audio CODEC" };
        let host = FakeHost(vec![CODEC, SYSDEFAULT]);
        assert_eq!(
            find_device(
                &host,
                HOST,
                "sysdefault:CARD=Device",
                DeviceDirection::Output,
                card_number
            )
            .unwrap(),
            SYSDEFAULT
        );
    }

    #[test]
    fn an_unknown_card_id_is_reported_as_it_was_configured() {
        assert_eq!(
            find_device(&host(), HOST, "hw:CARD=Other,DEV=0", DeviceDirection::Input, card_number)
                .unwrap_err()
                .to_string(),
            "device not found: hw:CARD=Other,DEV=0"
        );
    }

    #[test]
    fn a_device_that_a_known_card_lacks_is_reported_as_it_was_configured() {
        assert_eq!(
            find_device(&host(), HOST, "hw:CARD=Device,DEV=7", DeviceDirection::Input, card_number)
                .unwrap_err()
                .to_string(),
            "device not found: hw:CARD=Device,DEV=7"
        );
    }

    #[test]
    fn the_listing_names_a_card_by_its_id_where_the_id_is_known() {
        let card_id = |number: &str| (number == "1").then(|| "Device".to_owned());
        let ids: Vec<String> =
            listed_devices(&host(), card_id).into_iter().map(|device| device.id).collect();
        assert_eq!(ids, ["plughw:CARD=2,DEV=0", "hw:CARD=Device,DEV=0", "pulse"]);
    }

    #[test]
    fn default_selects_the_hosts_default_device_for_the_direction() {
        assert_eq!(
            find_device(&host(), HOST, "default", DeviceDirection::Input, card_number).unwrap(),
            NAMED_LIKE_AN_ID
        );
        assert_eq!(
            find_device(&host(), HOST, "default", DeviceDirection::Output, card_number).unwrap(),
            PULSE
        );
    }

    #[test]
    fn an_output_has_its_queue_and_the_device_buffer_to_play() {
        assert_eq!(
            unplayed(4800, 48000.0, Duration::from_millis(150), Duration::from_millis(100)),
            Duration::from_millis(150)
        );
    }

    #[test]
    fn an_output_whose_device_has_played_everything_has_only_its_queue() {
        assert_eq!(
            unplayed(480, 48000.0, Duration::from_millis(100), Duration::from_millis(250)),
            Duration::from_millis(10)
        );
    }
}
