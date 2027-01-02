//! Audio backend for real hardware, using cpal.
//!
//! Each stream has a real-time callback, run by cpal, which exchanges
//! samples with the processing thread through a lock-free ring buffer. The
//! processing thread's end is an `AudioInput` or an `AudioOutput`.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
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

#[cfg(target_os = "openbsd")]
use crate::sndio as system;

#[cfg(not(target_os = "openbsd"))]
mod system {
    pub(super) use cpal::{Host, default_host};

    use crate::backend::BackendError;

    #[expect(clippy::unnecessary_wraps, reason = "recording can be muted on OpenBSD")]
    pub(super) fn check_recording() -> Result<(), BackendError> {
        Ok(())
    }
}

const PERIODS_PER_RING: u64 = 4;
const SHORTEST_RING: Duration = Duration::from_millis(100);
const LONGEST_RING: Duration = Duration::from_millis(800);

/// Real hardware audio backend via cpal.
pub struct CpalBackend {
    host: system::Host,
}

impl CpalBackend {
    pub fn new() -> Self {
        Self { host: system::default_host() }
    }
}

impl Default for CpalBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioBackend for CpalBackend {
    fn check_recording(&self) -> Result<(), BackendError> {
        system::check_recording()
    }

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

        Ok(Box::new(input_from(&device, device_id, config)?))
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

        Ok(Box::new(output_to(&device, device_id, config)?))
    }

    fn list_devices(&self) -> Vec<DeviceInfo> {
        listed_devices(&self.host, card::id)
    }
}

fn input_from<D: DeviceTrait>(
    device: &D,
    name: &str,
    config: &StreamConfig,
) -> Result<CpalInput<D::Stream>, BackendError> {
    let (ring_tx, ring_rx) = mpsc::channel();
    let mut ring: Option<ringbuf::HeapProd<f32>> = None;
    let stream = device
        .build_input_stream(
            stream_config(config),
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                if ring.is_none() {
                    ring = ring_rx.try_recv().ok();
                }
                if let Some(ring) = &mut ring {
                    ring.push_slice(data);
                }
            },
            |err| {
                tracing::error!("cpal input stream error: {}", err);
            },
            None,
        )
        .map_err(|e| BackendError::Other(e.to_string()))?;

    let period = period_of(&stream)?;
    let (prod, cons) = ring_for(period, name, DeviceDirection::Input, config)?.split();
    // The producer lives in the cpal callback (real-time thread).
    ring_tx.send(prod).map_err(|e| BackendError::Other(e.to_string()))?;
    stream.play().map_err(|e| BackendError::Other(e.to_string()))?;

    Ok(CpalInput { cons, _stream: stream })
}

fn output_to<D: DeviceTrait>(
    device: &D,
    name: &str,
    config: &StreamConfig,
) -> Result<CpalOutput<D::Stream>, BackendError> {
    let sounding =
        Arc::new(Sounding::new(f64::from(config.sample_rate) * f64::from(config.channels.count())));
    let sounding_cb = Arc::clone(&sounding);

    let (ring_tx, ring_rx) = mpsc::channel();
    let mut ring: Option<ringbuf::HeapCons<f32>> = None;
    let stream = device
        .build_output_stream(
            stream_config(config),
            move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                if ring.is_none() {
                    ring = ring_rx.try_recv().ok();
                }
                if let Some(ring) = &mut ring {
                    let now = sounding_cb.started.elapsed();
                    play(ring, &sounding_cb, data, latency(info), now);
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

    let period = period_of(&stream)?;
    let (prod, cons) = ring_for(period, name, DeviceDirection::Output, config)?.split();
    // The consumer lives in the cpal callback (real-time thread).
    ring_tx.send(cons).map_err(|e| BackendError::Other(e.to_string()))?;
    stream.play().map_err(|e| BackendError::Other(e.to_string()))?;

    let samples_per_period = period as usize * usize::from(config.channels.count());
    Ok(CpalOutput { prod, sounding, samples_per_period, _stream: stream })
}

fn stream_config(config: &StreamConfig) -> cpal::StreamConfig {
    cpal::StreamConfig {
        channels: config.channels.count(),
        sample_rate: config.sample_rate,
        buffer_size: cpal::BufferSize::Default,
    }
}

fn period_of(stream: &impl StreamTrait) -> Result<cpal::FrameCount, BackendError> {
    stream.buffer_size().map_err(|e| BackendError::Other(e.to_string()))
}

fn ring_for(
    period: cpal::FrameCount,
    card: &str,
    direction: DeviceDirection,
    config: &StreamConfig,
) -> Result<ringbuf::HeapRb<f32>, BackendError> {
    let frames =
        ring_frames(period, config.sample_rate).ok_or_else(|| BackendError::PeriodTooLong {
            card: card.to_owned(),
            period,
            longest: frames_in(LONGEST_RING, config.sample_rate) / PERIODS_PER_RING,
        })?;
    tracing::info!(
        %card,
        ?direction,
        "the sound card has a period of {period} frames, and its ring buffer holds {frames} frames"
    );
    Ok(ringbuf::HeapRb::new(frames * usize::from(config.channels.count())))
}

fn ring_frames(period: cpal::FrameCount, sample_rate: u32) -> Option<usize> {
    let periods = PERIODS_PER_RING * u64::from(period);
    if periods > frames_in(LONGEST_RING, sample_rate) {
        return None;
    }
    usize::try_from(periods.max(frames_in(SHORTEST_RING, sample_rate))).ok()
}

const fn frames_in(duration: Duration, sample_rate: u32) -> u64 {
    duration.as_millis() as u64 * sample_rate as u64 / 1000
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
struct CpalInput<S> {
    cons: ringbuf::HeapCons<f32>,
    // Dropping the stream stops audio capture, so it is kept here.
    _stream: S,
}

impl<S: Send + 'static> AudioInput for CpalInput<S> {
    fn read(&mut self, buf: &mut [f32]) -> usize {
        self.cons.pop_slice(buf)
    }
}

/// The transmit side: the processing thread pushes samples and the cpal
/// callback pulls them.
struct CpalOutput<S> {
    prod: ringbuf::HeapProd<f32>,
    sounding: Arc<Sounding>,
    samples_per_period: usize,
    _stream: S,
}

impl<S: Send + 'static> AudioOutput for CpalOutput<S> {
    fn write(&mut self, buf: &[f32]) -> usize {
        self.prod.push_slice(buf)
    }

    fn unplayed(&self) -> Duration {
        remaining(&self.prod, &self.sounding, self.sounding.started.elapsed())
    }

    fn runs_dry_in(&self) -> Duration {
        let ahead = self.prod.queued().saturating_sub(self.samples_per_period);
        Duration::from_secs_f64(ahead as f64 / self.sounding.samples_per_sec)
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
#[derive(Debug, Clone, Copy)]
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
    use crate::backend::Channels;
    use cpal::{DeviceDescription, DeviceDescriptionBuilder, DeviceId, HostId};

    const HOST: HostId = cpal::ALL_HOSTS[0];

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct Fake {
        id: &'static str,
        name: &'static str,
        period: cpal::FrameCount,
    }

    impl std::fmt::Display for Fake {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.name)
        }
    }

    type InputCallback = Box<dyn FnMut(&cpal::Data, &cpal::InputCallbackInfo) + Send>;
    type OutputCallback = Box<dyn FnMut(&mut cpal::Data, &cpal::OutputCallbackInfo) + Send>;

    enum Callback {
        Input(InputCallback),
        Output(OutputCallback),
    }

    struct FakeStream {
        period: cpal::FrameCount,
        callback: Callback,
    }

    fn data(samples: &mut [f32]) -> cpal::Data {
        // SAFETY: the pointer and the length are those of a slice of `f32`,
        // and each caller keeps that slice until it has dropped the `Data`.
        unsafe {
            cpal::Data::from_parts(
                samples.as_mut_ptr().cast(),
                samples.len(),
                cpal::SampleFormat::F32,
            )
        }
    }

    impl FakeStream {
        fn capture(&mut self, mut samples: Vec<f32>) {
            let Callback::Input(callback) = &mut self.callback else {
                panic!("an output captures nothing");
            };
            let info = cpal::InputCallbackInfo::new(cpal::InputStreamTimestamp {
                callback: cpal::StreamInstant::ZERO,
                capture: cpal::StreamInstant::ZERO,
            });
            callback(&data(&mut samples), &info);
        }

        fn play_samples(&mut self, count: usize) -> Vec<f32> {
            let Callback::Output(callback) = &mut self.callback else {
                panic!("an input plays nothing");
            };
            let info = cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp {
                callback: cpal::StreamInstant::ZERO,
                playback: cpal::StreamInstant::ZERO,
            });
            let mut samples = vec![0.0; count];
            callback(&mut data(&mut samples), &info);
            samples
        }
    }

    impl StreamTrait for FakeStream {
        fn play(&self) -> Result<(), cpal::Error> {
            Ok(())
        }

        fn pause(&self) -> Result<(), cpal::Error> {
            Ok(())
        }

        fn buffer_size(&self) -> Result<cpal::FrameCount, cpal::Error> {
            Ok(self.period)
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
            callback: D,
            _: E,
            _: Option<Duration>,
        ) -> Result<FakeStream, cpal::Error>
        where
            D: FnMut(&cpal::Data, &cpal::InputCallbackInfo) + Send + 'static,
            E: FnMut(cpal::Error) + Send + 'static,
        {
            Ok(FakeStream { period: self.period, callback: Callback::Input(Box::new(callback)) })
        }

        fn build_output_stream_raw<D, E>(
            &self,
            _: cpal::StreamConfig,
            _: cpal::SampleFormat,
            callback: D,
            _: E,
            _: Option<Duration>,
        ) -> Result<FakeStream, cpal::Error>
        where
            D: FnMut(&mut cpal::Data, &cpal::OutputCallbackInfo) + Send + 'static,
            E: FnMut(cpal::Error) + Send + 'static,
        {
            Ok(FakeStream { period: self.period, callback: Callback::Output(Box::new(callback)) })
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

    const CODEC: Fake = Fake { id: "hw:CARD=1,DEV=0", name: "USB Audio CODEC", period: 1024 };
    const NAMED_LIKE_AN_ID: Fake =
        Fake { id: "plughw:CARD=2,DEV=0", name: "hw:CARD=1,DEV=0", period: 1024 };
    const PULSE: Fake = Fake { id: "pulse", name: "PulseAudio Sound Server", period: 1024 };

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
        const SYSDEFAULT: Fake =
            Fake { id: "sysdefault:CARD=Device", name: "USB Audio CODEC", period: 1024 };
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

    const MONO: StreamConfig = StreamConfig { sample_rate: 48000, channels: Channels::Mono };
    const STEREO: StreamConfig = StreamConfig { sample_rate: 48000, channels: Channels::Stereo };

    fn numbered(count: u16) -> Vec<f32> {
        (1..=count).map(f32::from).collect()
    }

    #[test]
    fn a_period_longer_than_a_tenth_of_a_second_is_received_whole() {
        let mut input = input_from(&Fake { period: 9600, ..CODEC }, "hw:1,0", &MONO).unwrap();
        input._stream.capture(numbered(9600));
        let mut heard = vec![0.0; 9600];
        assert_eq!(input.read(&mut heard), 9600);
        assert_eq!(heard, numbered(9600));
    }

    #[test]
    fn a_period_longer_than_a_tenth_of_a_second_is_played_without_a_gap() {
        let mut output = output_to(&Fake { period: 9600, ..CODEC }, "hw:1,0", &MONO).unwrap();
        assert_eq!(output.write(&numbered(9600)), 9600);
        assert_eq!(output._stream.play_samples(9600), numbered(9600));
    }

    #[test]
    fn a_stereo_ring_holds_four_periods_of_both_channels() {
        let card = Fake { period: 4096, ..CODEC };
        let mut output = output_to(&card, "hw:1,0", &STEREO).unwrap();
        assert_eq!(output.write(&numbered(40_000)), 32_768);
        let mut input = input_from(&card, "hw:1,0", &STEREO).unwrap();
        input._stream.capture(numbered(40_000));
        assert_eq!(input.read(&mut vec![0.0; 40_000]), 32_768);
    }

    #[test]
    fn an_output_runs_dry_when_its_ring_holds_less_than_a_period() {
        let millis = Duration::from_millis;
        for (config, samples_per_ms) in [(MONO, 48), (STEREO, 96)] {
            let mut output = output_to(&Fake { period: 960, ..CODEC }, "hw:1,0", &config).unwrap();
            assert_eq!(output.runs_dry_in(), Duration::ZERO);
            output.write(&vec![0.5; 70 * samples_per_ms]);
            assert_eq!(output.runs_dry_in(), millis(50));
            output._stream.play_samples(20 * samples_per_ms);
            assert_eq!(output.runs_dry_in(), millis(30));
            output._stream.play_samples(20 * samples_per_ms);
            output._stream.play_samples(20 * samples_per_ms);
            assert_eq!(output.runs_dry_in(), Duration::ZERO);
        }
    }

    #[test]
    fn a_ring_holds_a_tenth_of_a_second_or_four_periods_if_they_are_longer() {
        assert_eq!(ring_frames(512, 48000), Some(4800));
        assert_eq!(ring_frames(1200, 48000), Some(4800));
        assert_eq!(ring_frames(2048, 48000), Some(8192));
        assert_eq!(ring_frames(2048, 192_000), Some(19_200));
    }

    #[test]
    fn a_ring_serves_no_period_longer_than_a_fifth_of_a_second() {
        assert_eq!(ring_frames(9600, 48000), Some(38_400));
        assert_eq!(ring_frames(9601, 48000), None);
        assert_eq!(ring_frames(u32::MAX, 48000), None);
    }

    const TOO_LONG: &str = "sound card 'hw:1,0' has a period of 24000 frames, longer than the 9600 frames that timberwolf can buffer for";

    #[test]
    fn an_input_whose_period_is_too_long_for_a_ring_is_refused() {
        let refused = input_from(&Fake { period: 24_000, ..CODEC }, "hw:1,0", &MONO).err();
        assert_eq!(refused.unwrap().to_string(), TOO_LONG);
    }

    #[test]
    fn an_output_whose_period_is_too_long_for_a_ring_is_refused() {
        let refused = output_to(&Fake { period: 24_000, ..CODEC }, "hw:1,0", &MONO).err();
        assert_eq!(refused.unwrap().to_string(), TOO_LONG);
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
