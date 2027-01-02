//! Per-channel TX thread.
//!
//! The thread keys PTT and owns the TX encoders for all of the channel's
//! configured modulations, and plays through the output of the channel's
//! sound card, which the reader replaces when it reopens the card.  It
//! receives TxRequests, encodes their frames and waits for a clear channel.
//! Requests that can be sent together are gathered into one burst until its
//! tail begins, and the thread modulates and plays the burst with PTT
//! keyed.  It then replies to the requests.
//!
//! Design: [channel-access](/docs/timberwolf/design/channel-access.md)

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use twaudio::backend::{AudioOutput, Channels, StreamConfig};
use twaudio::iq_adapter::{IqAdapter, IqMode};
use twmodem::channel::{Signal, Tx};

use crate::card::Output;
use crate::channel_access::{Access, Duplex, Persistence, Slot, contend};
use crate::clock::{Clock, SystemClock};
use crate::config::{self, Modulation, ModulationConfig};
use crate::ptt::Ptt;
use crate::stall::STALL_LIMIT;
use crate::stop::Stop;
use crate::sync::AtomicBool;
use crate::tx::{TxRequest, TxResult};
use twmodem::framing;
use urf_protocol::framing::LONGEST_BURST;

/// RAII guard that unkeys PTT on drop. Ensures the transmitter is never
/// left keyed regardless of how the scope exits (return, break, panic).
struct PttGuard<'a> {
    ptt: &'a mut dyn crate::ptt::Ptt,
    ptt_active: &'a Arc<AtomicBool>,
    dcd_muted: &'a Arc<AtomicBool>,
    channel_id: &'a str,
}

impl Drop for PttGuard<'_> {
    fn drop(&mut self) {
        // Clear the PTT flag before unkeying the radio, so that no other
        // thread sees the flag set when the radio is already unkeyed.
        self.ptt_active.store(false, Ordering::Release);
        match self.ptt.unkey() {
            Ok(()) => self.dcd_muted.store(false, Ordering::Release),
            Err(e) => {
                // The radio may still be keyed, so set the flag again.
                self.ptt_active.store(true, Ordering::Release);
                tracing::error!(channel = %self.channel_id, error = %format_args!("{e:#}"), "PTT guard: failed to unkey — radio may be stuck keyed");
            }
        }
    }
}

struct TxEncoder {
    air: twmodem::channel::Modulation,
    modulator: Tx,
    iq_adapter: IqAdapter,
    output: Channels,
}

impl TxEncoder {
    fn audio(&mut self, signal: Signal) -> Vec<f32> {
        match signal {
            Signal::Real(samples) => self.output.interleave_mono(samples),
            Signal::Iq(samples) => {
                let mut real = vec![0.0; samples.len() * 2];
                let len = self.iq_adapter.from_iq(&samples, &mut real);
                real.truncate(len);
                match self.iq_adapter.channels() {
                    Channels::Mono => self.output.interleave_mono(real),
                    Channels::Stereo => real,
                }
            }
        }
    }

    fn modulate(&mut self, bits: &[bool], framing: config::Framing) -> Vec<f32> {
        let signal = self.modulator.modulate(bits, framing);
        self.audio(signal)
    }

    fn finish(&mut self) -> Vec<f32> {
        let signal = self.modulator.finish();
        self.audio(signal)
    }

    fn send(
        &mut self,
        bits: &[bool],
        framing: config::Framing,
        keyed: &mut Keyed,
    ) -> Result<(), CutOff> {
        for bits in bits.chunks(BITS_PER_WRITE) {
            keyed.queue(&self.modulate(bits, framing))?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn burst(&mut self, bits: &[bool], framing: config::Framing) -> Vec<f32> {
        let mut samples = self.modulate(bits, framing);
        samples.extend(self.finish());
        samples
    }

    #[cfg(test)]
    fn encode(&mut self, bits: &[bool]) -> Vec<f32> {
        self.modulate(bits, config::Framing::Hdlc)
    }
}

fn build_encoders(
    modulations: &[ModulationConfig],
    stream: StreamConfig,
) -> HashMap<Modulation, TxEncoder> {
    let sample_rate = stream.sample_rate as f32;
    let mut encoders = HashMap::new();
    for modulation in modulations {
        encoders.entry(modulation.modulation_type()).or_insert_with(|| {
            let iq_mode = match modulation {
                ModulationConfig::Qpsk(psk) | ModulationConfig::Oqpsk(psk) => psk.baseband,
                _ => IqMode::Direct,
            };
            let air = modulation.modem();
            TxEncoder {
                air,
                modulator: Tx::new(air, sample_rate),
                iq_adapter: IqAdapter::new(iq_mode, sample_rate),
                output: stream.channels,
            }
        });
    }
    encoders
}

/// A channel's transmit settings: its modulations, audio stream, and how
/// long it stays keyed before and after a frame.
pub struct Transmitting {
    pub channel_id: String,
    pub modulations: Vec<ModulationConfig>,
    pub stream: StreamConfig,
    pub tx_delay: Option<std::time::Duration>,
    pub tx_tail: Option<std::time::Duration>,
    pub il2p_fec_level_bit: config::FecLevelBit,
}

/// The longest time that PTT stays keyed for one transmission.  This is the
/// anti-hogging limit, T107, of AX.25 2.2, which does not specify a value.
pub(crate) const ANTI_HOGGING_LIMIT: Duration = LONGEST_BURST.saturating_add(LATENCY_ALLOWANCE);

const LATENCY_ALLOWANCE: Duration = Duration::from_millis(500);

const WRITE_AHEAD: Duration = Duration::from_millis(50);
const BITS_PER_WRITE: usize = 256;

const LONG_WAIT: Duration = Duration::from_secs(60);

/// The devices that a channel transmits with, and how it gets access to the
/// channel.
pub struct Transmitter {
    pub access: Access,
    pub dcd: Arc<AtomicBool>,
    pub dcd_muted: Arc<AtomicBool>,
    pub clock: Box<dyn Clock>,
    pub draw: Box<dyn FnMut() -> u8 + Send>,
    pub output: Output,
    pub ptt: Box<dyn Ptt>,
    pub ptt_active: Arc<AtomicBool>,
    pub stop: Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Key,
    TooLate,
    Stopped,
}

fn has_passed(deadline: Option<Instant>, now: Instant) -> bool {
    deadline.is_some_and(|deadline| now >= deadline)
}

impl Transmitter {
    /// Create a transmitter that uses the host's clock and a random number
    /// generator.
    pub fn new(
        access: Access,
        dcd: Arc<AtomicBool>,
        dcd_muted: Arc<AtomicBool>,
        output: Output,
        ptt: Box<dyn Ptt>,
        ptt_active: Arc<AtomicBool>,
        stop: Stop,
    ) -> Self {
        let mut rng = fastrand::Rng::new();
        Self {
            access,
            dcd,
            dcd_muted,
            clock: Box::new(SystemClock),
            draw: Box::new(move || rng.u8(..)),
            output,
            ptt,
            ptt_active,
            stop,
        }
    }

    fn is_out_of_time(&self) -> bool {
        self.stop.has_expired(self.clock.now())
    }

    fn slot(&mut self, persistence: Persistence) -> Slot {
        if !self.output.is_open() {
            return Slot::Defer;
        }
        match self.access.duplex {
            Duplex::Full => Slot::Key,
            Duplex::Half => contend(self.dcd.load(Ordering::Relaxed), (self.draw)(), persistence),
        }
    }

    fn wait_for_clear_channel(
        &mut self,
        channel_id: &str,
        persistence: Persistence,
        deadline: Option<Instant>,
    ) -> Turn {
        let started = self.clock.now();
        let mut reported = false;
        loop {
            if has_passed(deadline, self.clock.now()) {
                return Turn::TooLate;
            }
            if self.slot(persistence) == Slot::Key {
                break;
            }
            self.clock.sleep(self.access.slot_time.duration());
            if self.is_out_of_time() {
                return Turn::Stopped;
            }
            let waited = self.clock.now().duration_since(started);
            if !reported && waited >= LONG_WAIT && self.dcd.load(Ordering::Relaxed) {
                tracing::warn!(
                    channel = %channel_id,
                    "a frame has waited {} s for a clear channel; if no station is transmitting, check the receiver's squelch and audio level",
                    waited.as_secs()
                );
                reported = true;
            }
        }
        if reported {
            tracing::info!(
                channel = %channel_id,
                "the channel is clear after {} s",
                self.clock.now().duration_since(started).as_secs()
            );
        }
        Turn::Key
    }

    fn listen_for_a_slot(&mut self) {
        self.clock.sleep(self.access.slot_time.duration());
    }

    /// Key the radio, play `samples`, and unkey once they have played.
    #[cfg(test)]
    fn play(&mut self, samples: &[f32], channel_id: &str) -> TxResult {
        self.transmit(channel_id, |keyed| keyed.queue(samples))
    }

    fn transmit(
        &mut self,
        channel_id: &str,
        send: impl FnOnce(&mut Keyed) -> Result<(), CutOff>,
    ) -> TxResult {
        let mut output = self.output.lock();
        let Some(open) = output.as_mut() else {
            return TxResult::Error("the sound card is not open".into());
        };
        self.dcd_muted.store(true, Ordering::Release);
        let guard = PttGuard {
            ptt: self.ptt.as_mut(),
            ptt_active: &self.ptt_active,
            dcd_muted: &self.dcd_muted,
            channel_id,
        };
        if let Err(e) = guard.ptt.key() {
            return TxResult::Error(format!("PTT key: {e:#}"));
        }
        // Release ordering ensures that a thread that sees the flag set
        // also sees that the radio is keyed.
        self.ptt_active.store(true, Ordering::Release);

        let deadline = self.clock.now() + ANTI_HOGGING_LIMIT;
        let mut keyed = Keyed { audio: open.stream.as_mut(), clock: self.clock.as_mut(), deadline };
        let played = send(&mut keyed).and_then(|()| keyed.wait_until_played());
        drop(guard);
        match played {
            Ok(()) => {
                open.has_played = true;
                TxResult::Accepted
            }
            Err(CutOff::CardStopped) => {
                *output = None;
                TxResult::Error("the sound card has stopped playing".into())
            }
            Err(CutOff::LimitReached) => {
                let error = format!(
                    "transmission limit of {:?} reached before the frame had played",
                    ANTI_HOGGING_LIMIT
                );
                tracing::error!(channel = %channel_id, "{}", error);
                TxResult::Error(error)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CutOff {
    CardStopped,
    LimitReached,
}

struct Keyed<'a> {
    audio: &'a mut dyn AudioOutput,
    clock: &'a mut dyn Clock,
    deadline: Instant,
}

impl Keyed<'_> {
    fn queue(&mut self, samples: &[f32]) -> Result<(), CutOff> {
        let mut offset = 0;
        let mut taken_at = self.clock.now();
        while offset < samples.len() {
            let now = self.clock.now();
            if now > self.deadline {
                return Err(CutOff::LimitReached);
            }
            let written = self.audio.write(&samples[offset..]);
            if written > 0 {
                offset += written;
                taken_at = now;
            } else if now.saturating_duration_since(taken_at) >= STALL_LIMIT {
                return Err(CutOff::CardStopped);
            } else {
                self.clock.sleep(Duration::from_millis(1));
            }
        }
        Ok(())
    }

    fn wait_until_almost_dry(&mut self) -> Result<(), CutOff> {
        self.wait_out(|audio| audio.runs_dry_in().saturating_sub(WRITE_AHEAD))
    }

    fn wait_until_played(&mut self) -> Result<(), CutOff> {
        self.wait_out(|audio| audio.unplayed())
    }

    fn wait_out(&mut self, time_left: impl Fn(&dyn AudioOutput) -> Duration) -> Result<(), CutOff> {
        let mut last_left = time_left(self.audio);
        let mut fell_at = self.clock.now();
        loop {
            let left = time_left(self.audio);
            if left.is_zero() {
                return Ok(());
            }
            let now = self.clock.now();
            if left < last_left {
                fell_at = now;
            }
            last_left = left;
            let remaining = self.deadline.saturating_duration_since(now);
            if remaining.is_zero() {
                return Err(CutOff::LimitReached);
            }
            let until_stalled = STALL_LIMIT.saturating_sub(now.saturating_duration_since(fell_at));
            if until_stalled.is_zero() {
                return Err(CutOff::CardStopped);
            }
            self.clock.sleep(left.min(remaining).min(until_stalled));
        }
    }
}

/// The frames sent in one transmission.  They all have the modulation and
/// framing of the first request, and together they fit within the
/// transmission limit.
struct Burst<'a> {
    modulation: Modulation,
    framing: config::Framing,
    skip_persistence: bool,
    il2p_fec_level_bit: config::FecLevelBit,
    encoder: &'a mut TxEncoder,
    preamble: Vec<bool>,
    tail: Vec<bool>,
    frames: Vec<bool>,
    sent: usize,
    replies: Vec<tokio::sync::oneshot::Sender<TxResult>>,
}

impl<'a> Burst<'a> {
    /// Begins a burst with `request`.  If the request cannot be sent,
    /// replies with the reason and returns `None`.
    fn begin(
        request: TxRequest,
        channel: &Transmitting,
        encoders: &'a mut HashMap<Modulation, TxEncoder>,
    ) -> Option<Self> {
        let Some(encoder) = encoders.get_mut(&request.modulation) else {
            let supported: Vec<Modulation> =
                channel.modulations.iter().map(|m| m.modulation_type()).collect();
            let _ = request.reply.send(TxResult::Error(format!(
                "modulation {:?} not configured on channel '{}' (available: {:?})",
                request.modulation, channel.channel_id, supported,
            )));
            return None;
        };
        let air = encoder.air;
        let mut burst = Self {
            modulation: request.modulation,
            framing: request.framing,
            skip_persistence: request.skip_persistence,
            il2p_fec_level_bit: channel.il2p_fec_level_bit,
            encoder,
            preamble: framing::preamble(request.framing, air, channel.tx_delay),
            tail: framing::tail(request.framing, air, channel.tx_tail),
            frames: Vec::new(),
            sent: 0,
            replies: Vec::new(),
        };
        match burst.take(request) {
            None if !burst.frames.is_empty() => Some(burst),
            None => None,
            Some(request) => {
                let _ = request.reply.send(TxResult::Error(format!(
                    "frame takes longer to send than the {:?} that a transmission may carry",
                    LONGEST_BURST
                )));
                None
            }
        }
    }

    /// Adds queued requests to the burst until one does not belong in it,
    /// and returns that one.
    fn gather(
        &mut self,
        rx: &std::sync::mpsc::Receiver<TxRequest>,
        now: Instant,
    ) -> Option<TxRequest> {
        while let Ok(request) = rx.try_recv() {
            if has_passed(request.deadline, now) {
                let _ = request.reply.send(TxResult::TooLate);
                continue;
            }
            if let Some(next) = self.take(request) {
                return Some(next);
            }
        }
        None
    }

    /// Adds `request`'s frame to the burst.  Replies with an error if the
    /// frame cannot be encoded, and returns the request if it has to be
    /// sent in another burst.
    fn take(&mut self, request: TxRequest) -> Option<TxRequest> {
        if (request.modulation, request.framing) != (self.modulation, self.framing) {
            return Some(request);
        }
        let frame = match framing::frame(&request.payload, self.framing, self.il2p_fec_level_bit) {
            Ok(frame) => frame,
            Err(error) => {
                let _ = request.reply.send(TxResult::Error(error));
                return None;
            }
        };
        if !self.fits(&frame) {
            return Some(request);
        }
        self.frames.extend(frame);
        self.replies.push(request.reply);
        None
    }

    fn fits(&self, frame: &[bool]) -> bool {
        let bits = self.preamble.len() + self.frames.len() + frame.len() + self.tail.len();
        self.encoder.air.airtime(bits.next_multiple_of(8)) <= LONGEST_BURST
    }

    fn send_preamble(&mut self, keyed: &mut Keyed) -> Result<(), CutOff> {
        self.encoder.send(&self.preamble, self.framing, keyed)?;
        keyed.wait_until_almost_dry()
    }

    fn whole_octets(&self) -> usize {
        self.frames.len() - self.frames.len() % 8
    }

    fn has_unsent_frames(&self) -> bool {
        self.sent < self.whole_octets()
    }

    fn send_frames(&mut self, keyed: &mut Keyed) -> Result<(), CutOff> {
        let end = self.whole_octets();
        self.encoder.send(&self.frames[self.sent..end], self.framing, keyed)?;
        self.sent = end;
        keyed.wait_until_almost_dry()
    }

    fn send_tail(&mut self, keyed: &mut Keyed) -> Result<(), CutOff> {
        let bits = framing::burst(&[], &[self.frames[self.sent..].to_vec()], &self.tail);
        self.encoder.send(&bits, self.framing, keyed)?;
        keyed.queue(&self.encoder.finish())
    }

    fn discard_unsent(&mut self) {
        self.encoder.finish();
    }

    fn answer(self, result: &TxResult) {
        for reply in self.replies {
            let _ = reply.send(result.clone());
        }
    }
}

const REQUEST_POLL: Duration = Duration::from_millis(100);

fn next_request(rx: &std::sync::mpsc::Receiver<TxRequest>, stop: &Stop) -> Option<TxRequest> {
    loop {
        match rx.recv_timeout(REQUEST_POLL) {
            Ok(request) => return Some(request),
            Err(RecvTimeoutError::Timeout) if !stop.is_asked() => {}
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// Run the TX thread for one channel.
///
/// Processes TX requests from the mpsc receiver until all of its senders
/// have been dropped, or until `transmitter.stop` is asked at shutdown.
pub fn run_tx(
    channel: &Transmitting,
    mut transmitter: Transmitter,
    rx: &std::sync::mpsc::Receiver<TxRequest>,
) {
    let mut encoders = build_encoders(&channel.modulations, channel.stream);
    let mut next = None;
    while !transmitter.is_out_of_time()
        && let Some(request) = next.take().or_else(|| next_request(rx, &transmitter.stop))
    {
        let deadline = request.deadline;
        let Some(mut burst) = Burst::begin(request, channel, &mut encoders) else {
            continue;
        };
        let persistence = if burst.skip_persistence {
            Persistence::ALWAYS
        } else {
            transmitter.access.persistence
        };
        match transmitter.wait_for_clear_channel(&channel.channel_id, persistence, deadline) {
            Turn::Key => {}
            Turn::TooLate => {
                burst.answer(&TxResult::TooLate);
                continue;
            }
            Turn::Stopped => {
                let error = "timberwolf stopped before the channel was clear";
                burst.answer(&TxResult::Error(error.into()));
                break;
            }
        }
        let result = transmitter.transmit(&channel.channel_id, |keyed| {
            burst.send_preamble(keyed)?;
            while next.is_none() {
                next = burst.gather(rx, keyed.clock.now());
                if !burst.has_unsent_frames() {
                    break;
                }
                burst.send_frames(keyed)?;
            }
            burst.send_tail(keyed)
        });
        if result != TxResult::Accepted {
            burst.discard_unsent();
        }
        burst.answer(&result);
        transmitter.listen_for_a_slot();
    }

    tracing::debug!(channel = %channel.channel_id, "TX thread exiting");
}

#[cfg(all(test, timberwolf_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    mod blocked;
    mod burst;
    mod drain;
    mod dsss;
    mod growing;
    mod keying;
    mod latency;
    mod ldpc;
    mod legacy;
    mod listening;
    mod oqpsk;
    mod panicking;
    #[cfg(target_os = "openbsd")]
    mod sndio;
    mod stereo;
    mod stopped_card;
    mod stopping;

    use super::*;

    const MONO: StreamConfig = StreamConfig { sample_rate: 48000, channels: Channels::Mono };

    fn stream_for(modulation: &ModulationConfig) -> StreamConfig {
        StreamConfig { sample_rate: 48000, channels: modulation.audio_channels() }
    }

    fn on_a_clear_channel(audio: impl AudioOutput) -> Transmitter {
        Transmitter {
            access: Access::default(),
            dcd: Arc::new(AtomicBool::new(false)),
            dcd_muted: Arc::new(AtomicBool::new(false)),
            clock: Box::new(SystemClock),
            draw: Box::new(|| 0),
            output: Output::new(Box::new(audio)),
            ptt: Box::new(crate::ptt::NoOpPtt),
            ptt_active: Arc::new(AtomicBool::new(false)),
            stop: Stop::default(),
        }
    }
}
