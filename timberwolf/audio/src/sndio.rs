// SPDX-License-Identifier: ISC

use std::ffi::{CString, c_int, c_short, c_uint, c_void};
use std::io;
use std::iter;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, Data, DeviceDescription, DeviceDescriptionBuilder, DeviceId, Error, ErrorKind,
    FrameCount, HostId, InputCallbackInfo, InputStreamTimestamp, OutputCallbackInfo,
    OutputStreamTimestamp, Sample, SampleFormat, StreamConfig, StreamInstant,
    SupportedStreamConfig, SupportedStreamConfigRange,
};

use crate::backend::BackendError;

const KERN_AUDIO_RECORD: c_int = 1;
const DEFAULT_DEVICE: &str = "default";
const LISTED_SERVER_DEVICES: u32 = 8;
const BLOCK_FRAMES: FrameCount = 480;
const BYTES_PER_SAMPLE: usize = size_of::<i16>();
const LONGEST_WAIT: Duration = Duration::from_millis(100);

pub(crate) fn check_recording() -> Result<(), BackendError> {
    let record = kern_audio_record()
        .map_err(|e| BackendError::Other(format!("reading kern.audio.record: {e}")))?;
    if record == 0 { Err(BackendError::RecordingMuted) } else { Ok(()) }
}

fn kern_audio_record() -> io::Result<c_int> {
    let name = [libc::CTL_KERN, libc::KERN_AUDIO, KERN_AUDIO_RECORD];
    let mut record: c_int = 0;
    let mut size = size_of::<c_int>();
    // SAFETY: the pointers and lengths are those of `name` and `record`, which
    // live until the call returns, and a null new value leaves the setting alone.
    let result = unsafe {
        libc::sysctl(
            name.as_ptr(),
            name.len() as c_uint,
            (&raw mut record).cast(),
            &raw mut size,
            ptr::null_mut(),
            0,
        )
    };
    if result == 0 { Ok(record) } else { Err(io::Error::last_os_error()) }
}

pub(crate) struct Host;

pub(crate) fn default_host() -> Host {
    Host
}

impl Host {
    #[expect(clippy::unused_self, reason = "cpal::Host has the same method")]
    pub(crate) fn id(&self) -> HostId {
        HostId::Null
    }
}

impl HostTrait for Host {
    type Devices = iter::Filter<std::vec::IntoIter<Device>, fn(&Device) -> bool>;
    type Device = Device;

    fn is_available() -> bool {
        true
    }

    fn devices(&self) -> Result<Self::Devices, Error> {
        let server_devices = (0..LISTED_SERVER_DEVICES).map(|number| format!("snd/{number}"));
        let devices: Vec<Device> =
            iter::once(DEFAULT_DEVICE.to_owned()).chain(server_devices).map(Device).collect();
        Ok(devices.into_iter().filter(Device::can_be_opened))
    }

    fn device_by_id(&self, id: &DeviceId) -> Option<Device> {
        Some(Device(id.id().to_owned()))
    }

    fn default_input_device(&self) -> Option<Device> {
        Some(Device(DEFAULT_DEVICE.to_owned()))
    }

    fn default_output_device(&self) -> Option<Device> {
        Some(Device(DEFAULT_DEVICE.to_owned()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Device(String);

impl Device {
    fn can_be_opened(&self) -> bool {
        self.supports_input() || self.supports_output()
    }
}

impl std::fmt::Display for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl DeviceTrait for Device {
    type SupportedInputConfigs = iter::Empty<SupportedStreamConfigRange>;
    type SupportedOutputConfigs = iter::Empty<SupportedStreamConfigRange>;
    type Stream = Stream;

    fn description(&self) -> Result<DeviceDescription, Error> {
        Ok(DeviceDescriptionBuilder::new(&self.0).build())
    }

    fn id(&self) -> Result<DeviceId, Error> {
        Ok(DeviceId::new(HostId::Null, &self.0))
    }

    fn supports_input(&self) -> bool {
        Handle::open(&self.0, Direction::Record).is_ok()
    }

    fn supports_output(&self) -> bool {
        Handle::open(&self.0, Direction::Play).is_ok()
    }

    fn supported_input_configs(&self) -> Result<Self::SupportedInputConfigs, Error> {
        Err(ErrorKind::UnsupportedOperation.into())
    }

    fn supported_output_configs(&self) -> Result<Self::SupportedOutputConfigs, Error> {
        Err(ErrorKind::UnsupportedOperation.into())
    }

    fn default_input_config(&self) -> Result<SupportedStreamConfig, Error> {
        Err(ErrorKind::UnsupportedOperation.into())
    }

    fn default_output_config(&self) -> Result<SupportedStreamConfig, Error> {
        Err(ErrorKind::UnsupportedOperation.into())
    }

    fn build_input_stream_raw<D, E>(
        &self,
        config: StreamConfig,
        sample_format: SampleFormat,
        data_callback: D,
        error_callback: E,
        _: Option<Duration>,
    ) -> Result<Stream, Error>
    where
        D: FnMut(&Data, &InputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        let handle = Handle::configured(&self.0, Direction::Record, config, sample_format)?;
        Stream::spawn(handle, error_callback, move |handle, clock, commands| {
            record(handle, clock, commands, config, data_callback)
        })
    }

    fn build_output_stream_raw<D, E>(
        &self,
        config: StreamConfig,
        sample_format: SampleFormat,
        data_callback: D,
        error_callback: E,
        _: Option<Duration>,
    ) -> Result<Stream, Error>
    where
        D: FnMut(&mut Data, &OutputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        let handle = Handle::configured(&self.0, Direction::Play, config, sample_format)?;
        Stream::spawn(handle, error_callback, move |handle, clock, commands| {
            play(handle, clock, commands, config, data_callback)
        })
    }
}

#[derive(Clone, Copy)]
struct Clock(Instant);

impl Clock {
    fn now(self) -> StreamInstant {
        StreamInstant::ZERO + self.0.elapsed()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Play,
    Stop,
}

pub(crate) struct Stream {
    clock: Clock,
    commands: mpsc::Sender<Command>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Stream {
    fn spawn(
        mut handle: Handle,
        mut error_callback: impl FnMut(Error) + Send + 'static,
        exchange: impl FnOnce(&mut Handle, Clock, &mpsc::Receiver<Command>) -> Result<(), Error>
        + Send
        + 'static,
    ) -> Result<Self, Error> {
        let clock = Clock(Instant::now());
        let (commands, received) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(format!("sndio-{}", handle.direction.activity()))
            .spawn(move || {
                if received.recv() != Ok(Command::Play) {
                    return;
                }
                let result = handle.start().and_then(|()| exchange(&mut handle, clock, &received));
                handle.flush();
                if let Err(error) = result {
                    error_callback(error);
                }
            })
            .map_err(|e| Error::with_message(ErrorKind::ResourceExhausted, e.to_string()))?;
        Ok(Self { clock, commands, thread: Some(thread) })
    }
}

impl StreamTrait for Stream {
    fn play(&self) -> Result<(), Error> {
        self.commands.send(Command::Play).map_err(|_| ErrorKind::DeviceNotAvailable.into())
    }

    fn pause(&self) -> Result<(), Error> {
        Err(ErrorKind::UnsupportedOperation.into())
    }

    fn buffer_size(&self) -> Result<FrameCount, Error> {
        Ok(BLOCK_FRAMES)
    }

    fn now(&self) -> StreamInstant {
        self.clock.now()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn is_stopped(commands: &mpsc::Receiver<Command>) -> bool {
    commands.try_recv() == Ok(Command::Stop)
}

fn play(
    handle: &mut Handle,
    clock: Clock,
    commands: &mpsc::Receiver<Command>,
    config: StreamConfig,
    mut fill: impl FnMut(&mut Data, &OutputCallbackInfo),
) -> Result<(), Error> {
    let mut samples = vec![0.0; samples_per_block(config)];
    let mut block = vec![0; samples.len() * BYTES_PER_SAMPLE];
    let mut unsent = 0..0;
    let mut frames_written = 0;

    while !is_stopped(commands) {
        if !handle.is_ready()? {
            continue;
        }
        if unsent.is_empty() {
            let callback = clock.now();
            let playback =
                callback + delay(frames_written, handle.frames_moved(), config.sample_rate);
            let info = OutputCallbackInfo::new(OutputStreamTimestamp { callback, playback });
            samples.fill(0.0);
            // SAFETY: the pointer and the length are those of `samples`, which
            // holds `f32`, and the `Data` is gone before `samples` is used again.
            let mut data = unsafe {
                Data::from_parts(samples.as_mut_ptr().cast(), samples.len(), SampleFormat::F32)
            };
            fill(&mut data, &info);
            encode(&samples, &mut block);
            unsent = 0..block.len();
            frames_written += u64::from(BLOCK_FRAMES);
        }
        unsent.start += handle.write(&block[unsent.clone()]);
    }
    Ok(())
}

fn record(
    handle: &mut Handle,
    clock: Clock,
    commands: &mpsc::Receiver<Command>,
    config: StreamConfig,
    mut take: impl FnMut(&Data, &InputCallbackInfo),
) -> Result<(), Error> {
    let mut samples = vec![0.0; samples_per_block(config)];
    let mut block = vec![0; samples.len() * BYTES_PER_SAMPLE];
    let mut filled = 0;
    let mut frames_read = 0;

    while !is_stopped(commands) {
        if !handle.is_ready()? {
            continue;
        }
        filled += handle.read(&mut block[filled..]);
        if filled < block.len() {
            continue;
        }
        filled = 0;
        decode(&block, &mut samples);

        let callback = clock.now();
        let age = delay(handle.frames_moved(), frames_read, config.sample_rate);
        let capture = callback.checked_sub(age).unwrap_or(StreamInstant::ZERO);
        let info = InputCallbackInfo::new(InputStreamTimestamp { callback, capture });
        // SAFETY: the pointer and the length are those of `samples`, which holds
        // `f32`, and the `Data` is gone before `samples` is used again.
        let data = unsafe {
            Data::from_parts(samples.as_mut_ptr().cast(), samples.len(), SampleFormat::F32)
        };
        take(&data, &info);
        frames_read += u64::from(BLOCK_FRAMES);
    }
    Ok(())
}

fn samples_per_block(config: StreamConfig) -> usize {
    BLOCK_FRAMES as usize * usize::from(config.channels)
}

fn delay(frames_ahead: u64, frames_behind: u64, sample_rate: u32) -> Duration {
    let frames = frames_ahead.saturating_sub(frames_behind);
    Duration::from_secs_f64(frames as f64 / f64::from(sample_rate))
}

fn encode(samples: &[f32], block: &mut [u8]) {
    let (integers, _) = block.as_chunks_mut::<BYTES_PER_SAMPLE>();
    for (integer, sample) in integers.iter_mut().zip(samples) {
        *integer = sample.to_sample::<i16>().to_ne_bytes();
    }
}

fn decode(block: &[u8], samples: &mut [f32]) {
    let (integers, _) = block.as_chunks::<BYTES_PER_SAMPLE>();
    for (sample, integer) in samples.iter_mut().zip(integers) {
        *sample = i16::from_ne_bytes(*integer).to_sample();
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Play,
    Record,
}

impl Direction {
    const fn mode(self) -> c_uint {
        match self {
            Self::Play => ffi::SIO_PLAY,
            Self::Record => ffi::SIO_REC,
        }
    }

    const fn events(self) -> c_short {
        match self {
            Self::Play => libc::POLLOUT,
            Self::Record => libc::POLLIN,
        }
    }

    const fn activity(self) -> &'static str {
        match self {
            Self::Play => "playing",
            Self::Record => "recording",
        }
    }
}

struct Handle {
    sio: NonNull<ffi::Hdl>,
    descriptor: String,
    direction: Direction,
    pollfds: Vec<libc::pollfd>,
    frames_moved: Arc<AtomicU64>,
}

// SAFETY: libsndio ties a handle to no thread, and only the owner of a `Handle`
// uses the pointer in it.
unsafe impl Send for Handle {}

impl Handle {
    fn open(descriptor: &str, direction: Direction) -> Result<Self, Error> {
        let name = CString::new(descriptor)
            .map_err(|e| Error::with_message(ErrorKind::InvalidInput, e.to_string()))?;
        // SAFETY: `name` is a C string that lives until the call returns.
        let opened = unsafe { ffi::sio_open(name.as_ptr(), direction.mode(), ffi::NONBLOCKING) };
        let sio = NonNull::new(opened).ok_or_else(|| {
            let activity = direction.activity();
            Error::with_message(
                ErrorKind::DeviceNotAvailable,
                format!("sndio cannot open '{descriptor}' for {activity}"),
            )
        })?;
        // SAFETY: `sio` is the handle that `sio_open` has just returned.
        let count = unsafe { ffi::sio_nfds(sio.as_ptr()) };
        let unused = libc::pollfd { fd: -1, events: 0, revents: 0 };
        Ok(Self {
            sio,
            descriptor: descriptor.to_owned(),
            direction,
            pollfds: vec![unused; count as usize],
            frames_moved: Arc::default(),
        })
    }

    fn configured(
        descriptor: &str,
        direction: Direction,
        config: StreamConfig,
        sample_format: SampleFormat,
    ) -> Result<Self, Error> {
        if sample_format != SampleFormat::F32 || config.buffer_size != BufferSize::Default {
            return Err(ErrorKind::UnsupportedConfig.into());
        }
        let handle = Self::open(descriptor, direction)?;
        handle.agree_on(config)?;
        Ok(handle)
    }

    fn agree_on(&self, config: StreamConfig) -> Result<(), Error> {
        let mut par = ffi::Par::default();
        // SAFETY: `par` has the layout of libsndio's `struct sio_par` and lives
        // until the call returns.
        unsafe { ffi::sio_initpar(&raw mut par) };
        par.bits = i16::BITS;
        par.bps = BYTES_PER_SAMPLE as c_uint;
        par.sig = 1;
        par.le = c_uint::from(cfg!(target_endian = "little"));
        par.rate = config.sample_rate;
        match self.direction {
            Direction::Play => par.pchan = c_uint::from(config.channels),
            Direction::Record => par.rchan = c_uint::from(config.channels),
        }

        let mut given = ffi::Par::default();
        // SAFETY: the handle is open, and `par` and `given` live until the calls
        // return.
        let agreed = unsafe {
            ffi::sio_setpar(self.sio.as_ptr(), &raw mut par) != 0
                && ffi::sio_getpar(self.sio.as_ptr(), &raw mut given) != 0
        };
        if !agreed {
            return Err(self.failure());
        }

        let encoding = |par: &ffi::Par| [par.bits, par.bps, par.sig, par.le];
        if encoding(&given) != encoding(&par) {
            return Err(Error::with_message(
                ErrorKind::UnsupportedConfig,
                format!("'{}' does not take signed 16-bit samples", self.descriptor),
            ));
        }
        let channels = match self.direction {
            Direction::Play => given.pchan,
            Direction::Record => given.rchan,
        };
        if given.rate != config.sample_rate || channels != c_uint::from(config.channels) {
            return Err(Error::with_message(
                ErrorKind::UnsupportedConfig,
                format!(
                    "'{}' gives {} Hz and {channels} channel(s), not {} Hz and {} channel(s)",
                    self.descriptor, given.rate, config.sample_rate, config.channels
                ),
            ));
        }
        Ok(())
    }

    fn start(&self) -> Result<(), Error> {
        let frames_moved = Arc::as_ptr(&self.frames_moved).cast_mut().cast();
        // SAFETY: the handle is open.  `count_frames` takes a pointer to an
        // `AtomicU64`, and `frames_moved` is freed only after `drop` has closed
        // the handle.
        let started = unsafe {
            ffi::sio_onmove(self.sio.as_ptr(), Some(count_frames), frames_moved);
            ffi::sio_start(self.sio.as_ptr())
        };
        if started == 0 { Err(self.failure()) } else { Ok(()) }
    }

    fn flush(&self) {
        // SAFETY: the handle is open.
        unsafe { ffi::sio_flush(self.sio.as_ptr()) };
    }

    fn is_ready(&mut self) -> Result<bool, Error> {
        let sio = self.sio.as_ptr();
        let events = self.direction.events();
        // SAFETY: the handle is open.
        if unsafe { ffi::sio_eof(sio) } != 0 {
            return Err(self.failure());
        }
        // SAFETY: the handle is open, and `pollfds` has the `sio_nfds` entries
        // that `sio_pollfd` may fill.
        let count = unsafe { ffi::sio_pollfd(sio, self.pollfds.as_mut_ptr(), events.into()) };
        // SAFETY: `sio_pollfd` filled the first `count` entries of `pollfds`.
        let polled = unsafe {
            libc::poll(
                self.pollfds.as_mut_ptr(),
                count as libc::nfds_t,
                LONGEST_WAIT.as_millis() as c_int,
            )
        };
        if polled < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                return Ok(false);
            }
            return Err(Error::with_message(ErrorKind::BackendError, error.to_string()));
        }
        // SAFETY: the handle is open, and `pollfds` is what `sio_pollfd` filled
        // and `poll` completed.
        let ready = unsafe { ffi::sio_revents(sio, self.pollfds.as_mut_ptr()) };
        Ok(ready & c_int::from(events) != 0)
    }

    fn read(&mut self, block: &mut [u8]) -> usize {
        // SAFETY: the handle is open, and the pointer and the length are those of
        // `block`.
        unsafe { ffi::sio_read(self.sio.as_ptr(), block.as_mut_ptr().cast(), block.len()) }
    }

    fn write(&mut self, block: &[u8]) -> usize {
        // SAFETY: the handle is open, and the pointer and the length are those of
        // `block`.
        unsafe { ffi::sio_write(self.sio.as_ptr(), block.as_ptr().cast(), block.len()) }
    }

    fn frames_moved(&self) -> u64 {
        self.frames_moved.load(Ordering::Relaxed)
    }

    fn failure(&self) -> Error {
        let activity = self.direction.activity();
        Error::with_message(
            ErrorKind::DeviceNotAvailable,
            format!("sndio failed while {activity} on '{}'", self.descriptor),
        )
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is open, and nothing uses it after this.
        unsafe { ffi::sio_close(self.sio.as_ptr()) };
    }
}

unsafe extern "C" fn count_frames(frames_moved: *mut c_void, delta: c_int) {
    // SAFETY: `Handle::start` registered this function with a pointer to an
    // `AtomicU64` that outlives the open handle.
    let frames_moved = unsafe { &*frames_moved.cast::<AtomicU64>() };
    frames_moved.fetch_add(delta as u64, Ordering::Relaxed);
}

mod ffi {
    use std::ffi::{c_char, c_int, c_uint, c_void};

    pub(super) const SIO_PLAY: c_uint = 1;
    pub(super) const SIO_REC: c_uint = 2;
    pub(super) const NONBLOCKING: c_int = 1;

    #[repr(C)]
    pub(super) struct Hdl {
        _private: [u8; 0],
    }

    #[repr(C)]
    #[derive(Default)]
    pub(super) struct Par {
        pub(super) bits: c_uint,
        pub(super) bps: c_uint,
        pub(super) sig: c_uint,
        pub(super) le: c_uint,
        pub(super) msb: c_uint,
        pub(super) rchan: c_uint,
        pub(super) pchan: c_uint,
        pub(super) rate: c_uint,
        pub(super) bufsz: c_uint,
        pub(super) xrun: c_uint,
        pub(super) round: c_uint,
        pub(super) appbufsz: c_uint,
        pad: [c_int; 3],
        magic: c_uint,
    }

    type OnMove = unsafe extern "C" fn(*mut c_void, c_int);

    // SAFETY: these are the declarations of OpenBSD's <sndio.h>.
    #[link(name = "sndio")]
    unsafe extern "C" {
        pub(super) fn sio_initpar(par: *mut Par);
        pub(super) fn sio_open(name: *const c_char, mode: c_uint, nbio: c_int) -> *mut Hdl;
        pub(super) fn sio_close(hdl: *mut Hdl);
        pub(super) fn sio_setpar(hdl: *mut Hdl, par: *mut Par) -> c_int;
        pub(super) fn sio_getpar(hdl: *mut Hdl, par: *mut Par) -> c_int;
        pub(super) fn sio_onmove(hdl: *mut Hdl, callback: Option<OnMove>, arg: *mut c_void);
        pub(super) fn sio_start(hdl: *mut Hdl) -> c_int;
        pub(super) fn sio_flush(hdl: *mut Hdl) -> c_int;
        pub(super) fn sio_read(hdl: *mut Hdl, addr: *mut c_void, nbytes: usize) -> usize;
        pub(super) fn sio_write(hdl: *mut Hdl, addr: *const c_void, nbytes: usize) -> usize;
        pub(super) fn sio_nfds(hdl: *mut Hdl) -> c_int;
        pub(super) fn sio_pollfd(hdl: *mut Hdl, pfd: *mut libc::pollfd, events: c_int) -> c_int;
        pub(super) fn sio_revents(hdl: *mut Hdl, pfd: *mut libc::pollfd) -> c_int;
        pub(super) fn sio_eof(hdl: *mut Hdl) -> c_int;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{decode, delay, encode};

    #[test]
    fn samples_are_played_as_16_bit_integers_and_those_past_full_scale_are_clipped() {
        let samples = [0.0, 0.5, -0.5, 1.0, -1.0, 1.5, -1.5];
        let mut block = [0; 14];
        encode(&samples, &mut block);
        let integers: [i16; 7] = [0, 16384, -16384, 32767, -32768, 32767, -32768];
        assert_eq!(block.as_slice(), integers.map(i16::to_ne_bytes).concat());
    }

    #[test]
    fn recorded_16_bit_integers_become_samples_between_minus_one_and_one() {
        let integers: [i16; 5] = [0, 16384, -16384, 32767, -32768];
        let mut samples = [0.25; 5];
        decode(&integers.map(i16::to_ne_bytes).concat(), &mut samples);
        assert_eq!(samples, [0.0, 0.5, -0.5, 0.999_969_5, -1.0]);
    }

    #[test]
    fn an_output_is_behind_by_the_frames_written_and_not_yet_played() {
        assert_eq!(delay(12_480, 0, 48_000), Duration::from_millis(260));
        assert_eq!(delay(96_000, 95_520, 48_000), Duration::from_millis(10));
    }

    #[test]
    fn the_delay_of_an_output_depends_on_the_sample_rate() {
        assert_eq!(delay(4410, 0, 44_100), Duration::from_millis(100));
        assert_eq!(delay(4410, 0, 22_050), Duration::from_millis(200));
    }

    #[test]
    fn an_output_that_has_played_all_it_was_given_has_no_delay() {
        assert_eq!(delay(9600, 9600, 48_000), Duration::ZERO);
    }
}
